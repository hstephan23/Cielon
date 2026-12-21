use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{self, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::hkdf;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey as SigPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::auth::{PRODUCTION_EDGE_URL, http};
use crate::error::{ClientError, Result};
use crate::{lock, now_ms};

const IDENTITY_FILE: &str = "native-identity.json";
const PROFILE_FILE: &str = "native-profile.json";
const TEAMS_FILE: &str = "teams.json";

const BASE32_LOWER: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
const RECOVERY_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
const PAIR_CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const INVITE_CHARS: usize = 24;

struct HkdfKeyLen(usize);

impl hkdf::KeyType for HkdfKeyLen {
    fn len(&self) -> usize {
        self.0
    }
}

fn base32_lower_encode(bytes: &[u8]) -> String {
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

fn decode_custom_base32(input: &str, alphabet: &[u8; 32], expected_bytes: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(expected_bytes);
    let mut bits = 0u32;
    let mut value = 0u32;
    for byte in input.bytes() {
        let idx = alphabet.iter().position(|&c| c == byte)? as u32;
        value = (value << 5) | idx;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((value >> bits) & 0xff) as u8);
        }
    }
    if out.len() != expected_bytes {
        return None;
    }
    Some(out)
}

pub fn derive_native_user_id(root_pub_key_b64url: &str) -> Option<String> {
    let raw = B64URL.decode(root_pub_key_b64url).ok()?;
    if raw.len() != 32 {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(b"cielon-id:v1:");
    hasher.update(&raw);
    let digest = hasher.finalize();
    Some(format!("cid_{}", base32_lower_encode(&digest[..16])))
}

pub fn encode_recovery_key(root_seed: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"cielon-recovery:v1:");
    hasher.update(root_seed);
    let checksum = hasher.finalize();
    let mut payload = [0u8; 34];
    payload[..32].copy_from_slice(root_seed);
    payload[32] = checksum[0];
    payload[33] = checksum[1];
    let encoded = encode_custom_base32(&payload, RECOVERY_ALPHABET);
    let chunks: Vec<&str> = encoded
        .as_bytes()
        .chunks(4)
        .map(|c| std::str::from_utf8(c).unwrap_or(""))
        .collect();
    format!("CLN-REC-{}", chunks.join("-"))
}

