use std::collections::BTreeSet;
use std::sync::Mutex;

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::error::{HostError, HostResult};

pub const TS_HEADER: &str = "x-cielon-ts";
pub const SIG_HEADER: &str = "x-cielon-sig";
pub const MAX_CLOCK_SKEW_MS: i64 = 120_000;
pub const DEFAULT_REPLAY_CACHE_CAPACITY: usize = 10_000;

type HmacSha256 = Hmac<Sha256>;

/// Validated auth headers checked BEFORE buffering a request body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedAuthHeaders {
    pub ts_ms: i64,
    pub sig_bytes: [u8; 32],
}

/// Canonical signing payload shared between `edge/src/cloud/providers/gcp-microvm.ts`
/// and `crates/microvm-host/src/auth.rs`:
/// `{ts_ms}\n{UPPERCASE_METHOD}\n{path_and_query}\n{sha256_hex(body)}`
pub fn canonical_message(ts_ms: i64, method: &str, path_and_query: &str, body: &[u8]) -> String {
    let body_hash = hex::encode(Sha256::digest(body));
    format!(
        "{}\n{}\n{}\n{}",
        ts_ms,
        method.to_ascii_uppercase(),
        path_and_query,
        body_hash
    )
}

pub fn sign_request(
    secret: &str,
    ts_ms: i64,
    method: &str,
    path_and_query: &str,
    body: &[u8],
) -> String {
    let msg = canonical_message(ts_ms, method, path_and_query, body);
    let mut mac =
        HmacSha256::new_from_slice(secret.trim().as_bytes()).expect("HMAC accepts any key size");
    mac.update(msg.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// Validate `x-cielon-ts` (clock skew window) and `x-cielon-sig` (32-byte hex format)
/// BEFORE buffering any request body bytes.
pub fn verify_auth_headers(
    secret: &str,
    ts_header: Option<&str>,
    sig_header: Option<&str>,
    now_ms: i64,
) -> HostResult<ParsedAuthHeaders> {
    let trimmed_secret = secret.trim();
    if trimmed_secret.is_empty() {
        return Err(HostError::internal(
            "auth_unconfigured",
            "Host auth secret is empty",
            false,
        ));
    }
    let raw_ts = ts_header
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            HostError::unauthorized("missing_auth_timestamp", "Missing x-cielon-ts header")
        })?;
    let ts_ms: i64 = raw_ts
        .parse()
        .map_err(|_| HostError::unauthorized("bad_auth_timestamp", "Invalid x-cielon-ts header"))?;
    if now_ms.abs_diff(ts_ms) > MAX_CLOCK_SKEW_MS as u64 {
        return Err(HostError::unauthorized(
            "stale_auth_timestamp",
            "Request timestamp outside allowed clock skew window",
        ));
    }
    let raw_sig = sig_header
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            HostError::unauthorized("missing_auth_signature", "Missing x-cielon-sig header")
        })?;
    let mut sig_bytes = [0; 32];
    hex::decode_to_slice(raw_sig, &mut sig_bytes).map_err(|_| {
        HostError::unauthorized("bad_auth_signature", "Expected a 32-byte hex signature")
    })?;
    Ok(ParsedAuthHeaders { ts_ms, sig_bytes })
}

/// Complete constant-time HMAC verification against the buffered request body.
pub fn verify_body_signature(
    secret: &str,
    parsed: &ParsedAuthHeaders,
    method: &str,
    path_and_query: &str,
    body: &[u8],
) -> HostResult<()> {
    let trimmed_secret = secret.trim();
    if trimmed_secret.is_empty() {
        return Err(HostError::internal(
            "auth_unconfigured",
            "Host auth secret is empty",
            false,
        ));
    }
    let expected_hex = sign_request(trimmed_secret, parsed.ts_ms, method, path_and_query, body);
    let expected = hex::decode(expected_hex).expect("valid hex");

    let valid = expected.len() == parsed.sig_bytes.len()
        && bool::from(parsed.sig_bytes.as_slice().ct_eq(&expected));
    if !valid {
        return Err(HostError::unauthorized(
            "invalid_auth_signature",
            "Invalid request HMAC signature",
        ));
    }
    Ok(())
}

