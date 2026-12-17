use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{self, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::hkdf;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::EngineError;
use crate::http_error::describe_http_error;
use crate::identity::{
    DEFAULT_CIELON_EDGE_URL, DeviceDelegationCert, NativeDeviceTier, NativeIdentity, TeamEntry,
    generate_ed25519_keypair, load_local_profile, load_team_registry, save_local_profile,
    upsert_team, validate_edge_url,
};

const PAIR_CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

struct HkdfKeyLen(usize);

impl hkdf::KeyType for HkdfKeyLen {
    fn len(&self) -> usize {
        self.0
    }
}

pub fn generate_x25519_ephemeral() -> Result<(EphemeralPrivateKey, String), EngineError> {
    let rng = SystemRandom::new();
    let priv_key = EphemeralPrivateKey::generate(&X25519, &rng)
        .map_err(|_| EngineError::Other("failed to generate X25519 keypair".into()))?;
    let pub_key = priv_key
        .compute_public_key()
        .map_err(|_| EngineError::Other("failed to derive X25519 public key".into()))?;
    Ok((priv_key, B64URL.encode(pub_key.as_ref())))
}

pub fn derive_pairing_key(
    my_private: EphemeralPrivateKey,
    peer_pub_b64: &str,
    session_id: &str,
) -> Result<[u8; 32], EngineError> {
    let peer_bytes = B64URL
        .decode(peer_pub_b64)
        .map_err(|_| EngineError::Other("invalid peer X25519 public key encoding".into()))?;
    if peer_bytes.len() != 32 {
        return Err(EngineError::Other(
            "peer X25519 public key must be 32 bytes".into(),
        ));
    }
    let peer = UnparsedPublicKey::new(&X25519, &peer_bytes);
    agreement::agree_ephemeral(my_private, &peer, |shared| {
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, b"cielon-pair:v1");
        let prk = salt.extract(shared);
        let info = [session_id.as_bytes()];
        let okm = prk
            .expand(&info, HkdfKeyLen(32))
            .map_err(|_| EngineError::Other("HKDF expand failed".into()))?;
        let mut key = [0u8; 32];
        okm.fill(&mut key)
            .map_err(|_| EngineError::Other("HKDF fill failed".into()))?;
        Ok(key)
    })
    .map_err(|_| EngineError::Other("X25519 key agreement failed".into()))?
}

/// Deterministic 6-digit Short Authentication String (SAS) shown on both devices
/// before the primary device clicks Approve.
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

pub fn derive_bookmarks_key(root_seed: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"cielon-bookmarks-key:v1:");
    hasher.update(root_seed);
    let digest = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest[..32]);
    key
}

pub fn seal_json<T: Serialize>(
    key_bytes: &[u8; 32],
    aad: &[u8],
    value: &T,
) -> Result<(String, String), EngineError> {
    let plaintext = serde_json::to_vec(value)
        .map_err(|e| EngineError::Other(format!("serialize secret payload: {e}")))?;
    let unbound = UnboundKey::new(&AES_256_GCM, key_bytes)
        .map_err(|_| EngineError::Other("invalid AES-256-GCM key".into()))?;
    let key = LessSafeKey::new(unbound);
    let rng = SystemRandom::new();
    let mut nonce_bytes = [0u8; 12];
    rng.fill(&mut nonce_bytes)
        .map_err(|_| EngineError::Other("failed to generate AES-GCM nonce".into()))?;
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let mut in_out = plaintext;
    key.seal_in_place_append_tag(nonce, Aad::from(aad), &mut in_out)
        .map_err(|_| EngineError::Other("AES-256-GCM seal failed".into()))?;
    Ok((B64URL.encode(in_out), B64URL.encode(nonce_bytes)))
}