pub fn decode_recovery_key(raw: &str) -> Result<[u8; 32]> {
    let cleaned: String = raw
        .trim()
        .to_ascii_uppercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    let body = cleaned.strip_prefix("CLNREC").unwrap_or(&cleaned);
    let decoded = decode_custom_base32(body, RECOVERY_ALPHABET, 34)
        .ok_or_else(|| ClientError::InvalidArgument("invalid recovery key format".into()))?;
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&decoded[..32]);
    let mut hasher = Sha256::new();
    hasher.update(b"cielon-recovery:v1:");
    hasher.update(seed);
    let checksum = hasher.finalize();
    if decoded[32] != checksum[0] || decoded[33] != checksum[1] {
        return Err(ClientError::InvalidArgument(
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
    SigPublicKey::new(&ED25519, &raw_pub)
        .verify(message, &raw_sig)
        .is_ok()
}

fn random_seed() -> Result<[u8; 32]> {
    let rng = SystemRandom::new();
    let mut seed = [0u8; 32];
    rng.fill(&mut seed)
        .map_err(|_| ClientError::Internal("failed to generate Ed25519 seed".into()))?;
    Ok(seed)
}

fn keypair_from_seed(seed: &[u8; 32]) -> Result<Ed25519KeyPair> {
    Ed25519KeyPair::from_seed_unchecked(seed)
        .map_err(|_| ClientError::Internal("failed to construct Ed25519 keypair".into()))
}

fn pubkey_b64(pair: &Ed25519KeyPair) -> String {
    B64URL.encode(pair.public_key().as_ref())
}

fn sign_b64(pair: &Ed25519KeyPair, message: &[u8]) -> String {
    B64URL.encode(pair.sign(message).as_ref())
}

fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| ClientError::Storage(format!("create dir {}: {e}", parent.display())))?;
    }
    let tmp = path.with_extension(format!("tmp.{}", crate::new_id()));
    std::fs::write(&tmp, bytes)
        .map_err(|e| ClientError::Storage(format!("write {}: {e}", tmp.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path)
        .map_err(|e| ClientError::Storage(format!("rename {}: {e}", path.display())))?;
    Ok(())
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

impl NativeIdentity {
    pub fn identity_path(dir: &Path) -> PathBuf {
        dir.join(IDENTITY_FILE)
    }

    pub fn load_existing(dir: &Path) -> Result<Option<Self>> {
        let path = Self::identity_path(dir);
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(ClientError::Storage(err.to_string())),
        };
        let stored: StoredNativeIdentity = serde_json::from_str(&raw)
            .map_err(|e| ClientError::Storage(format!("corrupt native identity: {e}")))?;
        Self::from_stored(stored).map(Some)
    }

    pub fn load_or_create(
        dir: &Path,
        device_id: &str,
        device_name: &str,
        platform: &str,
    ) -> Result<Self> {
        if let Some(existing) = Self::load_existing(dir)? {
            return Ok(existing);
        }
        let root_seed = random_seed()?;
        let device_seed = random_seed()?;
        let id = Self::build_full(root_seed, device_seed, device_id, device_name, platform)?;
        id.persist(dir)?;
        Ok(id)
    }

    pub fn restore_from_recovery_key(
        dir: &Path,
        device_id: &str,
        device_name: &str,
        platform: &str,
        recovery_key: &str,
    ) -> Result<Self> {
        let root_seed = decode_recovery_key(recovery_key)?;
        let device_seed = random_seed()?;
        let id = Self::build_full(root_seed, device_seed, device_id, device_name, platform)?;
        id.persist(dir)?;
        Ok(id)
    }

    pub fn install_delegated(
        dir: &Path,
        cert: DeviceDelegationCert,
        cert_sig: String,
        device_seed: [u8; 32],
        root_seed: Option<[u8; 32]>,
    ) -> Result<Self> {
        let device_pair = keypair_from_seed(&device_seed)?;
        let device_pub_key = pubkey_b64(&device_pair);
        if device_pub_key != cert.device_pub_key {
            return Err(ClientError::Auth(
                "device seed does not match delegation certificate".into(),
            ));
        }
        if let Some(rs) = root_seed {
            let root_pair = keypair_from_seed(&rs)?;
            if pubkey_b64(&root_pair) != cert.root_pub_key {
                return Err(ClientError::Auth(
                    "root seed does not match delegation certificate".into(),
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
        identity.persist(dir)?;
        Ok(identity)
    }

    fn build_full(
        root_seed: [u8; 32],
        device_seed: [u8; 32],
        device_id: &str,
        device_name: &str,
        platform: &str,
    ) -> Result<Self> {
        let root_pair = keypair_from_seed(&root_seed)?;
        let device_pair = keypair_from_seed(&device_seed)?;
        let root_pub_key = pubkey_b64(&root_pair);
        let device_pub_key = pubkey_b64(&device_pair);
        let user_id = derive_native_user_id(&root_pub_key)
            .ok_or_else(|| ClientError::Internal("failed to derive native user ID".into()))?;
        let cert = DeviceDelegationCert {
            v: 1,
            user_id: user_id.clone(),
            root_pub_key: root_pub_key.clone(),
            device_id: device_id.to_owned(),
            device_pub_key: device_pub_key.clone(),
            issued_at: now_ms(),
            tier: NativeDeviceTier::Full,
            device_name: (!device_name.trim().is_empty()).then(|| device_name.trim().to_owned()),
            platform: (!platform.trim().is_empty()).then(|| platform.trim().to_owned()),
        };
        let cert_sig = sign_b64(&root_pair, device_cert_message(&cert).as_bytes());
        Ok(Self {
            user_id,
            root_pub_key,
            root_seed: Some(root_seed),
            device_id: device_id.to_owned(),
            device_seed,
            device_pub_key,
            cert,
            cert_sig,
        })
    }

    fn from_stored(stored: StoredNativeIdentity) -> Result<Self> {
        if stored.version != 1 || stored.cert.v != 1 {
            return Err(ClientError::Storage("unsupported native identity version".into()));
        }
        if derive_native_user_id(&stored.root_pub_key).as_deref() != Some(stored.user_id.as_str())
            || stored.cert.user_id != stored.user_id
        {
            return Err(ClientError::Storage("native identity userId mismatch".into()));
        }
        if !verify_ed25519(
            &stored.root_pub_key,
            device_cert_message(&stored.cert).as_bytes(),
            &stored.cert_sig,
        ) {
            return Err(ClientError::Storage("invalid delegation certificate signature".into()));
        }
        let dev_bytes = B64URL
            .decode(&stored.device_seed_b64)
            .map_err(|_| ClientError::Storage("invalid device seed encoding".into()))?;
        let device_seed: [u8; 32] = dev_bytes
            .try_into()
            .map_err(|_| ClientError::Storage("device seed must be 32 bytes".into()))?;
        let root_seed = match stored.root_seed_b64 {
            Some(ref b64) => {
                let raw = B64URL
                    .decode(b64)
                    .map_err(|_| ClientError::Storage("invalid root seed encoding".into()))?;
                let arr: [u8; 32] = raw
                    .try_into()
                    .map_err(|_| ClientError::Storage("root seed must be 32 bytes".into()))?;
                Some(arr)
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

    fn persist(&self, dir: &Path) -> Result<()> {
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
            .map_err(|e| ClientError::Storage(e.to_string()))?;
        bytes.push(b'\n');
        write_private_atomic(&Self::identity_path(dir), &bytes)
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn tier(&self) -> NativeDeviceTier {
        self.cert.tier
    }

    pub fn has_root_key(&self) -> bool {
        self.root_seed.is_some()
    }

    pub fn export_recovery_key(&self) -> Result<String> {
        let seed = self.root_seed.ok_or_else(|| {
            ClientError::Auth(
                "this is a paired delegate device and does not hold the root recovery key".into(),
            )
        })?;
        Ok(encode_recovery_key(&seed))
    }

    pub fn sign_token_proof(&self, org_id: Option<&str>, nonce: &str) -> Result<String> {
        let pair = keypair_from_seed(&self.device_seed)?;
        let msg = native_token_message(&self.user_id, &self.device_id, org_id.unwrap_or(""), nonce);
        Ok(sign_b64(&pair, msg.as_bytes()))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

pub fn load_local_profile(dir: &Path) -> LocalProfile {
    std::fs::read_to_string(dir.join(PROFILE_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub fn save_local_profile(dir: &Path, profile: &LocalProfile) -> Result<()> {
    let mut bytes =
        serde_json::to_vec_pretty(profile).map_err(|e| ClientError::Storage(e.to_string()))?;
    bytes.push(b'\n');
    write_private_atomic(&dir.join(PROFILE_FILE), &bytes)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTeamEntry {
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
    #[serde(default = "default_reg_version")]
    pub version: u32,
    #[serde(default)]
    pub default_edge_url: String,
    #[serde(default)]
    pub active_workspace: ActiveWorkspace,
    #[serde(default)]
    pub teams: Vec<NativeTeamEntry>,
}

fn default_reg_version() -> u32 {
    1
}

pub fn validate_edge_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(ClientError::InvalidArgument("edge URL cannot be empty".into()));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| ClientError::InvalidArgument(format!("invalid edge URL: {e}")))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ClientError::InvalidArgument(
            "edge URL must not contain embedded credentials".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| ClientError::InvalidArgument("edge URL is missing a host".into()))?;
    let is_loopback = matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1");
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback => {}
        _ => {
            return Err(ClientError::InvalidArgument(
                "edge URL must use https:// (or http://localhost for local dev)".into(),
            ));
        }
    }
    Ok(trimmed.to_owned())
}

pub fn load_team_registry(dir: &Path, fallback_default_edge: Option<&str>) -> TeamRegistry {
    let fallback = fallback_default_edge
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(PRODUCTION_EDGE_URL)
        .trim_end_matches('/')
        .to_owned();
    match std::fs::read_to_string(dir.join(TEAMS_FILE))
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
    dir: &Path,
    entry: NativeTeamEntry,
    fallback_default_edge: Option<&str>,
) -> Result<TeamRegistry> {
    let mut reg = load_team_registry(dir, fallback_default_edge);
    if let Some(existing) = reg.teams.iter_mut().find(|t| t.org_id == entry.org_id) {
        existing.name = entry.name;
        existing.edge_url = entry.edge_url;
        if entry.role.is_some() {
            existing.role = entry.role;
        }
    } else {
        reg.teams.push(entry);
    }
    let mut bytes =
        serde_json::to_vec_pretty(&reg).map_err(|e| ClientError::Storage(e.to_string()))?;
    bytes.push(b'\n');
    write_private_atomic(&dir.join(TEAMS_FILE), &bytes)?;
    Ok(reg)
}

pub fn remove_team(dir: &Path, org_id: &str) -> Result<TeamRegistry> {
    let mut reg = load_team_registry(dir, None);
    reg.teams.retain(|t| t.org_id != org_id);
    if matches!(&reg.active_workspace, ActiveWorkspace::Team { org_id: active } if active == org_id) {
        reg.active_workspace = ActiveWorkspace::Local;
    }
    let mut bytes =
        serde_json::to_vec_pretty(&reg).map_err(|e| ClientError::Storage(e.to_string()))?;
    bytes.push(b'\n');
    write_private_atomic(&dir.join(TEAMS_FILE), &bytes)?;
    Ok(reg)
}

pub fn normalize_invite_code(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .to_ascii_uppercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    let body = cleaned.strip_prefix("CLN").unwrap_or(&cleaned);
    if body.len() != INVITE_CHARS || !body.bytes().all(|b| RECOVERY_ALPHABET.contains(&b)) {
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

pub fn normalize_pair_short_code(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .to_ascii_uppercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if cleaned.len() != 8 || !cleaned.bytes().all(|b| PAIR_CODE_ALPHABET.contains(&b)) {
        return None;
    }
    Some(format!("{}-{}", &cleaned[0..4], &cleaned[4..8]))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedJoinInvite {
    pub edge_url: String,
    pub code: String,
    pub is_custom_edge: bool,
}

pub fn parse_join_input(raw: &str, default_edge: &str) -> Result<ParsedJoinInvite> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ClientError::InvalidArgument(
            "invite code or link cannot be empty".into(),
        ));
    }
    let default_clean = validate_edge_url(default_edge)?;
    if let Some(code) = normalize_invite_code(trimmed) {
        return Ok(ParsedJoinInvite {
            edge_url: default_clean,
            code,
            is_custom_edge: false,
        });
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| ClientError::InvalidArgument("invalid invite code or URL".into()))?;
    let mut edge: Option<String> = None;
    let mut code: Option<String> = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "edge" if !v.trim().is_empty() => edge = Some(v.into_owned()),
            "code" if !v.trim().is_empty() => code = Some(v.into_owned()),
            _ => {}
        }
    }
    if let Some(frag) = parsed.fragment() {
        let mut frag_url = reqwest::Url::parse("https://placeholder.invalid")
            .expect("static placeholder URL");
        frag_url.set_query(Some(frag));
        for (k, v) in frag_url.query_pairs() {
            match k.as_ref() {
                "edge" if edge.is_none() && !v.trim().is_empty() => {
                    edge = Some(v.into_owned());
                }
                "code" if code.is_none() && !v.trim().is_empty() => {
                    code = Some(v.into_owned());
                }
                _ => {}
            }
        }
    }
    let code = code
        .as_deref()
        .and_then(normalize_invite_code)
        .ok_or_else(|| ClientError::InvalidArgument("invite link is missing a valid code".into()))?;
    let edge_url = match edge {
        Some(e) => validate_edge_url(&e)?,
        None => default_clean.clone(),
    };
    let is_custom_edge = !edge_url.eq_ignore_ascii_case(&default_clean);
    Ok(ParsedJoinInvite {
        edge_url,
        code,
        is_custom_edge,
    })
}

#[derive(Debug, Clone)]
pub struct NativeTokenResponse {
    pub access_token: String,
    pub expires_at: i64,
    pub org_id: Option<String>,
}

async fn check_edge_response(res: reqwest::Response) -> Result<reqwest::Response> {
    let status = res.status();
    if status.is_success() {
        return Ok(res);
    }
    let body = res.text().await.unwrap_or_default();
    let transient = matches!(
        status,
        reqwest::StatusCode::REQUEST_TIMEOUT | reqwest::StatusCode::TOO_MANY_REQUESTS
    );
    if status.is_client_error() && !transient {
        Err(ClientError::Auth(format!("{status}: {body}")))
    } else {
        Err(ClientError::Network(format!("{status}: {body}")))
    }
}

pub async fn mint_native_token(
    identity: &NativeIdentity,
    profile: &LocalProfile,
    edge_url: &str,
    org_id: Option<&str>,
) -> Result<NativeTokenResponse> {
    let base = validate_edge_url(edge_url)?;
    let identity = identity.clone();
    let profile = profile.clone();
    let org_id = org_id.map(str::to_owned);
    crate::runtime::run(async move {
        let ch_res = http()
            .post(format!("{base}/auth/native/challenge"))
            .json(&serde_json::json!({ "purpose": "token" }))
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        #[derive(Deserialize)]
        struct ChallengeWire {
            nonce: String,
        }
        let ch: ChallengeWire = check_edge_response(ch_res)
            .await?
            .json()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        let proof = identity.sign_token_proof(org_id.as_deref(), &ch.nonce)?;
        let mut body = serde_json::json!({
            "cert": identity.cert,
            "certSig": identity.cert_sig,
            "nonce": ch.nonce,
            "proof": proof,
        });
        if let Some(org) = &org_id {
            body["orgId"] = serde_json::json!(org);
        }
        if let Some(name) = &profile.display_name {
            body["displayName"] = serde_json::json!(name);
        }
        if let Some(title) = &profile.title {
            body["title"] = serde_json::json!(title);
        }
        let tok_res = http()
            .post(format!("{base}/auth/native/token"))
            .json(&body)
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct TokenWire {
            access_token: String,
            #[serde(default)]
            expires_at: i64,
            #[serde(default)]
            org_id: Option<String>,
        }
        let wire: TokenWire = check_edge_response(tok_res)
            .await?
            .json()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        Ok(NativeTokenResponse {
            access_token: wire.access_token,
            expires_at: wire.expires_at,
            org_id: wire.org_id,
        })
    })
    .await
}

pub async fn create_native_team(
    dir: &Path,
    identity: &NativeIdentity,
    name: &str,
    edge_url: Option<&str>,
    server_secret: Option<&str>,
) -> Result<NativeTeamEntry> {
    let trimmed = name.trim().to_owned();
    if trimmed.is_empty() || trimmed.len() > 80 {
        return Err(ClientError::InvalidArgument(
            "team name must be 1-80 characters".into(),
        ));
    }
    let reg = load_team_registry(dir, None);
    let target_edge = match edge_url.map(str::trim).filter(|s| !s.is_empty()) {
        Some(custom) => validate_edge_url(custom)?,
        None => validate_edge_url(&reg.default_edge_url)?,
    };
    let profile = load_local_profile(dir);
    let tok = mint_native_token(identity, &profile, &target_edge, None).await?;
    let secret = server_secret
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let edge_req = target_edge.clone();
    let name_req = trimmed.clone();
    let created_org = crate::runtime::run(async move {
        let mut req = http()
            .post(format!("{edge_req}/auth/orgs"))
            .bearer_auth(&tok.access_token)
            .json(&serde_json::json!({ "name": name_req }));
        if let Some(s) = secret {
            req = req.header("x-cielon-server-secret", s);
        }
        let res = req
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            organization_id: String,
            #[serde(default)]
            name: Option<String>,
        }
        let wire: Wire = check_edge_response(res)
            .await?
            .json()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        Ok((wire.organization_id, wire.name))
    })
    .await?;
    let entry = NativeTeamEntry {
        org_id: created_org.0,
        name: created_org.1.unwrap_or(trimmed),
        edge_url: target_edge,
        role: Some("admin".into()),
        joined_at_ms: now_ms(),
    };
    upsert_team(dir, entry.clone(), None)?;
    Ok(entry)
}

#[derive(Debug, Clone)]
pub struct NativeInvitePreview {
    pub org_id: String,
    pub org_name: String,
    pub edge_url: String,
    pub is_custom_edge: bool,
    pub member_count: u32,
    pub role: String,
    pub require_approval: bool,
    pub expires_at: Option<i64>,
}

pub async fn preview_team_invite(
    dir: &Path,
    identity: &NativeIdentity,
    input: &str,
    explicit_edge: Option<&str>,
) -> Result<NativeInvitePreview> {
    let reg = load_team_registry(dir, None);
    let default_edge = explicit_edge.unwrap_or(&reg.default_edge_url);
    let parsed = parse_join_input(input, default_edge)?;
    let profile = load_local_profile(dir);
    let tok = mint_native_token(identity, &profile, &parsed.edge_url, None).await?;
    let edge_req = parsed.edge_url.clone();
    let code_req = parsed.code.clone();
    crate::runtime::run(async move {
        let res = http()
            .post(format!("{edge_req}/auth/invites/preview"))
            .bearer_auth(&tok.access_token)
            .json(&serde_json::json!({ "code": code_req }))
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            org_id: String,
            org_name: String,
            #[serde(default)]
            member_count: u32,
            role: String,
            #[serde(default)]
            require_approval: bool,
            #[serde(default)]
            expires_at: Option<i64>,
        }
        let w: Wire = check_edge_response(res)
            .await?
            .json()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        Ok(NativeInvitePreview {
            org_id: w.org_id,
            org_name: w.org_name,
            edge_url: parsed.edge_url,
            is_custom_edge: parsed.is_custom_edge,
            member_count: w.member_count,
            role: w.role,
            require_approval: w.require_approval,
            expires_at: w.expires_at,
        })
    })
    .await
}

#[derive(Debug, Clone)]
pub struct NativeRedeemResult {
    pub status: String,
    pub org_id: String,
    pub name: String,
    pub edge_url: String,
    pub role: String,
    pub request_id: Option<String>,
}

pub async fn redeem_team_invite(
    dir: &Path,
    identity: &NativeIdentity,
    input: &str,
    explicit_edge: Option<&str>,
    display_name: Option<&str>,
) -> Result<NativeRedeemResult> {
    let reg = load_team_registry(dir, None);
    let default_edge = explicit_edge.unwrap_or(&reg.default_edge_url);
    let parsed = parse_join_input(input, default_edge)?;
    let mut profile = load_local_profile(dir);
    if let Some(name) = display_name.map(str::trim).filter(|s| !s.is_empty()) {
        profile.display_name = Some(name.to_owned());
        let _ = save_local_profile(dir, &profile);
    }
    let tok = mint_native_token(identity, &profile, &parsed.edge_url, None).await?;
    let edge_req = parsed.edge_url.clone();
    let code_req = parsed.code.clone();
    let name_req = profile.display_name.clone();
    let wire = crate::runtime::run(async move {
        let mut body = serde_json::json!({ "code": code_req });
        if let Some(n) = name_req {
            body["displayName"] = serde_json::json!(n);
        }
        let res = http()
            .post(format!("{edge_req}/auth/invites/redeem"))
            .bearer_auth(&tok.access_token)
            .json(&body)
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            status: String,
            organization_id: String,
            name: String,
            role: String,
            #[serde(default)]
            request_id: Option<String>,
        }
        let w: Wire = check_edge_response(res)
            .await?
            .json()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        Ok(w)
    })
    .await?;

    if wire.status == "joined" {
        upsert_team(
            dir,
            NativeTeamEntry {
                org_id: wire.organization_id.clone(),
                name: wire.name.clone(),
                edge_url: parsed.edge_url.clone(),
                role: Some(wire.role.clone()),
                joined_at_ms: now_ms(),
            },
            None,
        )?;
    }

    Ok(NativeRedeemResult {
        status: wire.status,
        org_id: wire.organization_id,
        name: wire.name,
        edge_url: parsed.edge_url,
        role: wire.role,
        request_id: wire.request_id,
    })
}

// ── E2EE X25519 + HKDF-SHA256 + AES-256-GCM Device Pairing (Mobile Requester) ──

pub fn compute_sas(session_id: &str, initiator_eph_pub: &str, requester_eph_pub: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"cielon-pair-sas:v1:");
    hasher.update(session_id.as_bytes());
    hasher.update(b"\n");
    hasher.update(initiator_eph_pub.as_bytes());
    hasher.update(b"\n");
    hasher.update(requester_eph_pub.as_bytes());
    let digest = hasher.finalize();
    let num = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{:03} {:03}", num / 1000, num % 1000)
}

fn derive_pairing_key(
    my_private: EphemeralPrivateKey,
    peer_pub_b64: &str,
    session_id: &str,
) -> Result<[u8; 32]> {
    let peer_bytes = B64URL
        .decode(peer_pub_b64)
        .map_err(|_| ClientError::Auth("invalid peer X25519 key".into()))?;
    if peer_bytes.len() != 32 {
        return Err(ClientError::Auth("peer X25519 key must be 32 bytes".into()));
    }
    let peer = UnparsedPublicKey::new(&X25519, &peer_bytes);
    agreement::agree_ephemeral(my_private, &peer, |shared| {
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, b"cielon-pair:v1");
        let prk = salt.extract(shared);
        let info = [session_id.as_bytes()];
        let okm = prk
            .expand(&info, HkdfKeyLen(32))
            .map_err(|_| ClientError::Internal("HKDF expand failed".into()))?;
        let mut key = [0u8; 32];
        okm.fill(&mut key)
            .map_err(|_| ClientError::Internal("HKDF fill failed".into()))?;
        Ok(key)
    })
    .map_err(|_| ClientError::Auth("X25519 key agreement failed".into()))?
}

fn open_json<T: for<'de> Deserialize<'de>>(
    key_bytes: &[u8; 32],
    aad: &[u8],
    ciphertext_b64: &str,
    nonce_b64: &str,
) -> Result<T> {
    let nonce_raw = B64URL
        .decode(nonce_b64)
        .map_err(|_| ClientError::Auth("invalid AES-GCM nonce".into()))?;
    let nonce_arr: [u8; 12] = nonce_raw
        .try_into()
        .map_err(|_| ClientError::Auth("AES-GCM nonce must be 12 bytes".into()))?;
    let mut buf = B64URL
        .decode(ciphertext_b64)
        .map_err(|_| ClientError::Auth("invalid AES-GCM ciphertext".into()))?;
    let unbound = UnboundKey::new(&AES_256_GCM, key_bytes)
        .map_err(|_| ClientError::Internal("invalid AES key".into()))?;
    let key = LessSafeKey::new(unbound);
    let plain = key
        .open_in_place(Nonce::assume_unique_for_key(nonce_arr), Aad::from(aad), &mut buf)
        .map_err(|_| ClientError::Auth("E2EE decryption failed (key mismatch or tampered)".into()))?;
    serde_json::from_slice(plain)
        .map_err(|e| ClientError::Auth(format!("malformed decrypted payload: {e}")))
}

fn seal_json<T: Serialize>(
    key_bytes: &[u8; 32],
    aad: &[u8],
    value: &T,
) -> Result<(String, String)> {
    let plaintext = serde_json::to_vec(value).map_err(|e| ClientError::Internal(e.to_string()))?;
    let unbound = UnboundKey::new(&AES_256_GCM, key_bytes)
        .map_err(|_| ClientError::Internal("invalid AES key".into()))?;
    let key = LessSafeKey::new(unbound);
    let rng = SystemRandom::new();
    let mut nonce_bytes = [0u8; 12];
    rng.fill(&mut nonce_bytes)
        .map_err(|_| ClientError::Internal("failed to generate nonce".into()))?;
    let mut buf = plaintext;
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_bytes),
        Aad::from(aad),
        &mut buf,
    )
    .map_err(|_| ClientError::Internal("AES-GCM seal failed".into()))?;
    Ok((B64URL.encode(buf), B64URL.encode(nonce_bytes)))
}

struct PendingMobilePair {
    edge_url: String,
    device_seed: [u8; 32],
    device_pub: String,
    ephemeral_private: Option<EphemeralPrivateKey>,
    initiator_ephemeral_pub: String,
}

fn pending_pairs() -> &'static Mutex<HashMap<String, PendingMobilePair>> {
    static MAP: OnceLock<Mutex<HashMap<String, PendingMobilePair>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Debug, Clone)]
pub struct MobilePendingPairing {
    pub session_id: String,
    pub edge_url: String,
    pub sas: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone)]
