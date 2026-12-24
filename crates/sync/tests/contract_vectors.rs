use std::collections::BTreeMap;
use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use cielon_doc::{RegistryRow, RowOp, apply_op, encode_hlc};
use cielon_sync::chat_frames::{
    ErrorCode, ErrorHeader, StateHeader, decode, encode, frame_type, is_relay_frame,
    parse_comment_event, parse_comments_sync, parse_control_grant_event,
    parse_control_grants_sync, parse_driver_cmd, parse_driver_cmd_broadcast, parse_proposal_event,
    parse_proposals_sync, parse_reaction_event, parse_reactions_sync,
};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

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

fn rust_opcode_by_name(name: &str) -> u8 {
    match name {
        "HELLO" => frame_type::HELLO,
        "STATE" => frame_type::STATE,
        "ROWS_REQ" => frame_type::ROWS_REQ,
        "ROW" => frame_type::ROW,
        "ROWS_DONE" => frame_type::ROWS_DONE,
        "PUSH" => frame_type::PUSH,
        "ACK" => frame_type::ACK,
        "PRESENCE" => frame_type::PRESENCE,
        "PROBE" => frame_type::PROBE,
        "PROBE_OK" => frame_type::PROBE_OK,
        "ERROR" => frame_type::ERROR,
        "RELAY" => frame_type::RELAY,
        "ANNOUNCE" => frame_type::ANNOUNCE,
        "SYNC_REQ" => frame_type::SYNC_REQ,
        "SYNC_DATA" => frame_type::SYNC_DATA,
        "ENQUEUE" => frame_type::ENQUEUE,
        "QUEUED" => frame_type::QUEUED,
        "QUEUE_REQ" => frame_type::QUEUE_REQ,
        "QUEUE_DONE" => frame_type::QUEUE_DONE,
        "DELIVERED" => frame_type::DELIVERED,
        "LEGACY_PEER" => frame_type::LEGACY_PEER,
        "COMMENT_POST" => frame_type::COMMENT_POST,
        "COMMENT_EVENT" => frame_type::COMMENT_EVENT,
        "COMMENTS_SYNC" => frame_type::COMMENTS_SYNC,
        "DRIVER_CMD" => frame_type::DRIVER_CMD,
        "DRIVER_CMD_BROADCAST" => frame_type::DRIVER_CMD_BROADCAST,
        "REACTION_EVENT" => frame_type::REACTION_EVENT,
        "REACTIONS_SYNC" => frame_type::REACTIONS_SYNC,
        "PROPOSAL_EVENT" => frame_type::PROPOSAL_EVENT,
        "PROPOSALS_SYNC" => frame_type::PROPOSALS_SYNC,
        "CONTROL_GRANT_EVENT" => frame_type::CONTROL_GRANT_EVENT,
        "CONTROL_GRANTS_SYNC" => frame_type::CONTROL_GRANTS_SYNC,
        other => panic!("unmapped rustConst in chat2-frames.json: {other}"),
    }
}

