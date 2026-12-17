use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::EngineError;
use crate::runner::write_private_atomic;

pub const DEFAULT_CIELON_EDGE_URL: &str = match option_env!("CIELON_DEFAULT_EDGE_URL") {
    Some(url) => url,
    None => "https://edge.cielon.dev",
};

const IDENTITY_FILE: &str = "native-identity.json";
const IDENTITY_LOCK_FILE: &str = ".native-identity.lock";
const PROFILE_FILE: &str = "native-profile.json";
const TEAMS_FILE: &str = "teams.json";
const TEAMS_LOCK_FILE: &str = ".teams.lock";

const BASE32_LOWER: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
const RECOVERY_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
const INVITE_CHARS: usize = 24;

struct FileLock(std::fs::File);

impl FileLock {
    fn acquire(data_dir: &Path, name: &str) -> Result<Self, EngineError> {
        std::fs::create_dir_all(data_dir)?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(data_dir.join(name))?;
        file.lock()?;
        Ok(Self(file))
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub fn base32_lower_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() * 8).div_ceil(5));
    let mut bits = 0u32;
    let mut value = 0u32;
    for &byte in bytes {
        value = (value << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32_LOWER[((value >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(BASE32_LOWER[((value << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn encode_custom_base32(bytes: &[u8], alphabet: &[u8; 32]) -> String {
    let mut out = String::with_capacity((bytes.len() * 8).div_ceil(5));
    let mut bits = 0u32;
    let mut value = 0u32;
    for &byte in bytes {
        value = (value << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(alphabet[((value >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(alphabet[((value << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn decode_custom_base32(chars: &str, alphabet: &[u8; 32], expected_bytes: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(expected_bytes);
    let mut bits = 0u32;
    let mut value = 0u32;
    for b in chars.bytes() {
        let idx = alphabet.iter().position(|&c| c == b)? as u32;
        value = (value << 5) | idx;
        bits += 5;
        while bits >= 8 {
            bits -= 8;
            out.push(((value >> bits) & 0xff) as u8);
        }
    }
    if bits > 0 && (value & ((1 << bits) - 1)) != 0 {
        return None;
    }
    if out.len() != expected_bytes {
        return None;
    }
    Some(out)
}

/// Derive the canonical accountless Cielon user ID (`cid_<26 lowercase base32 chars>`)
/// from a base64url-encoded 32-byte raw Ed25519 root public key.
/// Must stay byte-for-byte identical to `deriveNativeUserId` in `edge/src/native-auth.ts`.
pub fn derive_native_user_id(root_pub_key_b64url: &str) -> Option<String> {
    let raw = B64URL.decode(root_pub_key_b64url).ok()?;
    if raw.len() != 32 || B64URL.encode(&raw) != root_pub_key_b64url {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(b"cielon-id:v1:");
    hasher.update(&raw);
    let digest = hasher.finalize();
    Some(format!("cid_{}", base32_lower_encode(&digest[..16])))
}

pub fn encode_recovery_key(seed: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"cielon-recovery:v1:");
    hasher.update(seed);
    let checksum = hasher.finalize();

    let mut payload = [0u8; 34];
    payload[..32].copy_from_slice(seed);
    payload[32] = checksum[0];
    payload[33] = checksum[1];

    let raw = encode_custom_base32(&payload, RECOVERY_ALPHABET);
    let mut grouped = String::from("CLN-REC");
    for chunk in raw.as_bytes().chunks(4) {
        grouped.push('-');
        grouped.push_str(std::str::from_utf8(chunk).unwrap_or_default());
    }
    grouped
}

pub fn decode_recovery_key(raw: &str) -> Result<[u8; 32], EngineError> {
    let cleaned: String = raw
        .trim()
        .to_ascii_uppercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    let body = cleaned
        .strip_prefix("CLNREC")
        .unwrap_or(&cleaned);
    let decoded = decode_custom_base32(body, RECOVERY_ALPHABET, 34)
        .ok_or_else(|| EngineError::Other("invalid recovery key format".into()))?;
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&decoded[..32]);
    let mut hasher = Sha256::new();
    hasher.update(b"cielon-recovery:v1:");
    hasher.update(seed);
    let checksum = hasher.finalize();
    if decoded[32] != checksum[0] || decoded[33] != checksum[1] {
        return Err(EngineError::Other(
            "recovery key checksum failed — check for a typo".into(),
        ));
    }
    Ok(seed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NativeDeviceTier {
    Full,
    Delegate,
}

impl NativeDeviceTier {
    pub fn as_str(self) -> &'static str {
        match self {
            NativeDeviceTier::Full => "full",
            NativeDeviceTier::Delegate => "delegate",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDelegationCert {
    pub v: u32,
    pub user_id: String,
    pub root_pub_key: String,
    pub device_id: String,
    pub device_pub_key: String,
    pub issued_at: i64,
    pub tier: NativeDeviceTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

pub fn device_cert_message(cert: &DeviceDelegationCert) -> String {
    format!(
        "cielon-device-cert:v1\n{}\n{}\n{}\n{}\n{}\n{}",
        cert.user_id,
        cert.root_pub_key,
        cert.device_id,
        cert.device_pub_key,
        cert.issued_at,
        cert.tier.as_str()
    )
}

pub fn native_token_message(user_id: &str, device_id: &str, org_id: &str, nonce: &str) -> String {
    format!("cielon-auth-token:v1\n{user_id}\n{device_id}\n{org_id}\n{nonce}")
}

pub fn native_step_up_message(user_id: &str, device_id: &str, nonce: &str) -> String {
    format!("cielon-step-up:v1\n{user_id}\n{device_id}\n{nonce}")
}

pub fn native_device_revoke_message(
    user_id: &str,
    target_device_id: &str,
    nonce: &str,
) -> String {
    format!("cielon-device-revoke:v1\n{user_id}\n{target_device_id}\n{nonce}")
}

fn verify_ed25519(pub_key_b64url: &str, message: &[u8], sig_b64url: &str) -> bool {
    let Ok(raw_pub) = B64URL.decode(pub_key_b64url) else {
        return false;
    };
    let Ok(raw_sig) = B64URL.decode(sig_b64url) else {
        return false;
    };
    if raw_pub.len() != 32 || raw_sig.len() != 64 {
        return false;
    }
    UnparsedPublicKey::new(&ED25519, &raw_pub)
        .verify(message, &raw_sig)
        .is_ok()
}

fn random_seed() -> Result<[u8; 32], EngineError> {
    let rng = SystemRandom::new();
    let mut seed = [0u8; 32];
    rng.fill(&mut seed)
        .map_err(|_| EngineError::Other("failed to generate random Ed25519 seed".into()))?;
    Ok(seed)
}

pub fn generate_ed25519_keypair() -> Result<([u8; 32], String), EngineError> {
    let seed = random_seed()?;
    let pair = keypair_from_seed(&seed)?;
    Ok((seed, pubkey_b64(&pair)))
}

fn keypair_from_seed(seed: &[u8; 32]) -> Result<Ed25519KeyPair, EngineError> {
    Ed25519KeyPair::from_seed_unchecked(seed)
        .map_err(|_| EngineError::Other("failed to construct Ed25519 keypair".into()))
}

fn pubkey_b64(pair: &Ed25519KeyPair) -> String {
    B64URL.encode(pair.public_key().as_ref())
}

fn sign_b64(pair: &Ed25519KeyPair, message: &[u8]) -> String {
    B64URL.encode(pair.sign(message).as_ref())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredNativeIdentity {
    version: u32,
    user_id: String,
    root_pub_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root_seed_b64: Option<String>,
    device_id: String,
    device_seed_b64: String,
    device_pub_key: String,
    cert: DeviceDelegationCert,
    cert_sig: String,
}

#[derive(Clone)]
pub struct NativeIdentity {
    user_id: String,
    root_pub_key: String,
    root_seed: Option<[u8; 32]>,
    device_id: String,
    device_seed: [u8; 32],
    device_pub_key: String,
    cert: DeviceDelegationCert,
    cert_sig: String,
}

impl std::fmt::Debug for NativeIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeIdentity")
            .field("user_id", &self.user_id)
            .field("device_id", &self.device_id)
            .field("tier", &self.cert.tier)
            .field("has_root_key", &self.root_seed.is_some())
            .finish()
    }
}

impl NativeIdentity {
    pub fn identity_path(data_dir: &Path) -> PathBuf {
        data_dir.join(IDENTITY_FILE)
    }

    pub fn load_existing(data_dir: &Path) -> Result<Option<Self>, EngineError> {
        let path = Self::identity_path(data_dir);
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let stored: StoredNativeIdentity = serde_json::from_str(&raw)
            .map_err(|e| EngineError::Other(format!("corrupt native identity {}: {e}", path.display())))?;
        Self::from_stored(stored).map(Some)
    }

    pub fn load_or_create(data_dir: &Path) -> Result<Self, EngineError> {
        let device_id = crate::load_or_create_device_id(data_dir)?;
        let _lock = FileLock::acquire(data_dir, IDENTITY_LOCK_FILE)?;
        if let Some(existing) = Self::load_existing(data_dir)? {
            return Ok(existing);
        }
        let root_seed = random_seed()?;
        let device_seed = random_seed()?;
        let identity = Self::build_full(root_seed, device_seed, device_id, data_dir)?;
        identity.persist(data_dir)?;
        Ok(identity)
    }

    pub fn restore_from_recovery_key(
        data_dir: &Path,
        recovery_key: &str,
    ) -> Result<Self, EngineError> {
        let root_seed = decode_recovery_key(recovery_key)?;
        let device_id = crate::load_or_create_device_id(data_dir)?;
        let _lock = FileLock::acquire(data_dir, IDENTITY_LOCK_FILE)?;
        let device_seed = random_seed()?;
        let identity = Self::build_full(root_seed, device_seed, device_id, data_dir)?;
        identity.persist(data_dir)?;
        Ok(identity)
    }

    pub fn install_delegated(
        data_dir: &Path,
        cert: DeviceDelegationCert,
        cert_sig: String,
        device_seed: [u8; 32],
        root_seed: Option<[u8; 32]>,
    ) -> Result<Self, EngineError> {
        let _lock = FileLock::acquire(data_dir, IDENTITY_LOCK_FILE)?;
        let device_pair = keypair_from_seed(&device_seed)?;
        let device_pub_key = pubkey_b64(&device_pair);
        if device_pub_key != cert.device_pub_key {
            return Err(EngineError::Other(
                "device seed does not match delegation certificate public key".into(),
            ));
        }
        if let Some(rs) = root_seed {
            let root_pair = keypair_from_seed(&rs)?;
            if pubkey_b64(&root_pair) != cert.root_pub_key {
                return Err(EngineError::Other(
                    "root seed does not match delegation certificate root key".into(),
                ));
            }
        }
        let stored = StoredNativeIdentity {
            version: 1,
            user_id: cert.user_id.clone(),
            root_pub_key: cert.root_pub_key.clone(),
            root_seed_b64: root_seed.map(|s| B64URL.encode(s)),
            device_id: cert.device_id.clone(),
            device_seed_b64: B64URL.encode(device_seed),
            device_pub_key,
            cert,
            cert_sig,
        };
        let identity = Self::from_stored(stored)?;
        identity.persist(data_dir)?;
        Ok(identity)
    }

    fn build_full(
        root_seed: [u8; 32],
        device_seed: [u8; 32],
        device_id: String,
        _data_dir: &Path,
    ) -> Result<Self, EngineError> {
        let root_pair = keypair_from_seed(&root_seed)?;
        let device_pair = keypair_from_seed(&device_seed)?;
        let root_pub_key = pubkey_b64(&root_pair);
        let device_pub_key = pubkey_b64(&device_pair);
        let user_id = derive_native_user_id(&root_pub_key)
            .ok_or_else(|| EngineError::Other("failed to derive native user ID".into()))?;
        let device_name = crate::local_device_name(&device_id);
        let cert = DeviceDelegationCert {
            v: 1,
            user_id: user_id.clone(),
            root_pub_key: root_pub_key.clone(),
            device_id: device_id.clone(),
            device_pub_key: device_pub_key.clone(),
            issued_at: crate::now_ms(),
            tier: NativeDeviceTier::Full,
            device_name: (!device_name.is_empty()).then_some(device_name),
            platform: Some(std::env::consts::OS.to_string()),
        };
        let cert_sig = sign_b64(&root_pair, device_cert_message(&cert).as_bytes());
        Ok(Self {
            user_id,
            root_pub_key,
            root_seed: Some(root_seed),
            device_id,
            device_seed,
            device_pub_key,
            cert,
            cert_sig,
        })
    }

    fn from_stored(stored: StoredNativeIdentity) -> Result<Self, EngineError> {
        if stored.version != 1 || stored.cert.v != 1 {
            return Err(EngineError::Other(format!(
                "unsupported native identity version {}",
                stored.version
            )));
        }
        let derived = derive_native_user_id(&stored.root_pub_key)
            .ok_or_else(|| EngineError::Other("invalid root public key in native identity".into()))?;
        if derived != stored.user_id || stored.cert.user_id != stored.user_id {
            return Err(EngineError::Other("native identity userId mismatch".into()));
        }
        if !verify_ed25519(
            &stored.root_pub_key,
            device_cert_message(&stored.cert).as_bytes(),
            &stored.cert_sig,
        ) {
            return Err(EngineError::Other(
                "invalid delegation certificate signature in native identity".into(),
            ));
        }
        let dev_bytes = B64URL
            .decode(&stored.device_seed_b64)
            .map_err(|_| EngineError::Other("invalid device seed encoding".into()))?;
        let device_seed: [u8; 32] = dev_bytes
            .try_into()
            .map_err(|_| EngineError::Other("device seed must be 32 bytes".into()))?;
        let dev_pair = keypair_from_seed(&device_seed)?;
        let derived_dev_pub = pubkey_b64(&dev_pair);
        if derived_dev_pub != stored.device_pub_key || derived_dev_pub != stored.cert.device_pub_key {
            return Err(EngineError::Other("device keypair mismatch in native identity".into()));
        }
        let root_seed = match stored.root_seed_b64 {
            Some(ref b64) => {
                let bytes = B64URL
                    .decode(b64)
                    .map_err(|_| EngineError::Other("invalid root seed encoding".into()))?;
                let seed: [u8; 32] = bytes
                    .try_into()
                    .map_err(|_| EngineError::Other("root seed must be 32 bytes".into()))?;
                let root_pair = keypair_from_seed(&seed)?;
                if pubkey_b64(&root_pair) != stored.root_pub_key {
                    return Err(EngineError::Other("root keypair mismatch in native identity".into()));
                }
                Some(seed)
            }
            None => None,
        };
        Ok(Self {
            user_id: stored.user_id,
            root_pub_key: stored.root_pub_key,
            root_seed,
            device_id: stored.device_id,
            device_seed,
            device_pub_key: stored.device_pub_key,
            cert: stored.cert,
            cert_sig: stored.cert_sig,
        })
    }

    fn persist(&self, data_dir: &Path) -> Result<(), EngineError> {
        let stored = StoredNativeIdentity {
            version: 1,
            user_id: self.user_id.clone(),
            root_pub_key: self.root_pub_key.clone(),
            root_seed_b64: self.root_seed.map(|s| B64URL.encode(s)),
            device_id: self.device_id.clone(),
            device_seed_b64: B64URL.encode(self.device_seed),
            device_pub_key: self.device_pub_key.clone(),
            cert: self.cert.clone(),
            cert_sig: self.cert_sig.clone(),
        };
        let mut bytes = serde_json::to_vec_pretty(&stored)
            .map_err(|e| EngineError::Other(format!("serialize native identity: {e}")))?;
        bytes.push(b'\n');
        write_private_atomic(&Self::identity_path(data_dir), &bytes)
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn root_pub_key(&self) -> &str {
        &self.root_pub_key
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn device_pub_key(&self) -> &str {
        &self.device_pub_key
    }

    pub fn cert(&self) -> &DeviceDelegationCert {
        &self.cert
    }

    pub fn cert_sig(&self) -> &str {
        &self.cert_sig
    }

    pub fn has_root_key(&self) -> bool {
        self.root_seed.is_some()
    }

    pub(crate) fn root_seed(&self) -> Option<[u8; 32]> {
        self.root_seed
    }

    pub fn tier(&self) -> NativeDeviceTier {
        self.cert.tier
    }

    pub fn export_recovery_key(&self) -> Result<String, EngineError> {
        let seed = self.root_seed.ok_or_else(|| {
            EngineError::PermissionDenied(
                "this is a paired delegate device and does not hold the root recovery key".into(),
            )
        })?;
        Ok(encode_recovery_key(&seed))
    }

    pub fn sign_token_proof(&self, org_id: Option<&str>, nonce: &str) -> Result<String, EngineError> {
        let pair = keypair_from_seed(&self.device_seed)?;
        let msg = native_token_message(&self.user_id, &self.device_id, org_id.unwrap_or(""), nonce);
        Ok(sign_b64(&pair, msg.as_bytes()))
    }

    pub fn sign_step_up_proof(&self, nonce: &str) -> Result<String, EngineError> {
        let seed = self.root_seed.ok_or_else(|| {
            EngineError::PermissionDenied(
                "this device cannot perform root-key confirmation — use a primary device or restore your recovery key".into(),
            )
        })?;
        let pair = keypair_from_seed(&seed)?;
        let msg = native_step_up_message(&self.user_id, &self.device_id, nonce);
        Ok(sign_b64(&pair, msg.as_bytes()))
    }

    pub fn sign_device_revoke_proof(
        &self,
        target_device_id: &str,
        nonce: &str,
    ) -> Result<String, EngineError> {
        let seed = self.root_seed.ok_or_else(|| {
            EngineError::PermissionDenied(
                "this device cannot revoke devices — use a primary device or restore your recovery key".into(),
            )
        })?;
        let pair = keypair_from_seed(&seed)?;
        let msg = native_device_revoke_message(&self.user_id, target_device_id, nonce);
        Ok(sign_b64(&pair, msg.as_bytes()))
    }

    pub fn sign_delegated_cert(&self, cert: &DeviceDelegationCert) -> Result<String, EngineError> {
        let seed = self.root_seed.ok_or_else(|| {
            EngineError::PermissionDenied(
                "only a primary device holding the root key can pair new devices".into(),
            )
        })?;
        if cert.user_id != self.user_id || cert.root_pub_key != self.root_pub_key {
            return Err(EngineError::Other(
                "delegation cert does not match this root identity".into(),
            ));
        }
        let pair = keypair_from_seed(&seed)?;
        Ok(sign_b64(&pair, device_cert_message(cert).as_bytes()))
    }

    /// Sign a `DeviceRoom` client link proof (`zeron-device-link:v1:<target>:<connId>:<ts>`).
    pub fn sign_device_link(&self, message: &[u8]) -> Result<String, EngineError> {
        let pair = keypair_from_seed(&self.device_seed)?;
        Ok(sign_b64(&pair, message))
    }
}

// ── Local profile metadata (`native-profile.json`) ──────────────────────────

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

pub fn load_local_profile(data_dir: &Path) -> LocalProfile {
    std::fs::read_to_string(data_dir.join(PROFILE_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub fn save_local_profile(data_dir: &Path, profile: &LocalProfile) -> Result<(), EngineError> {
    std::fs::create_dir_all(data_dir)?;
    let mut bytes = serde_json::to_vec_pretty(profile)
        .map_err(|e| EngineError::Other(format!("serialize local profile: {e}")))?;
    bytes.push(b'\n');
    write_atomic(&data_dir.join(PROFILE_FILE), &bytes)
}

// ── Multi-Edge Team Registry (`teams.json`) ─────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamEntry {
    pub org_id: String,
    pub name: String,
    pub edge_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default)]
    pub joined_at_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ActiveWorkspace {
    #[default]
    Local,
    Team {
        #[serde(rename = "orgId")]
        org_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamRegistry {
    #[serde(default = "default_registry_version")]
    pub version: u32,
    #[serde(default = "default_edge_url_owned")]
    pub default_edge_url: String,
    #[serde(default)]
    pub active_workspace: ActiveWorkspace,
    #[serde(default)]
    pub teams: Vec<TeamEntry>,
}

fn default_registry_version() -> u32 {
    1
}

fn default_edge_url_owned() -> String {
    DEFAULT_CIELON_EDGE_URL.to_string()
}

impl Default for TeamRegistry {
    fn default() -> Self {
        Self {
            version: 1,
            default_edge_url: DEFAULT_CIELON_EDGE_URL.to_string(),
            active_workspace: ActiveWorkspace::Local,
            teams: Vec::new(),
        }
    }
}

pub fn validate_edge_url(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(EngineError::Other("edge URL cannot be empty".into()));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| EngineError::Other(format!("invalid edge URL `{trimmed}`: {e}")))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EngineError::Other(
            "edge URL must not contain embedded credentials".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| EngineError::Other("edge URL is missing a host".into()))?;
    let is_loopback = matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1");
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback => {}
        _ => {
            return Err(EngineError::Other(
                "edge URL must use https:// (or http://localhost for local dev)".into(),
            ));
        }
    }
    Ok(trimmed.to_string())
}

pub fn normalize_invite_code(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .to_ascii_uppercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    let body = cleaned.strip_prefix("CLN").unwrap_or(&cleaned);
    if body.len() != INVITE_CHARS
        || !body
            .bytes()
            .all(|b| RECOVERY_ALPHABET.contains(&b))
    {
        return None;
    }
    Some(format!(
        "CLN-{}-{}-{}-{}-{}-{}",
        &body[0..4],
        &body[4..8],
        &body[8..12],
        &body[12..16],
        &body[16..20],
        &body[20..24]
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedJoinInvite {
    pub edge_url: String,
    pub code: String,
    pub is_custom_edge: bool,
}

/// Parse any user-pasted team invite:
/// - Raw code: `CLN-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX` (uses `default_edge_url`)
/// - Deep link: `cielon://join?edge=https%3A%2F%2F...&code=CLN-...`
/// - Web share URL: `https://cielon.dev/join#edge=...&code=...` (or query string)
pub fn parse_join_input(
    raw: &str,
    default_edge_url: &str,
) -> Result<ParsedJoinInvite, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(EngineError::Other("invite link or code cannot be empty".into()));
    }
    let default_clean = validate_edge_url(default_edge_url)?;

    if let Some(code) = normalize_invite_code(trimmed) {
        return Ok(ParsedJoinInvite {
            edge_url: default_clean,
            code,
            is_custom_edge: false,
        });
    }

    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| EngineError::Other("invalid invite link or code".into()))?;
    let mut edge_param: Option<String> = None;
    let mut code_param: Option<String> = None;

    let mut scan_pairs = |pairs: &str| {
        for (k, v) in url_form_decode(pairs) {
            match k.as_str() {
                "edge" if !v.trim().is_empty() => edge_param = Some(v),
                "code" if !v.trim().is_empty() => code_param = Some(v),
                _ => {}
            }
        }
    };
    if let Some(query) = parsed.query() {
        scan_pairs(query);
    }
    if let Some(fragment) = parsed.fragment() {
        let frag = fragment.strip_prefix('?').unwrap_or(fragment);
        scan_pairs(frag);
    }

    let raw_code = code_param
        .ok_or_else(|| EngineError::Other("invite link is missing its code".into()))?;
    let code = normalize_invite_code(&raw_code)
        .ok_or_else(|| EngineError::Other("invite link contains an invalid code".into()))?;
    let edge_url = match edge_param {
        Some(edge) => validate_edge_url(&edge)?,
        None => default_clean.clone(),
    };
    let is_custom_edge = !edge_url.eq_ignore_ascii_case(&default_clean);
    Ok(ParsedJoinInvite {
        edge_url,
        code,
        is_custom_edge,
    })
}

fn url_form_decode(input: &str) -> Vec<(String, String)> {
    input
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 3 <= bytes.len() => {
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                    && let Ok(b) = u8::from_str_radix(hex, 16)
                {
                    out.push(b);
                    i += 3;
                    continue;
                }
                out.push(b'%');
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn load_team_registry(data_dir: &Path, fallback_default_edge: Option<&str>) -> TeamRegistry {
    let fallback = fallback_default_edge
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_CIELON_EDGE_URL)
        .trim_end_matches('/')
        .to_string();
    let path = data_dir.join(TEAMS_FILE);
    match std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<TeamRegistry>(&raw).ok())
    {
        Some(mut reg) => {
            if reg.default_edge_url.trim().is_empty() {
                reg.default_edge_url = fallback;
            }
            reg
        }
        None => TeamRegistry {
            version: 1,
            default_edge_url: fallback,
            active_workspace: ActiveWorkspace::Local,
            teams: Vec::new(),
        },
    }
}

pub fn upsert_team(
    data_dir: &Path,
    entry: TeamEntry,
    fallback_default_edge: Option<&str>,
) -> Result<TeamRegistry, EngineError> {
    let _lock = FileLock::acquire(data_dir, TEAMS_LOCK_FILE)?;
    let mut reg = load_team_registry(data_dir, fallback_default_edge);
    if let Some(existing) = reg.teams.iter_mut().find(|t| t.org_id == entry.org_id) {
        existing.name = entry.name;
        existing.edge_url = entry.edge_url;
        if entry.role.is_some() {
            existing.role = entry.role;
        }
    } else {
        reg.teams.push(entry);
    }
    save_team_registry_unlocked(data_dir, &reg)?;
    Ok(reg)
}

pub fn remove_team(
    data_dir: &Path,
    org_id: &str,
    fallback_default_edge: Option<&str>,
) -> Result<TeamRegistry, EngineError> {
    let _lock = FileLock::acquire(data_dir, TEAMS_LOCK_FILE)?;
    let mut reg = load_team_registry(data_dir, fallback_default_edge);
    reg.teams.retain(|t| t.org_id != org_id);
    if matches!(&reg.active_workspace, ActiveWorkspace::Team { org_id: active } if active == org_id) {
        reg.active_workspace = ActiveWorkspace::Local;
    }
    save_team_registry_unlocked(data_dir, &reg)?;
    Ok(reg)
}

pub fn set_active_workspace(
    data_dir: &Path,
    workspace: ActiveWorkspace,
    fallback_default_edge: Option<&str>,
) -> Result<TeamRegistry, EngineError> {
    let _lock = FileLock::acquire(data_dir, TEAMS_LOCK_FILE)?;
    let mut reg = load_team_registry(data_dir, fallback_default_edge);
    reg.active_workspace = workspace;
    save_team_registry_unlocked(data_dir, &reg)?;
    Ok(reg)
}

pub fn find_team(data_dir: &Path, org_id: &str) -> Option<TeamEntry> {
    load_team_registry(data_dir, None)
        .teams
        .into_iter()
        .find(|t| t.org_id == org_id)
}

fn save_team_registry_unlocked(data_dir: &Path, reg: &TeamRegistry) -> Result<(), EngineError> {
    let mut bytes = serde_json::to_vec_pretty(reg)
        .map_err(|e| EngineError::Other(format!("serialize teams.json: {e}")))?;
    bytes.push(b'\n');
    write_atomic(&data_dir.join(TEAMS_FILE), &bytes)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), EngineError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let written = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map_err(EngineError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base32_matches_rfc4648_vectors() {
        assert_eq!(base32_lower_encode(b""), "");
        assert_eq!(base32_lower_encode(b"f"), "my");
        assert_eq!(base32_lower_encode(b"fo"), "mzxq");
        assert_eq!(base32_lower_encode(b"foo"), "mzxw6");
        assert_eq!(base32_lower_encode(b"foobar"), "mzxw6ytboi");
    }

    #[test]
    fn identity_creation_and_recovery_key_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let id = NativeIdentity::load_or_create(dir.path()).unwrap();
        assert!(id.user_id().starts_with("cid_"));
        assert_eq!(id.user_id().len(), 30);
        assert!(id.has_root_key());
        assert_eq!(id.tier(), NativeDeviceTier::Full);

        // Reloading returns identical keys & userId
        let reloaded = NativeIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(reloaded.user_id(), id.user_id());
        assert_eq!(reloaded.root_pub_key(), id.root_pub_key());
        assert_eq!(reloaded.device_pub_key(), id.device_pub_key());

        // Recovery key restores the exact same root identity on a brand-new machine
        let recovery = id.export_recovery_key().unwrap();
        assert!(recovery.starts_with("CLN-REC-"));
        let other_dir = tempfile::tempdir().unwrap();
        let restored = NativeIdentity::restore_from_recovery_key(other_dir.path(), &recovery).unwrap();
        assert_eq!(restored.user_id(), id.user_id());
        assert_eq!(restored.root_pub_key(), id.root_pub_key());
        assert_ne!(restored.device_pub_key(), id.device_pub_key());

        // Typo in recovery key is caught by checksum
        let mut bad = recovery.clone();
        let last = bad.pop().unwrap();
        bad.push(if last == 'A' { 'B' } else { 'A' });
        assert!(decode_recovery_key(&bad).is_err());
    }

    #[test]
    fn parses_raw_codes_deep_links_and_web_fragment_invites() {
        let code = "CLN-2345-6789-ABCD-EFGH-JKLM-NPQR";
        let raw = parse_join_input(code, "https://edge.cielon.dev").unwrap();
        assert_eq!(raw.edge_url, "https://edge.cielon.dev");
        assert_eq!(raw.code, code);
        assert!(!raw.is_custom_edge);

        let deep = parse_join_input(
            "cielon://join?edge=https%3A%2F%2Fedge.acme.com&code=cln-2345-6789-abcd-efgh-jklm-npqr",
            "https://edge.cielon.dev",
        )
        .unwrap();
        assert_eq!(deep.edge_url, "https://edge.acme.com");
        assert_eq!(deep.code, code);
        assert!(deep.is_custom_edge);

        let web = parse_join_input(
            "https://cielon.dev/join#edge=https%3A%2F%2Fedge.acme.com%2F&code=23456789ABCDEFGHJKLMNPQR",
            "https://edge.cielon.dev",
        )
        .unwrap();
        assert_eq!(web.edge_url, "https://edge.acme.com");
        assert_eq!(web.code, code);
        assert!(web.is_custom_edge);

        // Plain http to non-localhost is rejected
        assert!(
            parse_join_input(
                "cielon://join?edge=http%3A%2F%2Fevil.example.com&code=CLN-2345-6789-ABCD-EFGH-JKLM-NPQR",
                "https://edge.cielon.dev",
            )
            .is_err()
        );
    }

    #[test]
    fn team_registry_persists_multi_edge_teams_and_active_workspace() {
        let dir = tempfile::tempdir().unwrap();
        upsert_team(
            dir.path(),
            TeamEntry {
                org_id: "org_1".into(),
                name: "Default Team".into(),
                edge_url: "https://edge.cielon.dev".into(),
                role: Some("admin".into()),
                joined_at_ms: 100,
            },
            None,
        )
        .unwrap();
        upsert_team(
            dir.path(),
            TeamEntry {
                org_id: "org_2".into(),
                name: "Self-Hosted Team".into(),
                edge_url: "https://edge.acme.com".into(),
                role: Some("member".into()),
                joined_at_ms: 200,
            },
            None,
        )
        .unwrap();
        set_active_workspace(
            dir.path(),
            ActiveWorkspace::Team {
                org_id: "org_2".into(),
            },
            None,
        )
        .unwrap();

        let loaded = load_team_registry(dir.path(), None);
        assert_eq!(loaded.teams.len(), 2);
        assert_eq!(
            loaded.active_workspace,
            ActiveWorkspace::Team {
                org_id: "org_2".into()
            }
        );
        assert_eq!(find_team(dir.path(), "org_2").unwrap().edge_url, "https://edge.acme.com");

        let after = remove_team(dir.path(), "org_2", None).unwrap();
        assert_eq!(after.teams.len(), 1);
        assert_eq!(after.active_workspace, ActiveWorkspace::Local);
    }
}