pub struct MobilePairingCompletion {
    pub status: String,
    pub user_id: Option<String>,
    pub device_id: Option<String>,
    pub teams_imported: u32,
}

pub async fn request_device_pairing(
    dir: &Path,
    device_id: &str,
    device_name: &str,
    platform: &str,
    input: &str,
    explicit_edge: Option<&str>,
) -> Result<MobilePendingPairing> {
    let reg = load_team_registry(dir, None);
    let default_edge = validate_edge_url(explicit_edge.unwrap_or(&reg.default_edge_url))?;
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ClientError::InvalidArgument(
            "pairing code or link cannot be empty".into(),
        ));
    }
    let (edge_url, session_id, short_code, expected_pub) =
        if let Some(code) = normalize_pair_short_code(trimmed) {
            (default_edge, None, Some(code), None)
        } else {
            let parsed = reqwest::Url::parse(trimmed).map_err(|_| {
                ClientError::InvalidArgument(
                    "expected XXXX-XXXX pairing code or cielon://pair?... link".into(),
                )
            })?;
            let mut edge = None;
            let mut sid = None;
            let mut code = None;
            let mut pub_k = None;
            for (k, v) in parsed.query_pairs() {
                match k.as_ref() {
                    "edge" if !v.trim().is_empty() => edge = Some(validate_edge_url(&v)?),
                    "session" if !v.trim().is_empty() => sid = Some(v.trim().to_owned()),
                    "code" if !v.trim().is_empty() => code = normalize_pair_short_code(&v),
                    "pub" if !v.trim().is_empty() => pub_k = Some(v.trim().to_owned()),
                    _ => {}
                }
            }
            if sid.is_none() && code.is_none() {
                return Err(ClientError::InvalidArgument(
                    "pairing link is missing session or code".into(),
                ));
            }
            (edge.unwrap_or(default_edge), sid, code, pub_k)
        };

    let rng = SystemRandom::new();
    let eph_priv = EphemeralPrivateKey::generate(&X25519, &rng)
        .map_err(|_| ClientError::Internal("X25519 keygen failed".into()))?;
    let eph_pub = B64URL.encode(
        eph_priv
            .compute_public_key()
            .map_err(|_| ClientError::Internal("X25519 pubkey failed".into()))?
            .as_ref(),
    );
    let device_seed = random_seed()?;
    let device_pair = keypair_from_seed(&device_seed)?;
    let device_pub = pubkey_b64(&device_pair);

    let edge_req = edge_url.clone();
    let dev_id = device_id.to_owned();
    let dev_name = device_name.to_owned();
    let plat = platform.to_owned();
    let dev_pub_req = device_pub.clone();
    let eph_pub_req = eph_pub.clone();

    let (found_sid, init_eph_pub, expires_at) = crate::runtime::run(async move {
        let mut lookup_body = serde_json::Map::new();
        if let Some(s) = session_id {
            lookup_body.insert("sessionId".into(), serde_json::json!(s));
        }
        if let Some(c) = short_code {
            lookup_body.insert("shortCode".into(), serde_json::json!(c));
        }
        let lookup_res = http()
            .post(format!("{edge_req}/auth/native/pair/lookup"))
            .json(&serde_json::Value::Object(lookup_body))
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct LookupWire {
            session_id: String,
            initiator_ephemeral_pub: String,
            expires_at: i64,
        }
        let found: LookupWire = check_edge_response(lookup_res)
            .await?
            .json()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        if let Some(exp) = expected_pub
            && exp != found.initiator_ephemeral_pub
        {
            return Err(ClientError::Auth(
                "pairing link public key mismatch (possible MITM)".into(),
            ));
        }
        let req_res = http()
            .post(format!(
                "{edge_req}/auth/native/pair/{}/request",
                found.session_id
            ))
            .json(&serde_json::json!({
                "requesterDeviceId": dev_id,
                "requesterPubKey": dev_pub_req,
                "requesterEphemeralPub": eph_pub_req,
                "requesterName": dev_name,
                "requesterPlatform": plat,
            }))
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        check_edge_response(req_res).await?;
        Ok((found.session_id, found.initiator_ephemeral_pub, found.expires_at))
    })
    .await?;

    let sas = compute_sas(&found_sid, &init_eph_pub, &eph_pub);
    lock(pending_pairs()).insert(
        found_sid.clone(),
        PendingMobilePair {
            edge_url: edge_url.clone(),
            device_seed,
            device_pub,
            ephemeral_private: Some(eph_priv),
            initiator_ephemeral_pub: init_eph_pub,
        },
    );
    Ok(MobilePendingPairing {
        session_id: found_sid,
        edge_url,
        sas,
        expires_at,
    })
}

