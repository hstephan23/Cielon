package dev.cielon.android.core

import java.util.Base64
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class CredentialStoreTest {
    private class FakeKeyVault : CredentialKeyVault {
        val keys = linkedMapOf<String, SecretKey>()

        override fun getKey(alias: String): SecretKey? = keys[alias]

        override fun getOrCreateKey(alias: String): SecretKey =
            keys.getOrPut(alias) {
                KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()
            }

        override fun deleteKey(alias: String) {
            keys.remove(alias)
        }
    }

    private fun newSealer(vault: FakeKeyVault) = CredentialSealer(
        vault = vault,
        encodeBase64 = { Base64.getEncoder().encodeToString(it) },
        decodeBase64 = { Base64.getDecoder().decode(it) },
    )

    @Test
    fun fresh_seal_uses_cielon_key_alias_and_round_trips() {
        val vault = FakeKeyVault()
        val sealer = newSealer(vault)
        val payload = """{"kind":"dev","userId":"u1","orgId":"o1"}"""

        val sealed = sealer.seal(payload)
        assertTrue(CredentialStore.KEY_ALIAS in vault.keys)
        assertFalse(CredentialStore.LEGACY_KEY_ALIAS in vault.keys)

        var migrated = false
        val opened = sealer.openOrMigrate(sealed) {
            migrated = true
            true
        }
        assertEquals(payload, opened)
        assertFalse(migrated)
    }

    @Test
    fun legacy_zeron_key_migrates_to_cielon_key_and_cleans_up_legacy_alias() {
        val vault = FakeKeyVault()
        val sealer = newSealer(vault)
        val payload = """{"kind":"workos","userId":"u1","orgId":"o1","access":"a","refresh":"r"}"""

        val legacySealed = sealer.seal(payload, CredentialStore.LEGACY_KEY_ALIAS)
        assertTrue(CredentialStore.LEGACY_KEY_ALIAS in vault.keys)
        assertFalse(CredentialStore.KEY_ALIAS in vault.keys)

        var storedCiphertext: String? = legacySealed
        val opened = sealer.openOrMigrate(legacySealed) { reSealed ->
            storedCiphertext = reSealed
            true
        }

        assertEquals(payload, opened)
        assertNotNull(storedCiphertext)
        assertNotEquals(legacySealed, storedCiphertext)
        assertTrue(CredentialStore.KEY_ALIAS in vault.keys)
        assertFalse(CredentialStore.LEGACY_KEY_ALIAS in vault.keys)

        // Subsequent reads succeed using only the new cielon-credentials key.
        var migratedAgain = false
        val reopened = sealer.openOrMigrate(storedCiphertext!!) {
            migratedAgain = true
            true
        }
        assertEquals(payload, reopened)
        assertFalse(migratedAgain)
    }

    @Test
    fun failed_persist_preserves_legacy_key_for_future_reads() {
        val vault = FakeKeyVault()
        val sealer = newSealer(vault)
        val payload = """{"kind":"native","userId":"u1","orgId":"o1","identityDir":"/tmp/id"}"""

        val legacySealed = sealer.seal(payload, CredentialStore.LEGACY_KEY_ALIAS)
        val opened = sealer.openOrMigrate(legacySealed) { false }

        assertEquals(payload, opened)
        assertTrue(CredentialStore.LEGACY_KEY_ALIAS in vault.keys)

        // Because the legacy key was preserved, a subsequent read still recovers the payload.
        assertEquals(payload, sealer.openOrMigrate(legacySealed) { true })
        assertFalse(CredentialStore.LEGACY_KEY_ALIAS in vault.keys)
    }

    @Test
    fun legacy_ciphertext_still_decrypts_if_cielon_key_already_exists() {
        val vault = FakeKeyVault()
        val sealer = newSealer(vault)
        val payload = """{"kind":"dev","userId":"u2","orgId":"o2"}"""

        val legacySealed = sealer.seal(payload, CredentialStore.LEGACY_KEY_ALIAS)
        vault.getOrCreateKey(CredentialStore.KEY_ALIAS)

        var persisted: String? = null
        val opened = sealer.openOrMigrate(legacySealed) { reSealed ->
            persisted = reSealed
            true
        }
        assertEquals(payload, opened)
        assertNotNull(persisted)
        assertFalse(CredentialStore.LEGACY_KEY_ALIAS in vault.keys)
        assertEquals(payload, sealer.openOrMigrate(persisted!!) { false })
    }

    @Test
    fun corrupted_ciphertext_returns_null_without_deleting_keys() {
        val vault = FakeKeyVault()
        val sealer = newSealer(vault)
        vault.getOrCreateKey(CredentialStore.LEGACY_KEY_ALIAS)
        vault.getOrCreateKey(CredentialStore.KEY_ALIAS)

        assertNull(sealer.openOrMigrate("not-valid-base64!!!") { true })
        assertTrue(CredentialStore.LEGACY_KEY_ALIAS in vault.keys)
        assertTrue(CredentialStore.KEY_ALIAS in vault.keys)
    }
}
