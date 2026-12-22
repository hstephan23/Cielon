package dev.cielon.android.core

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import org.json.JSONObject
import uniffi.cielon_core.AuthTokens
import uniffi.cielon_core.Credentials

internal interface CredentialKeyVault {
    fun getKey(alias: String): SecretKey?
    fun getOrCreateKey(alias: String): SecretKey
    fun deleteKey(alias: String)
}

internal class CredentialSealer(
    private val vault: CredentialKeyVault,
    private val encodeBase64: (ByteArray) -> String,
    private val decodeBase64: (String) -> ByteArray,
) {
    fun seal(plain: String, alias: String = CredentialStore.KEY_ALIAS): String {
        val cipher = Cipher.getInstance(TRANSFORMATION).apply { init(Cipher.ENCRYPT_MODE, vault.getOrCreateKey(alias)) }
        val sealed = cipher.iv + cipher.doFinal(plain.toByteArray(Charsets.UTF_8))
        return encodeBase64(sealed)
    }

    fun openWith(sealed: String, secretKey: SecretKey): String? = runCatching {
        val bytes = decodeBase64(sealed)
        if (bytes.size <= IV_BYTES) return null
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.DECRYPT_MODE, secretKey, GCMParameterSpec(TAG_BITS, bytes, 0, IV_BYTES))
        String(cipher.doFinal(bytes, IV_BYTES, bytes.size - IV_BYTES), Charsets.UTF_8)
    }.getOrNull()

    fun openOrMigrate(sealed: String, persistResealed: (String) -> Boolean): String? {
        vault.getKey(CredentialStore.KEY_ALIAS)?.let { openWith(sealed, it) }?.let { return it }
        val legacyKey = vault.getKey(CredentialStore.LEGACY_KEY_ALIAS) ?: return null
        val plain = openWith(sealed, legacyKey) ?: return null
        runCatching {
            val reSealed = seal(plain, CredentialStore.KEY_ALIAS)
            val newKey = vault.getKey(CredentialStore.KEY_ALIAS)
            if (newKey != null && openWith(reSealed, newKey) == plain && persistResealed(reSealed)) {
                runCatching { vault.deleteKey(CredentialStore.LEGACY_KEY_ALIAS) }
            }
        }
        return plain
    }

    private companion object {
        const val TRANSFORMATION = "AES/GCM/NoPadding"
        const val IV_BYTES = 12
        const val TAG_BITS = 128
    }
}

private object AndroidKeyStoreVault : CredentialKeyVault {
    private fun loadStore(): KeyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    override fun getKey(alias: String): SecretKey? = runCatching {
        loadStore().getKey(alias, null) as? SecretKey
    }.getOrNull()

    override fun getOrCreateKey(alias: String): SecretKey {
        getKey(alias)?.let { return it }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        generator.init(
            KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .build(),
        )
        return generator.generateKey()
    }

    override fun deleteKey(alias: String) {
        val store = loadStore()
        if (store.containsAlias(alias)) {
            store.deleteEntry(alias)
        }
    }
}

class CredentialStore(context: Context) {
    private val prefs = context.getSharedPreferences("credentials", Context.MODE_PRIVATE)
    private val sealer = CredentialSealer(
        vault = AndroidKeyStoreVault,
        encodeBase64 = { Base64.encodeToString(it, Base64.NO_WRAP) },
        decodeBase64 = { Base64.decode(it, Base64.NO_WRAP) },
    )

    private fun seal(plain: String): String = sealer.seal(plain)

    private fun storedJson(): String? {
        prefs.getString("sealed", null)?.let { sealed ->
            return sealer.openOrMigrate(sealed) { reSealed ->
                prefs.edit().putString("sealed", reSealed).commit()
            }
        }
        val legacy = prefs.getString("credentials", null) ?: return null
        prefs.edit().putString("sealed", seal(legacy)).remove("credentials").apply()
        return legacy
    }

    fun stored(): Credentials? {
        val json = storedJson()?.let { runCatching { JSONObject(it) }.getOrNull() } ?: return null
        return when (json.optString("kind")) {
            "native" -> Credentials.Native(
                json.getString("userId"),
                json.getString("orgId"),
                json.getString("identityDir"),
            )
            "workos" -> Credentials.WorkOs(
                json.getString("userId"),
                json.getString("orgId"),
                AuthTokens(json.getString("access"), json.getString("refresh")),
            )
            "dev" -> Credentials.Dev(json.getString("userId"), json.getString("orgId"))
            else -> null
        }
    }

    fun store(credentials: Credentials) {
        val json = when (credentials) {
            is Credentials.Native -> JSONObject()
                .put("kind", "native")
                .put("userId", credentials.userId)
                .put("orgId", credentials.orgId)
                .put("identityDir", credentials.identityDir)
            is Credentials.WorkOs -> JSONObject()
                .put("kind", "workos")
                .put("userId", credentials.userId)
                .put("orgId", credentials.orgId)
                .put("access", credentials.tokens.accessToken)
                .put("refresh", credentials.tokens.refreshToken)
            is Credentials.Dev -> JSONObject().put("kind", "dev").put("userId", credentials.userId).put("orgId", credentials.orgId)
            is Credentials.Demo -> return
        }
        prefs.edit().putString("sealed", seal(json.toString())).remove("credentials").apply()
    }

    fun updateTokens(tokens: AuthTokens) {
        val current = stored() as? Credentials.WorkOs ?: return
        store(Credentials.WorkOs(current.userId, current.orgId, tokens))
    }

    fun clear() {
        prefs.edit().clear().apply()
    }

    data class Profile(val name: String? = null, val email: String? = null, val orgName: String? = null)

    var profile: Profile
        get() = Profile(prefs.getString("name", null), prefs.getString("email", null), prefs.getString("orgName", null))
        set(value) {
            prefs.edit().putString("name", value.name).putString("email", value.email).putString("orgName", value.orgName).apply()
        }

    internal companion object {
        const val KEY_ALIAS = "cielon-credentials"
        const val LEGACY_KEY_ALIAS = "zeron-credentials"
    }
}