pub async fn complete_device_pairing(
    dir: &Path,
    session_id: &str,
) -> Result<MobilePairingCompletion> {
    let mut active = lock(pending_pairs())
        .remove(session_id)
        .ok_or_else(|| ClientError::InvalidArgument("no active pairing session".into()))?;

    let url = format!(
        "{}/auth/native/pair/{session_id}/result?requesterPubKey={}",
        active.edge_url, active.device_pub
    );
    let wire_res = crate::runtime::run(async move {
        let res = http()
            .get(&url)
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ResultWire {
            status: String,
            #[serde(default)]
            encrypted_payload: Option<String>,
        }
        let wire: ResultWire = check_edge_response(res)
            .await?
            .json()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        Ok((wire.status, wire.encrypted_payload))
    })
    .await;

    let (status, encrypted_payload) = match wire_res {
        Ok(v) => v,
        Err(err) => {
            if active.ephemeral_private.is_some() {
                lock(pending_pairs()).insert(session_id.to_owned(), active);
            }
            return Err(err);
        }
    };

    if status != "approved" {
        if status == "pending" && active.ephemeral_private.is_some() {
            lock(pending_pairs()).insert(session_id.to_owned(), active);
        }
        return Ok(MobilePairingCompletion {
            status,
            user_id: None,
            device_id: None,
            teams_imported: 0,
        });
    }

    let blob = encrypted_payload
        .ok_or_else(|| ClientError::Auth("pairing approved without encrypted payload".into()))?;
    let (nonce_b64, ciphertext_b64) = blob
        .split_once('.')
        .ok_or_else(|| ClientError::Auth("malformed E2EE pairing payload".into()))?;
    let eph_priv = active
        .ephemeral_private
        .take()
        .ok_or_else(|| ClientError::Auth("pairing session already consumed".into()))?;
    let aes_key = derive_pairing_key(eph_priv, &active.initiator_ephemeral_pub, session_id)?;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PairingPayload {
        cert: DeviceDelegationCert,
        cert_sig: String,
        #[serde(default)]
        root_seed_b64: Option<String>,
        #[serde(default)]
        display_name: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        teams: Vec<NativeTeamEntry>,
    }

    let payload: PairingPayload = open_json(&aes_key, session_id.as_bytes(), ciphertext_b64, nonce_b64)?;
    let root_seed = match payload.root_seed_b64 {
        Some(ref b64) => {
            let raw = B64URL
                .decode(b64)
                .map_err(|_| ClientError::Auth("invalid root seed in payload".into()))?;
            let arr: [u8; 32] = raw
                .try_into()
                .map_err(|_| ClientError::Auth("root seed must be 32 bytes".into()))?;
            Some(arr)
        }
        None => None,
    };
    let installed = NativeIdentity::install_delegated(
        dir,
        payload.cert,
        payload.cert_sig,
        active.device_seed,
        root_seed,
    )?;

    if payload.display_name.is_some() || payload.title.is_some() {
        let mut prof = load_local_profile(dir);
        if payload.display_name.is_some() {
            prof.display_name = payload.display_name;
        }
        if payload.title.is_some() {
            prof.title = payload.title;
        }
        let _ = save_local_profile(dir, &prof);
    }

    let mut imported = 0u32;
    for team in payload.teams {
        if upsert_team(dir, team, None).is_ok() {
            imported += 1;
        }
    }

    Ok(MobilePairingCompletion {
        status: "completed".into(),
        user_id: Some(installed.user_id().to_owned()),
        device_id: Some(installed.device_id().to_owned()),
        teams_imported: imported,
    })
}

