use std::path::PathBuf;

use cielon_proto::SharedPeerGrant;
use cielon_rpc::device_room::{
    HOST_SUPERSEDED_CLOSE_CODE, NUDGE_KIND, RELAY_KIND, RPC_KIND, relay_error_code,
};
use cielon_rpc::{
    DeviceFrameHeader, caller_proof_message, decode_device_frame, device_room_ws_url,
    device_room_ws_url_for_org, device_room_ws_url_for_org_chat, encode_device_frame,
};
use serde_json::Value;

fn load_contract(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../contracts/v1")
        .join(name);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()))
}

fn decode_hex(s: &str) -> Vec<u8> {
    assert_eq!(s.len() % 2, 0, "odd hex length: {s}");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("valid hex"))
        .collect()
}

fn encode_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[test]
fn device_room_frames_and_close_codes_match_contracts_v1() {
    let fixture = load_contract("device-room-frames.json");

    assert_eq!(fixture["kinds"]["relay"].as_str().unwrap(), RELAY_KIND);
    assert_eq!(fixture["kinds"]["nudge"].as_str().unwrap(), NUDGE_KIND);
    assert_eq!(fixture["kinds"]["rpc"].as_str().unwrap(), RPC_KIND);
    assert_eq!(
        fixture["closeCodes"]["hostSuperseded"]["code"].as_u64().unwrap() as u16,
        HOST_SUPERSEDED_CLOSE_CODE
    );

    let relay_errors: Vec<&str> = fixture["relayErrors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();

    for entry in fixture["frameVectors"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap();
        let header: DeviceFrameHeader = serde_json::from_value(entry["header"].clone())
            .unwrap_or_else(|e| panic!("frameVectors[{name}] header parse failed: {e}"));
        let payload = decode_hex(entry["payloadHex"].as_str().unwrap());
        let expected_wire = decode_hex(entry["wireHex"].as_str().unwrap());

        let encoded = encode_device_frame(&header, &payload).expect("encode_device_frame");
        assert_eq!(
            encode_hex(&encoded),
            encode_hex(&expected_wire),
            "wireHex mismatch on encode for {name}"
        );

        let (decoded_header, decoded_payload) =
            decode_device_frame(&expected_wire).expect("decode_device_frame");
        assert_eq!(decoded_header, header, "header round-trip mismatch for {name}");
        assert_eq!(
            decoded_payload, payload,
            "payload round-trip mismatch for {name}"
        );

        if decoded_header.k == RELAY_KIND {
            let err = relay_error_code(&decoded_payload)
                .unwrap_or_else(|| panic!("relay frame {name} missing error code"));
            assert!(
                relay_errors.contains(&err.as_str()),
                "unexpected relay error code {err} in {name}"
            );
        }
    }

    let grants = &fixture["sharedPeerGrants"];
    let temp: SharedPeerGrant =
        serde_json::from_value(grants["temporaryControlGrantDriver"].clone()).unwrap();
    assert_eq!(temp.control_grant_id.as_deref(), Some("cgrant-42"));
    assert_eq!(temp.expires_at, Some(1_700_000_900_000));
    assert_eq!(temp.host_device_id.as_deref(), Some("cloud-dev-1"));

    let extra: SharedPeerGrant =
        serde_json::from_value(grants["forwardCompatWithUnknownField"].clone()).unwrap();
    assert_eq!(extra, temp);
}

#[test]
fn device_room_ws_url_vectors_match_contracts_v1() {
    let fixture = load_contract("device-room-frames.json");

    for entry in fixture["wsUrlVectors"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap();
        let edge_url = entry["edgeUrl"].as_str().unwrap();
        let device_id = entry["deviceId"].as_str().unwrap();
        let role = entry["role"].as_str().unwrap();
        let conn_id = entry["connId"].as_str();
        let token = entry["token"].as_str().unwrap();
        let org_id = entry["orgId"].as_str();
        let chat_id = entry["chatId"].as_str();
        let expected = entry["expected"].as_str().unwrap();

        let actual = match (org_id, chat_id) {
            (None, None) => device_room_ws_url(edge_url, device_id, role, conn_id, token),
            (Some(_), None) => {
                device_room_ws_url_for_org(edge_url, device_id, role, conn_id, token, org_id)
            }
            _ => device_room_ws_url_for_org_chat(
                edge_url, device_id, role, conn_id, token, org_id, chat_id,
            ),
        };
        assert_eq!(actual, expected, "wsUrlVectors[{name}]");
    }
}

#[test]
fn device_link_caller_proof_matches_contracts_v1() {
    let fixture = load_contract("crypto-vectors.json");
    let proof = &fixture["deviceLinkProof"];
    let msg = caller_proof_message(
        proof["target"].as_str().unwrap(),
        proof["connId"].as_str().unwrap(),
        proof["ts"].as_i64().unwrap(),
    );
    assert_eq!(msg, proof["canonicalMessage"].as_str().unwrap());
    assert_eq!(encode_hex(msg.as_bytes()), proof["canonicalHex"].as_str().unwrap());
}