pub fn open_json<T: for<'de> Deserialize<'de>>(
    key_bytes: &[u8; 32],
    aad: &[u8],
    ciphertext_b64: &str,
    nonce_b64: &str,
) -> Result<T, EngineError> {
    let nonce_raw = B64URL
        .decode(nonce_b64)
        .map_err(|_| EngineError::Other("invalid AES-GCM nonce encoding".into()))?;
    let nonce_arr: [u8; 12] = nonce_raw
        .try_into()
        .map_err(|_| EngineError::Other("AES-GCM nonce must be 12 bytes".into()))?;
    let mut buf = B64URL
        .decode(ciphertext_b64)
        .map_err(|_| EngineError::Other("invalid AES-GCM ciphertext encoding".into()))?;
    let unbound = UnboundKey::new(&AES_256_GCM, key_bytes)
        .map_err(|_| EngineError::Other("invalid AES-256-GCM key".into()))?;
    let key = LessSafeKey::new(unbound);
    let plain = key
        .open_in_place(Nonce::assume_unique_for_key(nonce_arr), Aad::from(aad), &mut buf)
        .map_err(|_| EngineError::Other("failed to decrypt E2EE payload (key mismatch or tampered)".into()))?;
    serde_json::from_slice(plain)
        .map_err(|e| EngineError::Other(format!("malformed decrypted payload: {e}")))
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
pub struct ParsedPairInput {
    pub edge_url: String,
    pub session_id: Option<String>,
    pub short_code: Option<String>,
    pub initiator_ephemeral_pub: Option<String>,
}

pub fn parse_pair_input(raw: &str, default_edge: &str) -> Result<ParsedPairInput, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(EngineError::Other("pairing code or URL cannot be empty".into()));
    }
    let fallback_edge = validate_edge_url(default_edge)?;
    if let Some(code) = normalize_pair_short_code(trimmed) {
        return Ok(ParsedPairInput {
            edge_url: fallback_edge,
            session_id: None,
            short_code: Some(code),
            initiator_ephemeral_pub: None,
        });
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| EngineError::Other("invalid pairing link or short code (expected XXXX-XXXX or cielon://pair?...)".into()))?;
    let mut edge: Option<String> = None;
    let mut session_id: Option<String> = None;
    let mut short_code: Option<String> = None;
    let mut pub_key: Option<String> = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "edge" if !v.trim().is_empty() => edge = Some(validate_edge_url(&v)?),
            "session" if !v.trim().is_empty() => session_id = Some(v.trim().to_string()),
            "code" if !v.trim().is_empty() => short_code = normalize_pair_short_code(&v),
            "pub" if !v.trim().is_empty() => pub_key = Some(v.trim().to_string()),
            _ => {}
        }
    }
    if session_id.is_none() && short_code.is_none() {
        return Err(EngineError::Other("pairing link is missing session or code".into()));
    }
    Ok(ParsedPairInput {
        edge_url: edge.unwrap_or(fallback_edge),
        session_id,
        short_code,
        initiator_ephemeral_pub: pub_key,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingPayload {
    pub v: u32,
    pub cert: DeviceDelegationCert,
    pub cert_sig: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_seed_b64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub teams: Vec<TeamEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartedPairing {
    pub session_id: String,
    pub short_code: String,
    pub pair_url: String,
    pub expires_at: i64,
    pub edge_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingStatusView {
    pub session_id: String,
    pub short_code: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester_platform: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sas: Option<String>,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPairRequestView {
    pub session_id: String,
    pub edge_url: String,
    pub sas: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCompletionView {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default)]
    pub teams_imported: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookmarksSyncResult {
    pub version: u64,
    pub teams_count: usize,
    pub imported_from_remote: usize,
}

pub(crate) struct ActiveInitiatorPairing {
    pub session_id: String,
    pub edge_url: String,
    pub ephemeral_private: Option<EphemeralPrivateKey>,
    pub ephemeral_pub: String,
}

pub(crate) struct ActiveRequesterPairing {
    pub session_id: String,
    pub edge_url: String,
    pub device_seed: [u8; 32],
    pub device_pub: String,
    pub ephemeral_private: Option<EphemeralPrivateKey>,
    pub initiator_ephemeral_pub: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EdgeErrorBody {
    error: Option<String>,
    message: Option<String>,
}

async fn edge_error(res: reqwest::Response, action: &str) -> EngineError {
    let status = res.status().as_u16();
    let body = res.json::<EdgeErrorBody>().await.ok();
    let detail = body
        .as_ref()
        .and_then(|b| b.message.as_deref().or(b.error.as_deref()))
        .unwrap_or("request failed");
    EngineError::Other(format!("{action} failed (HTTP {status}): {detail}"))
}

pub(crate) async fn start_pairing(
    http: &reqwest::Client,
    edge_url: &str,
    bearer: &str,
) -> Result<(StartedPairing, ActiveInitiatorPairing), EngineError> {
    let base = validate_edge_url(edge_url)?;
    let (eph_priv, eph_pub) = generate_x25519_ephemeral()?;
    let res = http
        .post(format!("{base}/auth/native/pair/start"))
        .bearer_auth(bearer)
        .json(&serde_json::json!({ "initiatorEphemeralPub": eph_pub }))
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(edge_error(res, "start device pairing").await);
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Wire {
        session_id: String,
        short_code: String,
        expires_at: i64,
        pair_url: String,
    }
    let wire: Wire = res
        .json()
        .await
        .map_err(|e| EngineError::Other(format!("malformed pair start response: {}", describe_http_error(e))))?;
    let started = StartedPairing {
        session_id: wire.session_id.clone(),
        short_code: wire.short_code,
        pair_url: wire.pair_url,
        expires_at: wire.expires_at,
        edge_url: base.clone(),
    };
    let active = ActiveInitiatorPairing {
        session_id: wire.session_id,
        edge_url: base,
        ephemeral_private: Some(eph_priv),
        ephemeral_pub: eph_pub,
    };
    Ok((started, active))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePairingStatus {
    pub session_id: String,
    pub short_code: String,
    pub status: String,
    #[serde(default)]
    pub requester_device_id: Option<String>,
    #[serde(default)]
    pub requester_pub_key: Option<String>,
    #[serde(default)]
    pub requester_ephemeral_pub: Option<String>,
    #[serde(default)]
    pub requester_name: Option<String>,
    #[serde(default)]
    pub requester_platform: Option<String>,
    pub expires_at: i64,
}

pub(crate) async fn fetch_pairing_status(
    http: &reqwest::Client,
    edge_url: &str,
    bearer: &str,
    session_id: &str,
) -> Result<WirePairingStatus, EngineError> {
    let base = validate_edge_url(edge_url)?;
    let res = http
        .get(format!("{base}/auth/native/pair/{session_id}/status"))
        .bearer_auth(bearer)
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(edge_error(res, "poll device pairing").await);
    }
    res.json::<WirePairingStatus>()
        .await
        .map_err(|e| EngineError::Other(format!("malformed pairing status: {}", describe_http_error(e))))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn approve_pairing_on_edge(
    http: &reqwest::Client,
    data_dir: &std::path::Path,
    identity: &NativeIdentity,
    edge_url: &str,
    bearer: &str,
    session_id: &str,
    initiator_eph_priv: EphemeralPrivateKey,
    requester: &WirePairingStatus,
    grant_full_tier: bool,
) -> Result<(), EngineError> {
    let req_device_id = requester
        .requester_device_id
        .as_deref()
        .ok_or_else(|| EngineError::Other("no device has requested pairing yet".into()))?;
    let req_pub = requester
        .requester_pub_key
        .as_deref()
        .ok_or_else(|| EngineError::Other("missing requester device key".into()))?;
    let req_eph_pub = requester
        .requester_ephemeral_pub
        .as_deref()
        .ok_or_else(|| EngineError::Other("missing requester ephemeral key".into()))?;

    let tier = if grant_full_tier {
        NativeDeviceTier::Full
    } else {
        NativeDeviceTier::Delegate
    };
    let cert = DeviceDelegationCert {
        v: 1,
        user_id: identity.user_id().to_string(),
        root_pub_key: identity.root_pub_key().to_string(),
        device_id: req_device_id.to_string(),
        device_pub_key: req_pub.to_string(),
        issued_at: crate::now_ms(),
        tier,
        device_name: requester.requester_name.clone(),
        platform: requester.requester_platform.clone(),
    };
    let cert_sig = identity.sign_delegated_cert(&cert)?;
    let root_seed_b64 = if grant_full_tier {
        identity.root_seed().map(|s| B64URL.encode(s))
    } else {
        None
    };
    let profile = load_local_profile(data_dir);
    let reg = load_team_registry(data_dir, Some(DEFAULT_CIELON_EDGE_URL));
    let payload = PairingPayload {
        v: 1,
        cert,
        cert_sig,
        root_seed_b64,
        display_name: profile.display_name,
        title: profile.title,
        teams: reg.teams,
    };

    let aes_key = derive_pairing_key(initiator_eph_priv, req_eph_pub, session_id)?;
    let (ciphertext, nonce) = seal_json(&aes_key, session_id.as_bytes(), &payload)?;
    let encrypted_payload = format!("{nonce}.{ciphertext}");

    let base = validate_edge_url(edge_url)?;
    let res = http
        .post(format!("{base}/auth/native/pair/{session_id}/approve"))
        .bearer_auth(bearer)
        .json(&serde_json::json!({ "encryptedPayload": encrypted_payload }))
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(edge_error(res, "approve device pairing").await);
    }
    Ok(())
}

pub(crate) async fn deny_pairing_on_edge(
    http: &reqwest::Client,
    edge_url: &str,
    bearer: &str,
    session_id: &str,
) -> Result<(), EngineError> {
    let base = validate_edge_url(edge_url)?;
    let res = http
        .post(format!("{base}/auth/native/pair/{session_id}/deny"))
        .bearer_auth(bearer)
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(edge_error(res, "deny device pairing").await);
    }
    Ok(())
}

pub(crate) async fn submit_pairing_request(
    http: &reqwest::Client,
    data_dir: &std::path::Path,
    input: &str,
    explicit_edge: Option<&str>,
    device_name: Option<&str>,
    fallback_default_edge: &str,
) -> Result<(PendingPairRequestView, ActiveRequesterPairing), EngineError> {
    let reg = load_team_registry(data_dir, Some(fallback_default_edge));
    let default_edge = explicit_edge.unwrap_or(&reg.default_edge_url);
    let parsed = parse_pair_input(input, default_edge)?;

    // Lookup session on Edge to resolve shortCode -> sessionId + initiatorEphemeralPub
    let mut lookup_body = serde_json::Map::new();
    if let Some(sid) = &parsed.session_id {
        lookup_body.insert("sessionId".into(), serde_json::json!(sid));
    }
    if let Some(code) = &parsed.short_code {
        lookup_body.insert("shortCode".into(), serde_json::json!(code));
    }
    let lookup_res = http
        .post(format!("{}/auth/native/pair/lookup", parsed.edge_url))
        .json(&serde_json::Value::Object(lookup_body))
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !lookup_res.status().is_success() {
        return Err(edge_error(lookup_res, "lookup pairing session").await);
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LookupWire {
        session_id: String,
        initiator_ephemeral_pub: String,
        expires_at: i64,
    }
    let found: LookupWire = lookup_res
        .json()
        .await
        .map_err(|e| EngineError::Other(format!("malformed pairing lookup: {}", describe_http_error(e))))?;
    if let Some(expected_pub) = &parsed.initiator_ephemeral_pub
        && expected_pub != &found.initiator_ephemeral_pub
    {
        return Err(EngineError::Other(
            "pairing link public key does not match server session (possible MITM)".into(),
        ));
    }

    let device_id = crate::load_or_create_device_id(data_dir)?;
    let (device_seed, device_pub) = generate_ed25519_keypair()?;
    let (eph_priv, eph_pub) = generate_x25519_ephemeral()?;
    let sas = compute_sas(&found.session_id, &found.initiator_ephemeral_pub, &eph_pub);
    let label = device_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| crate::local_device_name(&device_id));

    let req_res = http
        .post(format!(
            "{}/auth/native/pair/{}/request",
            parsed.edge_url, found.session_id
        ))
        .json(&serde_json::json!({
            "requesterDeviceId": device_id,
            "requesterPubKey": device_pub,
            "requesterEphemeralPub": eph_pub,
            "requesterName": label,
            "requesterPlatform": std::env::consts::OS,
        }))
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !req_res.status().is_success() {
        return Err(edge_error(req_res, "request device pairing").await);
    }

    let view = PendingPairRequestView {
        session_id: found.session_id.clone(),
        edge_url: parsed.edge_url.clone(),
        sas,
        expires_at: found.expires_at,
    };
    let active = ActiveRequesterPairing {
        session_id: found.session_id,
        edge_url: parsed.edge_url,
        device_seed,
        device_pub,
        ephemeral_private: Some(eph_priv),
        initiator_ephemeral_pub: found.initiator_ephemeral_pub,
    };
    Ok((view, active))
}

pub(crate) async fn poll_and_install_pairing_result(
    http: &reqwest::Client,
    data_dir: &std::path::Path,
    active: &mut ActiveRequesterPairing,
    fallback_default_edge: &str,
) -> Result<(PairingCompletionView, Option<NativeIdentity>), EngineError> {
    let url = format!(
        "{}/auth/native/pair/{}/result?requesterPubKey={}",
        active.edge_url, active.session_id, active.device_pub
    );
    let res = http
        .get(&url)
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(edge_error(res, "poll pairing result").await);
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ResultWire {
        status: String,
        #[serde(default)]
        encrypted_payload: Option<String>,
    }
    let wire: ResultWire = res
        .json()
        .await
        .map_err(|e| EngineError::Other(format!("malformed pairing result: {}", describe_http_error(e))))?;
    if wire.status != "approved" {
        return Ok((
            PairingCompletionView {
                status: wire.status,
                user_id: None,
                device_id: None,
                teams_imported: 0,
            },
            None,
        ));
    }
    let blob = wire
        .encrypted_payload
        .ok_or_else(|| EngineError::Other("pairing approved without encrypted payload".into()))?;
    let (nonce_b64, ciphertext_b64) = blob
        .split_once('.')
        .ok_or_else(|| EngineError::Other("malformed E2EE pairing payload format".into()))?;
    let eph_priv = active
        .ephemeral_private
        .take()
        .ok_or_else(|| EngineError::Other("pairing session already consumed".into()))?;
    let aes_key = derive_pairing_key(eph_priv, &active.initiator_ephemeral_pub, &active.session_id)?;
    let payload: PairingPayload = open_json(&aes_key, active.session_id.as_bytes(), ciphertext_b64, nonce_b64)?;

    let root_seed = match payload.root_seed_b64 {
        Some(ref b64) => {
            let raw = B64URL
                .decode(b64)
                .map_err(|_| EngineError::Other("invalid root seed encoding in pairing payload".into()))?;
            let arr: [u8; 32] = raw
                .try_into()
                .map_err(|_| EngineError::Other("root seed must be 32 bytes".into()))?;
            Some(arr)
        }
        None => None,
    };

    let installed = NativeIdentity::install_delegated(
        data_dir,
        payload.cert,
        payload.cert_sig,
        active.device_seed,
        root_seed,
    )?;

    if payload.display_name.is_some() || payload.title.is_some() {
        let mut prof = load_local_profile(data_dir);
        if payload.display_name.is_some() {
            prof.display_name = payload.display_name;
        }
        if payload.title.is_some() {
            prof.title = payload.title;
        }
        let _ = save_local_profile(data_dir, &prof);
    }

    let mut imported = 0usize;
    for team in payload.teams {
        if upsert_team(data_dir, team, Some(fallback_default_edge)).is_ok() {
            imported += 1;
        }
    }

    Ok((
        PairingCompletionView {
            status: "completed".into(),
            user_id: Some(installed.user_id().to_string()),
            device_id: Some(installed.device_id().to_string()),
            teams_imported: imported,
        },
        Some(installed),
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EncryptedBookmarksBlob {
    v: u32,
    teams: Vec<TeamEntry>,
}

/// Zero-knowledge encrypted team bookmarks sync: pulls remote encrypted team list,
/// merges union by `org_id` with local `teams.json`, and pushes back if local has newer entries.
pub async fn sync_encrypted_bookmarks(
    http: &reqwest::Client,
    data_dir: &std::path::Path,
    identity: &NativeIdentity,
    edge_url: &str,
    bearer: &str,
    fallback_default_edge: &str,
) -> Result<BookmarksSyncResult, EngineError> {
    let root_seed = identity.root_seed().ok_or_else(|| {
        EngineError::PermissionDenied(
            "encrypted team bookmark sync requires a primary device holding the root key".into(),
        )
    })?;
    let key = derive_bookmarks_key(&root_seed);
    let aad = format!("cielon-bookmarks:v1:{}", identity.user_id());
    let base = validate_edge_url(edge_url)?;

    // 1. Fetch remote encrypted bookmarks
    let get_res = http
        .get(format!("{base}/auth/native/bookmarks"))
        .bearer_auth(bearer)
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !get_res.status().is_success() {
        return Err(edge_error(get_res, "fetch team bookmarks").await);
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
    let remote = get_res
        .json::<GetWire>()
        .await
        .map_err(|e| EngineError::Other(format!("malformed bookmarks response: {}", describe_http_error(e))))?
        .bookmarks;

    let mut local_reg = load_team_registry(data_dir, Some(fallback_default_edge));
    let mut imported_from_remote = 0usize;
    let mut expected_version = 0u64;

    if let Some(rec) = remote {
        expected_version = rec.version;
        let blob: EncryptedBookmarksBlob =
            open_json(&key, aad.as_bytes(), &rec.ciphertext, &rec.nonce)?;
        for remote_team in blob.teams {
            if !local_reg.teams.iter().any(|t| t.org_id == remote_team.org_id) {
                upsert_team(data_dir, remote_team, Some(fallback_default_edge))?;
                imported_from_remote += 1;
            }
        }
        local_reg = load_team_registry(data_dir, Some(fallback_default_edge));
    }

    // 2. Seal merged team list and push
    let (ciphertext, nonce) = seal_json(
        &key,
        aad.as_bytes(),
        &EncryptedBookmarksBlob {
            v: 1,
            teams: local_reg.teams.clone(),
        },
    )?;
    let put_res = http
        .put(format!("{base}/auth/native/bookmarks"))
        .bearer_auth(bearer)
        .json(&serde_json::json!({
            "ciphertext": ciphertext,
            "nonce": nonce,
            "expectedVersion": expected_version,
        }))
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !put_res.status().is_success() {
        return Err(edge_error(put_res, "save team bookmarks").await);
    }
    #[derive(Deserialize)]
    struct PutWire {
        bookmarks: WireRec,
    }
    let saved = put_res
        .json::<PutWire>()
        .await
        .map_err(|e| EngineError::Other(format!("malformed bookmarks put response: {}", describe_http_error(e))))?
        .bookmarks;

    Ok(BookmarksSyncResult {
        version: saved.version,
        teams_count: local_reg.teams.len(),
        imported_from_remote,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e2ee_x25519_aes_gcm_and_sas_roundtrip() {
        let (init_priv, init_pub) = generate_x25519_ephemeral().unwrap();
        let (req_priv, req_pub) = generate_x25519_ephemeral().unwrap();
        let sid = "pair_0123456789abcdef01234567";

        let sas_a = compute_sas(sid, &init_pub, &req_pub);
        let sas_b = compute_sas(sid, &init_pub, &req_pub);
        assert_eq!(sas_a, sas_b);
        assert_eq!(sas_a.len(), 7); // "NNN NNN"

        let key_init = derive_pairing_key(init_priv, &req_pub, sid).unwrap();
        let key_req = derive_pairing_key(req_priv, &init_pub, sid).unwrap();
        assert_eq!(key_init, key_req);

        let secret = serde_json::json!({ "hello": "world", "n": 42 });
        let (ct, nonce) = seal_json(&key_init, sid.as_bytes(), &secret).unwrap();
        let opened: serde_json::Value = open_json(&key_req, sid.as_bytes(), &ct, &nonce).unwrap();
        assert_eq!(opened, secret);

        // Wrong AAD fails authentication tag
        assert!(open_json::<serde_json::Value>(&key_req, b"wrong_session", &ct, &nonce).is_err());
    }

    #[test]
    fn parse_pair_input_accepts_short_code_and_deep_link() {
        let bare = parse_pair_input("abcd efgh", "https://edge.cielon.dev").unwrap();
        assert_eq!(bare.short_code.as_deref(), Some("ABCD-EFGH"));
        assert_eq!(bare.edge_url, "https://edge.cielon.dev");

        let link = parse_pair_input(
            "cielon://pair?edge=https%3A%2F%2Fedge.acme.internal&session=pair_aaaaaaaaaaaaaaaaaaaaaaaa&code=WXYZ-2345",
            "https://edge.cielon.dev",
        )
        .unwrap();
        assert_eq!(link.edge_url, "https://edge.acme.internal");
        assert_eq!(link.session_id.as_deref(), Some("pair_aaaaaaaaaaaaaaaaaaaaaaaa"));
        assert_eq!(link.short_code.as_deref(), Some("WXYZ-2345"));
    }
}