#[derive(Debug, Clone)]
pub struct NativeBookmarksSync {
    pub version: u64,
    pub teams_count: u32,
    pub imported_from_remote: u32,
}

pub async fn sync_encrypted_bookmarks(
    dir: &Path,
    identity: &NativeIdentity,
    explicit_edge: Option<&str>,
) -> Result<NativeBookmarksSync> {
    let root_seed = identity.root_seed.ok_or_else(|| {
        ClientError::Auth(
            "encrypted team bookmarks sync requires a primary device holding the root key".into(),
        )
    })?;
    let mut hasher = Sha256::new();
    hasher.update(b"cielon-bookmarks-key:v1:");
    hasher.update(root_seed);
    let digest = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest[..32]);
    let aad = format!("cielon-bookmarks:v1:{}", identity.user_id());

    let reg = load_team_registry(dir, None);
    let base = validate_edge_url(explicit_edge.unwrap_or(&reg.default_edge_url))?;
    let profile = load_local_profile(dir);
    let tok = mint_native_token(identity, &profile, &base, None).await?;

    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Blob {
        v: u32,
        teams: Vec<NativeTeamEntry>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct WireRec {
        ciphertext: String,
        nonce: String,
        version: u64,
    }
    #[derive(Deserialize)]
    struct GetWire {
        bookmarks: Option<WireRec>,
    }

    let base_get = base.clone();
    let bearer_get = tok.access_token.clone();
    let remote = crate::runtime::run(async move {
        let res = http()
            .get(format!("{base_get}/auth/native/bookmarks"))
            .bearer_auth(&bearer_get)
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        let w: GetWire = check_edge_response(res)
            .await?
            .json()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        Ok(w.bookmarks)
    })
    .await?;

    let mut local_reg = load_team_registry(dir, None);
    let mut imported = 0u32;
    let mut expected_version = 0u64;
    if let Some(rec) = remote {
        expected_version = rec.version;
        let blob: Blob = open_json(&key, aad.as_bytes(), &rec.ciphertext, &rec.nonce)?;
        for team in blob.teams {
            if !local_reg.teams.iter().any(|t| t.org_id == team.org_id) {
                upsert_team(dir, team, None)?;
                imported += 1;
            }
        }
        local_reg = load_team_registry(dir, None);
    }

    let (ciphertext, nonce) = seal_json(
        &key,
        aad.as_bytes(),
        &Blob {
            v: 1,
            teams: local_reg.teams.clone(),
        },
    )?;

    #[derive(Deserialize)]
    struct PutWire {
        bookmarks: WireRec,
    }
    let version = crate::runtime::run(async move {
        let res = http()
            .put(format!("{base}/auth/native/bookmarks"))
            .bearer_auth(&tok.access_token)
            .json(&serde_json::json!({
                "ciphertext": ciphertext,
                "nonce": nonce,
                "expectedVersion": expected_version,
            }))
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        let w: PutWire = check_edge_response(res)
            .await?
            .json()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        Ok(w.bookmarks.version)
    })
    .await?;

    Ok(NativeBookmarksSync {
        version,
        teams_count: local_reg.teams.len() as u32,
        imported_from_remote: imported,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_cid_and_recovery_key_match_desktop_and_edge() {
        let zeros = B64URL.encode([0u8; 32]);
        assert_eq!(
            derive_native_user_id(&zeros).as_deref(),
            Some("cid_32dvoh23rilst7nprzxy47rxiy")
        );
        let dir = tempfile::tempdir().unwrap();
        let id = NativeIdentity::load_or_create(dir.path(), "ios-1", "iPhone", "ios").unwrap();
        assert!(id.user_id().starts_with("cid_"));
        let key = id.export_recovery_key().unwrap();
        assert!(key.starts_with("CLN-REC-"));

        let dir2 = tempfile::tempdir().unwrap();
        let restored = NativeIdentity::restore_from_recovery_key(
            dir2.path(),
            "android-1",
            "Pixel",
            "android",
            &key,
        )
        .unwrap();
        assert_eq!(restored.user_id(), id.user_id());
    }

    #[test]
    fn mobile_sas_matches_desktop_and_edge_spec() {
        let sas = compute_sas("pair_123", "init_pub", "req_pub");
        assert_eq!(sas.len(), 7);
        assert_eq!(sas, compute_sas("pair_123", "init_pub", "req_pub"));
    }

    #[test]
    fn parse_join_input_percent_decodes_fragment_edge_and_code() {
        let code = "CLN-ABCD-EFGH-JKLM-NPQR-STUV-WXYZ";
        let default_edge = "https://edge.cielon.dev";

        let frag_encoded = format!(
            "cielon://join#edge=https%3A%2F%2Fteam.example.com%3A8443%2Fedge&code={code}"
        );
        let parsed = parse_join_input(&frag_encoded, default_edge).unwrap();
        assert_eq!(parsed.edge_url, "https://team.example.com:8443/edge");
        assert_eq!(parsed.code, code);
        assert!(parsed.is_custom_edge);

        let query_code_frag_edge = format!(
            "https://cielon.dev/join?code={code}#edge=https%3A%2F%2Fselfhost.example.com"
        );
        let parsed2 = parse_join_input(&query_code_frag_edge, default_edge).unwrap();
        assert_eq!(parsed2.edge_url, "https://selfhost.example.com");
        assert_eq!(parsed2.code, code);
        assert!(parsed2.is_custom_edge);

        let both_encoded =
            "cielon://join#edge=https%3A%2F%2Fedge.cielon.dev&code=CLN%2DABCD%2DEFGH%2DJKLM%2DNPQR%2DSTUV%2DWXYZ";
        let parsed3 = parse_join_input(both_encoded, default_edge).unwrap();
        assert_eq!(parsed3.edge_url, default_edge);
        assert_eq!(parsed3.code, code);
        assert!(!parsed3.is_custom_edge);
    }
}