#[test]
fn chat2_binary_frames_match_contracts_v1_byte_for_byte() {
    let fixture = load_contract("chat2-frames.json");
    let vectors = fixture["frameVectors"].as_array().unwrap();
    assert_eq!(vectors.len(), 32, "must cover all 0x01..=0x20 opcodes");

    let relay_codes: Vec<u8> = fixture["relayFrameTypes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["code"].as_u64().unwrap() as u8)
        .collect();
    assert_eq!(relay_codes.len(), 10);

    for (idx, vec) in vectors.iter().enumerate() {
        let code = vec["code"].as_u64().unwrap() as u8;
        assert_eq!(code, (idx as u8) + 1, "opcodes must cover 0x01..=0x20");
        let rust_const = vec["rustConst"].as_str().unwrap();
        assert_eq!(rust_opcode_by_name(rust_const), code);

        let expected_relay = vec["isRelay"].as_bool().unwrap();
        assert_eq!(
            is_relay_frame(code),
            expected_relay,
            "is_relay_frame mismatch for {rust_const} (0x{code:02x})"
        );
        assert_eq!(relay_codes.contains(&code), expected_relay);

        let header = &vec["header"];
        let payload = decode_hex(vec["payloadHex"].as_str().unwrap());
        let expected_wire = decode_hex(vec["wireHex"].as_str().unwrap());

        let encoded = encode(code, header, &payload);
        assert_eq!(
            encode_hex(&encoded),
            encode_hex(&expected_wire),
            "wireHex mismatch on encode for {rust_const} (0x{code:02x})"
        );

        let decoded = decode(&expected_wire)
            .unwrap_or_else(|| panic!("failed to decode golden wireHex for {rust_const}"));
        assert_eq!(decoded.kind, code);
        assert_eq!(decoded.header, *header);
        assert_eq!(decoded.payload, payload);

        // Exercise typed parsers on golden collaboration frames.
        match code {
            frame_type::COMMENT_EVENT => {
                let ev = parse_comment_event(&decoded).expect("parse_comment_event");
                assert_eq!(ev.op, "add");
                assert_eq!(ev.comment.id, "c-4");
            }
            frame_type::COMMENTS_SYNC => {
                let sync = parse_comments_sync(&decoded).expect("parse_comments_sync");
                assert_eq!(sync.head_seq, 4);
                assert_eq!(sync.comments.len(), 1);
            }
            frame_type::DRIVER_CMD => {
                let cmd = parse_driver_cmd(&decoded).expect("parse_driver_cmd");
                assert_eq!(cmd.command_id, "cmd-1");
            }
            frame_type::DRIVER_CMD_BROADCAST => {
                let author =
                    parse_driver_cmd_broadcast(&decoded).expect("parse_driver_cmd_broadcast");
                assert_eq!(author.command_id, "cmd-1");
                assert_eq!(author.author_user_id, "u-driver");
            }
            frame_type::REACTION_EVENT => {
                let ev = parse_reaction_event(&decoded).expect("parse_reaction_event");
                assert_eq!(ev.reaction.emoji, "👍");
            }
            frame_type::REACTIONS_SYNC => {
                let sync = parse_reactions_sync(&decoded).expect("parse_reactions_sync");
                assert_eq!(sync.head_seq, 5);
                assert_eq!(sync.reactions.len(), 1);
            }
            frame_type::PROPOSAL_EVENT => {
                let ev = parse_proposal_event(&decoded).expect("parse_proposal_event");
                assert_eq!(ev.proposal.id, "prop-1");
                assert_eq!(ev.current_room_head_seq, 14);
            }
            frame_type::PROPOSALS_SYNC => {
                let sync = parse_proposals_sync(&decoded).expect("parse_proposals_sync");
                assert_eq!(sync.head_seq, 4);
                assert_eq!(sync.current_room_head_seq, 15);
                assert_eq!(sync.proposals.len(), 1);
            }
            frame_type::CONTROL_GRANT_EVENT => {
                let grant =
                    parse_control_grant_event(&decoded).expect("parse_control_grant_event");
                assert_eq!(grant.id, "cgrant-1");
            }
            frame_type::CONTROL_GRANTS_SYNC => {
                let sync = parse_control_grants_sync(&decoded).expect("parse_control_grants_sync");
                assert_eq!(sync.head_seq, 4);
                assert_eq!(sync.supports_control_grants, Some(false));
                assert_eq!(
                    sync.owner_driven_reason.as_deref(),
                    Some("antigravity_consumer_oauth")
                );
                assert_eq!(sync.grants.len(), 1);
            }
            _ => {}
        }
    }

    for entry in fixture["malformedFrames"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap();
        let raw = decode_hex(entry["wireHex"].as_str().unwrap());
        assert!(
            decode(&raw).is_none(),
            "malformed frame {name} must fail decode"
        );
    }
}

#[test]
fn chat2_state_control_grants_and_error_codes_match_contracts_v1() {
    let fixture = load_contract("chat2-frames.json");

    for entry in fixture["stateHeaders"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap();
        let parsed: StateHeader = serde_json::from_value(entry["header"].clone())
            .unwrap_or_else(|e| panic!("stateHeaders[{name}] failed: {e}"));
        let exp = &entry["expected"];
        assert_eq!(parsed.head_seq, exp["headSeq"].as_u64().unwrap(), "{name}");
        assert_eq!(parsed.seq_floor, exp["seqFloor"].as_u64().unwrap(), "{name}");
        assert_eq!(
            parsed.checkpoint_seq,
            exp["checkpointSeq"].as_u64().unwrap(),
            "{name}"
        );
        assert_eq!(
            parsed.checkpoint_size,
            exp["checkpointSize"].as_u64().unwrap(),
            "{name}"
        );
        assert_eq!(parsed.row_count, exp["rowCount"].as_u64().unwrap(), "{name}");
        assert_eq!(parsed.row_bytes, exp["rowBytes"].as_u64().unwrap(), "{name}");
        assert_eq!(parsed.role.as_deref(), exp["role"].as_str(), "{name}");
        assert_eq!(parsed.frozen, exp["frozen"].as_bool(), "{name}");
        assert_eq!(parsed.archived, exp["archived"].as_bool(), "{name}");
    }

    for entry in fixture["controlGrantsSync"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap();
        let wire = decode_hex(entry["wireHex"].as_str().unwrap());
        let frame = decode(&wire).unwrap_or_else(|| panic!("decode failed for {name}"));
        assert_eq!(frame.kind, frame_type::CONTROL_GRANTS_SYNC);
        let parsed = parse_control_grants_sync(&frame)
            .unwrap_or_else(|| panic!("parse_control_grants_sync failed for {name}"));
        let exp = &entry["expected"];
        assert_eq!(parsed.head_seq, exp["headSeq"].as_u64().unwrap(), "{name}");
        assert_eq!(
            parsed.supports_control_grants,
            exp["supportsControlGrants"].as_bool(),
            "{name}"
        );
        assert_eq!(
            parsed.owner_driven_reason.as_deref(),
            exp["ownerDrivenReason"].as_str(),
            "{name}"
        );
        assert_eq!(
            parsed.grants.len(),
            exp["grantCount"].as_u64().unwrap() as usize,
            "{name}"
        );
    }

    for entry in fixture["errorCodes"].as_array().unwrap() {
        let code = entry["code"].as_str().unwrap();
        let known = entry["known"].as_bool().unwrap();
        let parsed: ErrorHeader = serde_json::from_value(entry["header"].clone())
            .unwrap_or_else(|e| panic!("errorCodes[{code}] failed: {e}"));
        assert_eq!(parsed.code, code);
        let typed = parsed.parsed_code();
        if known {
            assert_ne!(typed, ErrorCode::Unknown, "expected known code {code}");
            assert_eq!(typed.as_str(), Some(code));
        } else {
            assert_eq!(typed, ErrorCode::Unknown, "expected unknown code {code}");
            assert_eq!(typed.as_str(), None);
        }
    }
}

#[test]
fn registry1_frames_and_ops_match_contracts_v1() {
    let fixture = load_contract("registry1-frames.json");

    for h in fixture["hlcVectors"].as_array().unwrap() {
        let ms = h["ms"].as_i64().unwrap();
        let counter = h["counter"].as_u64().unwrap() as u32;
        let device = h["device"].as_str().unwrap();
        assert_eq!(
            encode_hlc(ms, counter, device),
            h["encoded"].as_str().unwrap()
        );
    }

    let push = &fixture["clientFrames"]["push"];
    assert_eq!(push["t"], "push");
    let ops: Vec<RowOp> = serde_json::from_value(push["ops"].clone()).unwrap();
    assert_eq!(ops.len(), 3);
    let roundtrip_ops = serde_json::to_value(&ops).unwrap();
    assert_eq!(roundtrip_ops, push["ops"]);

    let server = &fixture["serverFrames"];
    assert_eq!(server["state"]["t"], "state");
    let state_rows: Vec<RegistryRow> =
        serde_json::from_value(server["state"]["rows"].clone()).unwrap();
    assert_eq!(state_rows.len(), 2);
    assert!(!state_rows[0].deleted);
    assert!(state_rows[1].deleted);
    assert_eq!(
        state_rows[1].del_hlc.as_deref(),
        Some("1700000000125-000000-dev-mac-1")
    );

    let rows_msg: Vec<RegistryRow> =
        serde_json::from_value(server["rows"]["rows"].clone()).unwrap();
    assert_eq!(rows_msg.len(), 1);
    assert_eq!(rows_msg[0].kind, "chats");

    // Verify ackWithRejected has canonical rejected array and deserializes cleanly.
    assert_eq!(server["ack"]["t"], "ack");
    assert_eq!(server["ackWithRejected"]["t"], "ack");
    assert_eq!(
        server["ackWithRejected"]["rejected"].as_array().unwrap().len(),
        1
    );
    assert_eq!(server["errorPermanent"]["permanent"], true);
    assert_eq!(server["errorPermanent"]["batch"], "batch-bad-1");
    assert_eq!(server["presence"]["t"], "presence");
    assert_eq!(server["probeOk"]["t"], "probe-ok");

    for entry in fixture["applyOpVectors"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap();
        let initial: RegistryRow = serde_json::from_value(entry["initial"].clone()).unwrap();
        let op: RowOp = serde_json::from_value(entry["op"].clone()).unwrap();
        let (after, changed) = apply_op(Some(&initial), &op);
        assert_eq!(changed, entry["expectedChanged"].as_bool().unwrap(), "{name}");
        let after = after.unwrap();
        assert_eq!(
            after.deleted,
            entry["expectedDeleted"].as_bool().unwrap(),
            "{name}"
        );
        let expected_fields: BTreeMap<String, Value> =
            serde_json::from_value(entry["expectedFields"].clone()).unwrap();
        assert_eq!(after.fields, expected_fields, "{name}");
    }
}

fn base32_lower_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::new();
    let mut bits: u32 = 0;
    let mut value: u32 = 0;
    for &byte in bytes {
        value = (value << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((value >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((value << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn derive_native_user_id(root_pub_key: &str) -> String {
    let raw = B64URL.decode(root_pub_key).expect("valid b64url pubkey");
    assert_eq!(raw.len(), 32);
    let mut hasher = Sha256::new();
    hasher.update(b"cielon-id:v1:");
    hasher.update(&raw);
    let digest = hasher.finalize();
    format!("cid_{}", base32_lower_encode(&digest[..16]))
}

fn plugin_key_fingerprint(key_b64url: &str) -> String {
    let raw = B64URL.decode(key_b64url).expect("valid b64url pubkey");
    assert_eq!(raw.len(), 32);
    let digest = Sha256::digest(&raw);
    let hex_str = encode_hex(&digest[..16]);
    hex_str
        .as_bytes()
        .chunks(4)
        .map(|chunk| std::str::from_utf8(chunk).unwrap())
        .collect::<Vec<_>>()
        .join(" ")
}

fn canonical_json(value: &Value) -> String {
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
                out.push('{');
                for (i, key) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&serde_json::to_string(key).unwrap());
                    out.push(':');
                    write(&map[key], out);
                }
                out.push('}');
            }
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            scalar => out.push_str(&serde_json::to_string(scalar).unwrap()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}

/// Standard RFC 2104 HMAC-SHA256 using `sha2::Sha256`.
fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    encode_hex(&outer.finalize())
}

#[test]
fn crypto_canonical_payloads_hashes_and_hmac_match_contracts_v1() {
    let fixture = load_contract("crypto-vectors.json");

    // 1. Native Auth CID derivation & canonical signing messages
    for entry in fixture["nativeAuth"]["deriveUserId"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap();
        let pub_key = entry["rootPubKey"].as_str().unwrap();
        let expected = entry["expectedUserId"].as_str().unwrap();
        assert_eq!(derive_native_user_id(pub_key), expected, "{name}");
    }

    let cert = &fixture["nativeAuth"]["deviceDelegationCert"]["cert"];
    let cert_msg = format!(
        "cielon-device-cert:v1\n{}\n{}\n{}\n{}\n{}\n{}",
        cert["userId"].as_str().unwrap(),
        cert["rootPubKey"].as_str().unwrap(),
        cert["deviceId"].as_str().unwrap(),
        cert["devicePubKey"].as_str().unwrap(),
        cert["issuedAt"].as_i64().unwrap(),
        cert["tier"].as_str().unwrap(),
    );
    assert_eq!(
        cert_msg,
        fixture["nativeAuth"]["deviceDelegationCert"]["canonicalMessage"]
            .as_str()
            .unwrap()
    );
    assert_eq!(
        encode_hex(cert_msg.as_bytes()),
        fixture["nativeAuth"]["deviceDelegationCert"]["canonicalHex"]
            .as_str()
            .unwrap()
    );

    let tok = &fixture["nativeAuth"]["tokenProof"];
    let tok_msg = format!(
        "cielon-auth-token:v1\n{}\n{}\n{}\n{}",
        tok["userId"].as_str().unwrap(),
        tok["deviceId"].as_str().unwrap(),
        tok["orgId"].as_str().unwrap(),
        tok["nonce"].as_str().unwrap(),
    );
    assert_eq!(tok_msg, tok["canonicalMessage"].as_str().unwrap());
    assert_eq!(encode_hex(tok_msg.as_bytes()), tok["canonicalHex"].as_str().unwrap());

    let step = &fixture["nativeAuth"]["stepUpProof"];
    let step_msg = format!(
        "cielon-step-up:v1\n{}\n{}\n{}",
        step["userId"].as_str().unwrap(),
        step["deviceId"].as_str().unwrap(),
        step["nonce"].as_str().unwrap(),
    );
    assert_eq!(step_msg, step["canonicalMessage"].as_str().unwrap());
    assert_eq!(encode_hex(step_msg.as_bytes()), step["canonicalHex"].as_str().unwrap());

    let rev = &fixture["nativeAuth"]["deviceRevokeProof"];
    let rev_msg = format!(
        "cielon-device-revoke:v1\n{}\n{}\n{}",
        rev["userId"].as_str().unwrap(),
        rev["targetDeviceId"].as_str().unwrap(),
        rev["nonce"].as_str().unwrap(),
    );
    assert_eq!(rev_msg, rev["canonicalMessage"].as_str().unwrap());
    assert_eq!(encode_hex(rev_msg.as_bytes()), rev["canonicalHex"].as_str().unwrap());

    // 2. Vault Grant canonical payload messages
    for grant in fixture["vaultGrants"].as_array().unwrap() {
        let name = grant["name"].as_str().unwrap();
        let msg = format!(
            "zeron-vault-grant\n{}\n{}\n{}\n{}",
            grant["userId"].as_str().unwrap(),
            grant["deviceId"].as_str().unwrap(),
            grant["subject"].as_str().unwrap(),
            grant["ts"].as_i64().unwrap(),
        );
        assert_eq!(msg, grant["canonicalMessage"].as_str().unwrap(), "{name}");
        assert_eq!(
            encode_hex(msg.as_bytes()),
            grant["canonicalHex"].as_str().unwrap(),
            "{name}"
        );
        assert_eq!(
            B64URL.decode(grant["signature"].as_str().unwrap()).unwrap().len(),
            64,
            "{name}"
        );
    }

    // 3. Runner Token canonical payload
    let runner = &fixture["runnerTokenProof"];
    let runner_msg = format!(
        "zeron-runner-token\n{}\n{}\n{}\n{}",
        runner["orgId"].as_str().unwrap(),
        runner["userId"].as_str().unwrap(),
        runner["deviceId"].as_str().unwrap(),
        runner["ts"].as_i64().unwrap(),
    );
    assert_eq!(runner_msg, runner["canonicalMessage"].as_str().unwrap());
    assert_eq!(
        encode_hex(runner_msg.as_bytes()),
        runner["canonicalHex"].as_str().unwrap()
    );

    // 4. Org Catalog canonical JSON, key fingerprint, key proofs, and package payload
    let catalog = &fixture["orgCatalog"];
    for cv in catalog["canonicalJsonVectors"].as_array().unwrap() {
        assert_eq!(canonical_json(&cv["input"]), cv["expected"].as_str().unwrap());
    }
    assert_eq!(
        plugin_key_fingerprint(catalog["keyFingerprint"]["publicKey"].as_str().unwrap()),
        catalog["keyFingerprint"]["expectedFingerprint"].as_str().unwrap()
    );
    let org_proof = &catalog["orgKeyProof"];
    let org_proof_msg = format!(
        "zeron-org-key:v1:{}:{}",
        org_proof["orgId"].as_str().unwrap(),
        org_proof["publicKey"].as_str().unwrap(),
    );
    assert_eq!(org_proof_msg, org_proof["canonicalMessage"].as_str().unwrap());
    assert_eq!(
        encode_hex(org_proof_msg.as_bytes()),
        org_proof["canonicalHex"].as_str().unwrap()
    );

    let pkg = &catalog["signedPluginPackage"];
    let pkg_bytes = pkg["packageJson"].as_str().unwrap().as_bytes();
    assert_eq!(
        encode_hex(&Sha256::digest(pkg_bytes)),
        pkg["expectedSha256"].as_str().unwrap()
    );
    let parsed_pkg: Value = serde_json::from_slice(pkg_bytes).unwrap();
    let mut manifest = parsed_pkg["manifest"].clone();
    let files = manifest["signature"]["files"].clone();
    let key = manifest["signature"]["key"].as_str().unwrap().to_string();
    manifest
        .as_object_mut()
        .unwrap()
        .insert("signature".into(), serde_json::json!({ "key": key, "files": files }));
    let rebuilt_payload = format!(
        "{}{}",
        pkg["payloadPrefix"].as_str().unwrap(),
        canonical_json(&manifest)
    );
    assert_eq!(rebuilt_payload, pkg["canonicalPayload"].as_str().unwrap());
    assert_eq!(
        encode_hex(rebuilt_payload.as_bytes()),
        pkg["canonicalPayloadHex"].as_str().unwrap()
    );

    // 5. MicroVM Host HMAC-SHA256 vectors
    for vec in fixture["microvmHmac"].as_array().unwrap() {
        let name = vec["name"].as_str().unwrap();
        let secret = vec["secret"].as_str().unwrap();
        let ts = vec["tsMs"].as_i64().unwrap();
        let method = vec["method"].as_str().unwrap();
        let path_and_query = vec["pathAndQuery"].as_str().unwrap();
        let body = vec["body"].as_str().unwrap();

        let body_hash = encode_hex(&Sha256::digest(body.as_bytes()));
        assert_eq!(body_hash, vec["bodySha256Hex"].as_str().unwrap(), "{name}");

        let canonical = format!(
            "{ts}\n{}\n{path_and_query}\n{body_hash}",
            method.to_ascii_uppercase()
        );
        assert_eq!(canonical, vec["canonicalMessage"].as_str().unwrap(), "{name}");
        assert_eq!(
            encode_hex(canonical.as_bytes()),
            vec["canonicalHex"].as_str().unwrap(),
            "{name}"
        );

        let sig = hmac_sha256_hex(secret.trim().as_bytes(), canonical.as_bytes());
        assert_eq!(sig, vec["signatureHex"].as_str().unwrap(), "{name}");
    }
}
