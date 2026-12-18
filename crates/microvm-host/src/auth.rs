use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::error::{HostError, HostResult};

pub const TS_HEADER: &str = "x-cielon-ts";
pub const SIG_HEADER: &str = "x-cielon-sig";
pub const MAX_CLOCK_SKEW_MS: i64 = 120_000;

type HmacSha256 = Hmac<Sha256>;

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

pub fn verify_request(
    secret: &str,
    ts_header: Option<&str>,
    sig_header: Option<&str>,
    now_ms: i64,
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
    let raw_ts = ts_header.map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| {
        HostError::unauthorized("missing_auth_timestamp", "Missing x-cielon-ts header")
    })?;
    let ts_ms: i64 = raw_ts.parse().map_err(|_| {
        HostError::unauthorized("bad_auth_timestamp", "Invalid x-cielon-ts header")
    })?;
    if (now_ms - ts_ms).abs() > MAX_CLOCK_SKEW_MS {
        return Err(HostError::unauthorized(
            "stale_auth_timestamp",
            "Request timestamp outside allowed clock skew window",
        ));
    }
    let raw_sig = sig_header.map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| {
        HostError::unauthorized("missing_auth_signature", "Missing x-cielon-sig header")
    })?;
    let provided = hex::decode(raw_sig).map_err(|_| {
        HostError::unauthorized("bad_auth_signature", "Signature must be hex encoded")
    })?;
    let expected_hex = sign_request(trimmed_secret, ts_ms, method, path_and_query, body);
    let expected = hex::decode(expected_hex).expect("valid hex");

    let valid = provided.len() == expected.len() && bool::from(provided.ct_eq(&expected));
    if !valid {
        return Err(HostError::unauthorized(
            "invalid_auth_signature",
            "Invalid request HMAC signature",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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

        assert!(verify_request(
            secret,
            Some("1700000000000"),
            Some(&sig),
            ts + 5_000,
            "POST",
            "/v1/sandboxes",
            body
        )
        .is_ok());

        // Tampered body fails
        assert!(verify_request(
            secret,
            Some("1700000000000"),
            Some(&sig),
            ts + 5_000,
            "POST",
            "/v1/sandboxes",
            br#"{"machine":"xlarge"}"#
        )
        .is_err());

        // Expired timestamp fails
        assert!(verify_request(
            secret,
            Some("1700000000000"),
            Some(&sig),
            ts + MAX_CLOCK_SKEW_MS + 1,
            "POST",
            "/v1/sandboxes",
            body
        )
        .is_err());
    }
}