pub fn verify_request(
    secret: &str,
    ts_header: Option<&str>,
    sig_header: Option<&str>,
    now_ms: i64,
    method: &str,
    path_and_query: &str,
    body: &[u8],
) -> HostResult<()> {
    let parsed = verify_auth_headers(secret, ts_header, sig_header, now_ms)?;
    verify_body_signature(secret, &parsed, method, path_and_query, body)
}

/// Bounded in-memory HMAC signature replay cache for mutating requests within the
/// `±MAX_CLOCK_SKEW_MS` validity window.
pub struct ReplayCache {
    max_entries: usize,
    state: Mutex<BTreeSet<(i64, [u8; 32])>>,
}

impl Default for ReplayCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplayCache {
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_REPLAY_CACHE_CAPACITY)
    }

    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            state: Mutex::new(BTreeSet::new()),
        }
    }

    /// Reject if `sig` has already been seen within its validity window; otherwise
    /// record it until `ts_ms + MAX_CLOCK_SKEW_MS` (after which timestamp skew checks
    /// reject it automatically).
    pub fn check_and_record(&self, sig: [u8; 32], ts_ms: i64, now_ms: i64) -> HostResult<()> {
        let mut guard = self.state.lock().expect("replay cache mutex poisoned");

        // Check again after streaming. A slow request may have crossed the expiry
        // boundary while another request pruned its signature.
        if now_ms.abs_diff(ts_ms) > MAX_CLOCK_SKEW_MS as u64 {
            return Err(HostError::unauthorized(
                "stale_auth_timestamp",
                "Signature expired",
            ));
        }
        while guard.first().is_some_and(|(expires, _)| *expires < now_ms) {
            guard.pop_first();
        }
        // The verified signature binds the timestamp, so one ordered set is enough.
        let key = (ts_ms.saturating_add(MAX_CLOCK_SKEW_MS), sig);
        if guard.contains(&key) {
            return Err(HostError::unauthorized(
                "replayed_auth_signature",
                "Mutating request signature was already used within the replay window",
            ));
        }
        if guard.len() >= self.max_entries {
            return Err(HostError::capacity("Request replay cache full"));
        }
        guard.insert(key);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.state
            .lock()
            .expect("replay cache mutex poisoned")
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn signs_and_verifies_known_vector() {
        // Cross-checked against edge/src/cloud/providers/gcp-microvm.test.ts
        let secret = "super-secret-microvm-key";
        let ts = 1_700_000_000_000i64;
        let body = br#"{"machine":"default"}"#;
        let sig = sign_request(secret, ts, "POST", "/v1/sandboxes", body);
        assert_eq!(
            sig,
            "b8d6c200d32c7b5e349b1a15eebb93c80f84dcd37987e797bbf5e986553bf370"
        );

        assert!(
            verify_request(
                secret,
                Some("1700000000000"),
                Some(&sig),
                ts + 5_000,
                "POST",
                "/v1/sandboxes",
                body
            )
            .is_ok()
        );

        // Tampered body fails
        assert!(
            verify_request(
                secret,
                Some("1700000000000"),
                Some(&sig),
                ts + 5_000,
                "POST",
                "/v1/sandboxes",
                br#"{"machine":"xlarge"}"#
            )
            .is_err()
        );

        // Expired timestamp fails
        assert!(
            verify_request(
                secret,
                Some("1700000000000"),
                Some(&sig),
                ts + MAX_CLOCK_SKEW_MS + 1,
                "POST",
                "/v1/sandboxes",
                body
            )
            .is_err()
        );
    }

    #[test]
    fn matches_contracts_crypto_vectors_byte_for_byte() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../contracts/v1/crypto-vectors.json");
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed reading {}: {e}", path.display()));
        let doc: Value = serde_json::from_str(&raw).expect("valid crypto-vectors.json");
        let vectors = doc["microvmHmac"]
            .as_array()
            .expect("microvmHmac array present");
        assert!(!vectors.is_empty());

        for vec in vectors {
            let name = vec["name"].as_str().unwrap();
            let secret = vec["secret"].as_str().unwrap();
            let ts_ms = vec["tsMs"].as_i64().unwrap();
            let method = vec["method"].as_str().unwrap();
            let path_and_query = vec["pathAndQuery"].as_str().unwrap();
            let body = vec["body"].as_str().unwrap().as_bytes();
            let expected_canonical = vec["canonicalMessage"].as_str().unwrap();
            let expected_canonical_hex = vec["canonicalHex"].as_str().unwrap();
            let expected_sig = vec["signatureHex"].as_str().unwrap();

            let canonical = canonical_message(ts_ms, method, path_and_query, body);
            assert_eq!(
                canonical, expected_canonical,
                "canonical mismatch for {name}"
            );
            assert_eq!(
                hex::encode(canonical.as_bytes()),
                expected_canonical_hex,
                "canonicalHex mismatch for {name}"
            );

            let sig = sign_request(secret, ts_ms, method, path_and_query, body);
            assert_eq!(sig, expected_sig, "signature mismatch for {name}");

            verify_request(
                secret,
                Some(&ts_ms.to_string()),
                Some(&sig),
                ts_ms,
                method,
                path_and_query,
                body,
            )
            .unwrap_or_else(|e| panic!("verify_request failed for {name}: {e}"));
        }
    }

    #[test]
    fn header_precheck_rejects_bad_headers_before_body() {
        let now = 1_700_000_000_000i64;
        assert!(verify_auth_headers("secret", None, None, now).is_err());
        assert!(verify_auth_headers("secret", Some("not-a-num"), Some("aa"), now).is_err());
        // Future clock skew outside +120s
        assert!(
            verify_auth_headers(
                "secret",
                Some(&(now + MAX_CLOCK_SKEW_MS + 1).to_string()),
                Some(&"a".repeat(64)),
                now
            )
            .is_err()
        );
        // Non-hex signature
        assert!(verify_auth_headers("secret", Some(&now.to_string()), Some("zzzz"), now).is_err());
        // Wrong length hex signature (16 bytes instead of 32)
        assert!(
            verify_auth_headers(
                "secret",
                Some(&now.to_string()),
                Some(&"ab".repeat(16)),
                now
            )
            .is_err()
        );
        // Syntactically valid headers pass precheck
        assert!(
            verify_auth_headers(
                "secret",
                Some(&now.to_string()),
                Some(&"ab".repeat(32)),
                now
            )
            .is_ok()
        );
    }

    #[test]
    fn replay_cache_rejects_duplicates_evicts_expired_and_stays_bounded() {
        let cache = ReplayCache::with_capacity(3);
        let t0 = 1_700_000_000_000i64;
        let s1 = [1u8; 32];
        let s2 = [2u8; 32];
        let s3 = [3u8; 32];
        let s4 = [4u8; 32];

        assert!(cache.check_and_record(s1, t0, t0).is_ok());
        // Exact replay within window rejected
        let err = cache.check_and_record(s1, t0, t0 + 1_000).unwrap_err();
        assert_eq!(err.body().code, "replayed_auth_signature");

        // Never evict a live signature to make room
        assert!(cache.check_and_record(s2, t0 + 100, t0 + 100).is_ok());
        assert!(cache.check_and_record(s3, t0 + 200, t0 + 200).is_ok());
        assert_eq!(cache.len(), 3);
        assert!(cache.check_and_record(s4, t0 + 300, t0 + 300).is_err());
        assert_eq!(
            cache
                .check_and_record(s1, t0, t0 + MAX_CLOCK_SKEW_MS)
                .unwrap_err()
                .body()
                .code,
            "replayed_auth_signature"
        );
        assert_eq!(cache.len(), 3);

        // After expiry window passes, old signatures are evicted
        let after_window = t0 + 300 + MAX_CLOCK_SKEW_MS + 1;
        assert!(
            cache
                .check_and_record(s2, after_window, after_window)
                .is_ok()
        );
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn rejects_extreme_timestamps_and_expired_streams() {
        for ts in [i64::MIN, i64::MAX] {
            assert!(verify_auth_headers("key", Some(&ts.to_string()), None, 0).is_err());
        }
        let cache = ReplayCache::new();
        assert!(
            cache
                .check_and_record([1; 32], 0, MAX_CLOCK_SKEW_MS + 1)
                .is_err()
        );
        assert!(cache.is_empty());
    }
}
