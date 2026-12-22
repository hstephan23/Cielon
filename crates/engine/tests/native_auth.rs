use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use ring::signature::{ED25519, UnparsedPublicKey};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use cielon_engine::identity::{
    ActiveWorkspace, DeviceDelegationCert, NativeDeviceTier, NativeIdentity,
    derive_native_user_id, device_cert_message, load_team_registry,
    native_device_revoke_message, native_step_up_message, native_token_message,
};
use cielon_engine::{AuthMode, Engine, EngineConfig, HarnessId, WorkspaceScope};
use cielon_rpc::{memory_client, methods};

fn native_config(data_dir: &std::path::Path, edge_url: String, org_id: Option<&str>) -> EngineConfig {
    EngineConfig {
        data_dir: data_dir.to_path_buf(),
        edge_url,
        edge_token: None,
        ipc_port: 0,
        default_harness: HarnessId::Mock,
        org_id: org_id.map(str::to_string),
        workos_client_id: None,
        auth_mode: Some(AuthMode::Native),
        idle_exit_secs: None,
    }
}

fn verify_ed25519_b64(pub_b64: &str, msg: &str, sig_b64: &str) -> bool {
    let Ok(pub_raw) = B64URL.decode(pub_b64) else {
        return false;
    };
    let Ok(sig_raw) = B64URL.decode(sig_b64) else {
        return false;
    };
    if pub_raw.len() != 32 || sig_raw.len() != 64 {
        return false;
    }
    UnparsedPublicKey::new(&ED25519, &pub_raw)
        .verify(msg.as_bytes(), &sig_raw)
        .is_ok()
}

fn fake_jwt(user_id: &str, device_id: &str, org_id: Option<&str>) -> String {
    let now = chrono::Utc::now().timestamp();
    let header = B64URL.encode(r#"{"alg":"ES256","typ":"JWT"}"#);
    let payload = B64URL.encode(
        serde_json::json!({
            "sub": user_id,
            "native_device_id": device_id,
            "org_id": org_id,
            "iat": now,
            "exp": now + 900,
        })
        .to_string(),
    );
    let sig = B64URL.encode(b"mock-sig");
    format!("{header}.{payload}.{sig}")
}

#[derive(Clone)]
struct MockPairingSession {
    session_id: String,
    short_code: String,
    user_id: String,
    initiator_ephemeral_pub: String,
    status: String,
    requester_device_id: Option<String>,
    requester_pub_key: Option<String>,
    requester_ephemeral_pub: Option<String>,
    requester_name: Option<String>,
    requester_platform: Option<String>,
    encrypted_payload: Option<String>,
    expires_at: i64,
}

#[derive(Clone)]
struct MockBookmarkRecord {
    ciphertext: String,
    nonce: String,
    version: u64,
}

#[derive(Default)]
struct MockEdgeState {
    nonces: HashMap<String, String>,
    users: HashMap<String, String>, // userId -> rootPubKey
    devices: HashMap<(String, String), (String, String, Option<i64>)>, // (user, dev) -> (pub, tier, revoked_at)
    tokens: HashMap<String, (String, String, Option<String>)>, // bearer -> (user, dev, org)
    step_ups: HashMap<String, String>, // step_up_token -> user
    orgs: HashMap<String, (String, HashMap<String, String>)>, // orgId -> (name, userId -> role)
    invites: HashMap<String, (String, String, String, bool)>, // code -> (inviteId, orgId, role, requireApproval)
    pairings: HashMap<String, MockPairingSession>,
    bookmarks: HashMap<String, MockBookmarkRecord>,
    org_seq: u64,
    invite_seq: u64,
    pair_seq: u64,
    revoked_devices: HashSet<(String, String)>,
}

struct MockNativeEdge {
    url: String,
    state: Arc<Mutex<MockEdgeState>>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for MockNativeEdge {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl MockNativeEdge {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}");
        let state = Arc::new(Mutex::new(MockEdgeState::default()));
        let state_bg = state.clone();
        let url_bg = url.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let state = state_bg.clone();
                let base_url = url_bg.clone();
                tokio::spawn(async move {
                    let Some((method, path, headers, body)) = read_http_request(&mut stream).await else {
                        return;
                    };
                    let (status, resp_json) =
                        handle_mock_edge(&state, &base_url, &method, &path, &headers, &body);
                    let payload = serde_json::to_vec(&resp_json).unwrap();
                    let status_text = match status {
                        200 => "OK",
                        201 => "Created",
                        400 => "Bad Request",
                        401 => "Unauthorized",
                        403 => "Forbidden",
                        404 => "Not Found",
                        _ => "Error",
                    };
                    let head = format!(
                        "HTTP/1.1 {status} {status_text}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&payload).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Self { url, state, handle }
    }
}

async fn read_http_request(
    stream: &mut tokio::net::TcpStream,
) -> Option<(String, String, HashMap<String, String>, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let head_str = std::str::from_utf8(&buf[..header_end]).ok()?;
    let mut lines = head_str.lines();
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = buf[header_end..(header_end + content_len).min(buf.len())].to_vec();
    Some((method, path, headers, body))
}

fn handle_mock_edge(
    state: &Arc<Mutex<MockEdgeState>>,
    base_url: &str,
    method: &str,
    path: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
) -> (u16, serde_json::Value) {
    let mut st = state.lock().unwrap();
    let json_body: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_string);

    if method == "POST" && path == "/auth/native/challenge" {
        let purpose = json_body["purpose"].as_str().unwrap_or("token").to_string();
        let nonce = format!("nonce_{}", uuid::Uuid::new_v4());
        st.nonces.insert(nonce.clone(), purpose);
        return (
            200,
            serde_json::json!({ "nonce": nonce, "expiresAt": chrono::Utc::now().timestamp_millis() + 120_000 }),
        );
    }

    if method == "POST" && path == "/auth/native/token" {
        let cert: DeviceDelegationCert = match serde_json::from_value(json_body["cert"].clone()) {
            Ok(c) => c,
            Err(_) => return (400, serde_json::json!({ "error": "invalid_cert" })),
        };
        let cert_sig = json_body["certSig"].as_str().unwrap_or("");
        let nonce = json_body["nonce"].as_str().unwrap_or("");
        let proof = json_body["proof"].as_str().unwrap_or("");
        let org_id = json_body["orgId"].as_str().map(str::to_string);
        if st.nonces.remove(nonce).as_deref() != Some("token") {
            return (401, serde_json::json!({ "error": "invalid_nonce" }));
        }
        if derive_native_user_id(&cert.root_pub_key).as_deref() != Some(cert.user_id.as_str()) {
            return (400, serde_json::json!({ "error": "user_id_mismatch" }));
        }
        if !verify_ed25519_b64(&cert.root_pub_key, &device_cert_message(&cert), cert_sig) {
            return (401, serde_json::json!({ "error": "invalid_cert_sig" }));
        }
        let token_msg = native_token_message(
            &cert.user_id,
            &cert.device_id,
            org_id.as_deref().unwrap_or(""),
            nonce,
        );
        if !verify_ed25519_b64(&cert.device_pub_key, &token_msg, proof) {
            return (401, serde_json::json!({ "error": "invalid_proof" }));
        }
        if st.revoked_devices.contains(&(cert.user_id.clone(), cert.device_id.clone())) {
            return (401, serde_json::json!({ "error": "device_revoked" }));
        }
        st.users.insert(cert.user_id.clone(), cert.root_pub_key.clone());
        st.devices.insert(
            (cert.user_id.clone(), cert.device_id.clone()),
            (cert.device_pub_key.clone(), cert.tier.as_str().to_string(), None),
        );
        let token = fake_jwt(&cert.user_id, &cert.device_id, org_id.as_deref());
        st.tokens
            .insert(token.clone(), (cert.user_id.clone(), cert.device_id.clone(), org_id.clone()));
        return (
            200,
            serde_json::json!({
                "accessToken": token,
                "expiresAt": chrono::Utc::now().timestamp_millis() + 900_000,
                "orgId": org_id,
            }),
        );
    }

    // Unauthenticated pairing endpoints for the joining device
    if method == "POST" && path == "/auth/native/pair/lookup" {
        let sid = json_body["sessionId"].as_str();
        let code = json_body["shortCode"].as_str();
        let found = st.pairings.values().find(|s| {
            sid.is_some_and(|id| s.session_id == id) || code.is_some_and(|c| s.short_code == c)
        });
        let Some(sess) = found else {
            return (404, serde_json::json!({ "error": "pairing_not_found" }));
        };
        return (
            200,
            serde_json::json!({
                "sessionId": sess.session_id,
                "initiatorEphemeralPub": sess.initiator_ephemeral_pub,
                "expiresAt": sess.expires_at,
            }),
        );
    }

    if method == "POST" && path.starts_with("/auth/native/pair/") && path.ends_with("/request") {
        let sid = path
            .trim_start_matches("/auth/native/pair/")
            .trim_end_matches("/request");
        let Some(sess) = st.pairings.get_mut(sid) else {
            return (404, serde_json::json!({ "error": "pairing_not_found" }));
        };
        sess.requester_device_id = json_body["requesterDeviceId"].as_str().map(str::to_string);
        sess.requester_pub_key = json_body["requesterPubKey"].as_str().map(str::to_string);
        sess.requester_ephemeral_pub = json_body["requesterEphemeralPub"].as_str().map(str::to_string);
        sess.requester_name = json_body["requesterName"].as_str().map(str::to_string);
        sess.requester_platform = json_body["requesterPlatform"].as_str().map(str::to_string);
        sess.status = "requested".to_string();
        return (200, serde_json::json!({ "ok": true }));
    }

    if method == "GET" && path.starts_with("/auth/native/pair/") && path.contains("/result") {
        let (path_only, query) = path.split_once('?').unwrap_or((path, ""));
        let sid = path_only
            .trim_start_matches("/auth/native/pair/")
            .trim_end_matches("/result");
        let req_pub = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("requesterPubKey="))
            .unwrap_or("");
        let Some(sess) = st.pairings.get_mut(sid) else {
            return (404, serde_json::json!({ "error": "pairing_not_found" }));
        };
        if sess.requester_pub_key.as_deref() != Some(req_pub) {
            return (403, serde_json::json!({ "error": "forbidden" }));
        }
        if sess.status == "approved" {
            let payload = sess.encrypted_payload.take();
            sess.status = "consumed".to_string();
            return (
                200,
                serde_json::json!({ "status": "approved", "encryptedPayload": payload }),
            );
        }
        let wire_status = if sess.status == "denied" { "denied" } else { "pending" };
        return (200, serde_json::json!({ "status": wire_status }));
    }

    let Some((caller_user, caller_device, _caller_org)) = bearer
        .as_deref()
        .and_then(|t| st.tokens.get(t).cloned())
    else {
        return (401, serde_json::json!({ "error": "unauthorized" }));
    };

    if method == "POST" && path == "/auth/native/step-up" {
        let nonce = json_body["nonce"].as_str().unwrap_or("");
        let root_proof = json_body["proof"].as_str().unwrap_or("");
        if st.nonces.remove(nonce).as_deref() != Some("step_up") {
            return (401, serde_json::json!({ "error": "invalid_nonce" }));
        }
        let Some(root_pub) = st.users.get(&caller_user).cloned() else {
            return (401, serde_json::json!({ "error": "unknown_user" }));
        };
        let msg = native_step_up_message(&caller_user, &caller_device, nonce);
        if !verify_ed25519_b64(&root_pub, &msg, root_proof) {
            return (403, serde_json::json!({ "error": "invalid_root_proof" }));
        }
        let ticket = format!("stepup_{}", uuid::Uuid::new_v4());
        st.step_ups.insert(ticket.clone(), caller_user);
        return (
            200,
            serde_json::json!({ "stepUp": { "token": ticket, "expiresAt": chrono::Utc::now().timestamp_millis() + 600_000 } }),
        );
    }

    if method == "GET" && path == "/auth/native/devices" {
        let devices: Vec<serde_json::Value> = st
            .devices
            .iter()
            .filter(|((u, _), _)| u == &caller_user)
            .map(|((_, d), (pub_key, tier, revoked_at))| {
                serde_json::json!({
                    "deviceId": d,
                    "devicePubKey": pub_key,
                    "deviceName": "Test Device",
                    "platform": "macos",
                    "tier": tier,
                    "issuedAt": 1700000000000i64,
                    "firstSeenAt": 1700000000000i64,
                    "lastSeenAt": 1700000000000i64,
                    "revokedAt": revoked_at,
                })
            })
            .collect();
        return (
            200,
            serde_json::json!({ "currentDeviceId": caller_device, "devices": devices }),
        );
    }

    if method == "POST"
        && path.starts_with("/auth/native/devices/")
        && path.ends_with("/revoke")
    {
        let target = path
            .trim_start_matches("/auth/native/devices/")
            .trim_end_matches("/revoke");
        let nonce = json_body["nonce"].as_str().unwrap_or("");
        let root_proof = json_body["proof"].as_str().unwrap_or("");
        if st.nonces.remove(nonce).as_deref() != Some("revoke_device") {
            return (401, serde_json::json!({ "error": "invalid_nonce" }));
        }
        let Some(root_pub) = st.users.get(&caller_user).cloned() else {
            return (401, serde_json::json!({ "error": "unknown_user" }));
        };
        let msg = native_device_revoke_message(&caller_user, target, nonce);
        if !verify_ed25519_b64(&root_pub, &msg, root_proof) {
            return (403, serde_json::json!({ "error": "invalid_root_proof" }));
        }
        st.revoked_devices.insert((caller_user.clone(), target.to_string()));
        if let Some(entry) = st.devices.get_mut(&(caller_user, target.to_string())) {
            entry.2 = Some(chrono::Utc::now().timestamp_millis());
        }
        return (200, serde_json::json!({ "ok": true, "status": "revoked" }));
    }

    if method == "POST" && path == "/auth/orgs" {
        let name = json_body["name"].as_str().unwrap_or("").trim().to_string();
        if name.is_empty() {
            return (400, serde_json::json!({ "error": "invalid_name" }));
        }
        st.org_seq += 1;
        let org_id = format!("org_mock_{}_{}", st.org_seq, &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let mut members = HashMap::new();
        members.insert(caller_user.clone(), "admin".to_string());
        st.orgs.insert(org_id.clone(), (name.clone(), members));
        return (
            201,
            serde_json::json!({ "organizationId": org_id, "name": name }),
        );
    }

    if method == "DELETE" && path.starts_with("/auth/orgs/") {
        let org_id = path.trim_start_matches("/auth/orgs/");
        let Some(step_up_tok) = json_body["stepUp"].as_str() else {
            return (403, serde_json::json!({ "error": "step_up_required" }));
        };
        if st.step_ups.get(step_up_tok) != Some(&caller_user) {
            return (403, serde_json::json!({ "error": "step_up_required" }));
        }
        let confirm = json_body["confirm"].as_str().unwrap_or("");
        let Some((name, members)) = st.orgs.get(org_id) else {
            return (404, serde_json::json!({ "error": "not_found" }));
        };
        if members.get(&caller_user).map(String::as_str) != Some("admin") {
            return (403, serde_json::json!({ "error": "forbidden" }));
        }
        if name != confirm {
            return (400, serde_json::json!({ "error": "invalid" }));
        }
        st.orgs.remove(org_id);
        return (200, serde_json::json!({ "ok": true }));
    }

    if method == "POST" && path.starts_with("/auth/orgs/") && path.ends_with("/invite-links") {
        let org_id = path
            .trim_start_matches("/auth/orgs/")
            .trim_end_matches("/invite-links")
            .to_string();
        let role = json_body["role"].as_str().unwrap_or("member").to_string();
        let require_approval = json_body["requireApproval"].as_bool().unwrap_or(false);
        st.invite_seq += 1;
        let invite_id = format!("inv_{}", st.invite_seq);
        let code = format!(
            "CLN-TEST-2345-ABCD-EFGH-JKLM-NPQ{}",
            (b'R' + (st.invite_seq as u8 % 8)) as char
        );
        st.invites
            .insert(code.clone(), (invite_id.clone(), org_id.clone(), role.clone(), require_approval));
        let invite_url = format!("cielon://join?edge={}&code={code}", urlencoding_simple(base_url));
        return (
            201,
            serde_json::json!({
                "invite": {
                    "id": invite_id,
                    "orgId": org_id,
                    "codeHint": "CLN-TEST-****",
                    "role": role,
                    "createdBy": caller_user,
                    "createdAt": chrono::Utc::now().timestamp_millis(),
                    "expiresAt": null,
                    "maxUses": null,
                    "useCount": 0,
                    "requireApproval": require_approval,
                    "revokedAt": null,
                    "state": "active",
                },
                "code": code,
                "inviteUrl": invite_url,
            }),
        );
    }

    if method == "GET" && path.starts_with("/auth/orgs/") && path.ends_with("/invite-links") {
        let org_id = path
            .trim_start_matches("/auth/orgs/")
            .trim_end_matches("/invite-links");
        let invites: Vec<serde_json::Value> = st
            .invites
            .values()
            .filter(|(_, o, _, _)| o == org_id)
            .map(|(id, o, role, req_app)| {
                serde_json::json!({
                    "id": id,
                    "orgId": o,
                    "codeHint": "CLN-TEST-****",
                    "role": role,
                    "createdBy": caller_user,
                    "createdAt": 1700000000000i64,
                    "expiresAt": null,
                    "maxUses": null,
                    "useCount": 0,
                    "requireApproval": req_app,
                    "revokedAt": null,
                    "state": "active",
                })
            })
            .collect();
        return (200, serde_json::json!({ "invites": invites }));
    }

    if method == "POST" && path == "/auth/invites/preview" {
        let code = json_body["code"].as_str().unwrap_or("");
        let Some((_, org_id, role, req_app)) = st.invites.get(code).cloned() else {
            return (404, serde_json::json!({ "error": "invite_not_found" }));
        };
        let Some((org_name, members)) = st.orgs.get(&org_id) else {
            return (404, serde_json::json!({ "error": "org_not_found" }));
        };
        return (
            200,
            serde_json::json!({
                "orgId": org_id,
                "orgName": org_name,
                "memberCount": members.len(),
                "role": role,
                "requireApproval": req_app,
                "expiresAt": null,
            }),
        );
    }

    if method == "POST" && path == "/auth/invites/redeem" {
        let code = json_body["code"].as_str().unwrap_or("");
        let Some((_, org_id, role, _)) = st.invites.get(code).cloned() else {
            return (404, serde_json::json!({ "error": "invite_not_found" }));
        };
        let Some((org_name, members)) = st.orgs.get_mut(&org_id) else {
            return (404, serde_json::json!({ "error": "org_not_found" }));
        };
        members.insert(caller_user, role.clone());
        return (
            200,
            serde_json::json!({
                "status": "joined",
                "organizationId": org_id,
                "name": org_name.clone(),
                "role": role,
            }),
        );
    }

    if method == "POST" && path == "/auth/native/pair/start" {
        let init_eph = json_body["initiatorEphemeralPub"].as_str().unwrap_or("").to_string();
        st.pair_seq += 1;
        let sid = format!("pair_mock_{}", st.pair_seq);
        let short_code = format!("PAIR-234{}", (b'5' + (st.pair_seq as u8 % 5)) as char);
        let expires_at = chrono::Utc::now().timestamp_millis() + 300_000;
        let pair_url = format!(
            "cielon://pair?edge={}&session={sid}&code={short_code}&pub={init_eph}",
            urlencoding_simple(base_url)
        );
        st.pairings.insert(
            sid.clone(),
            MockPairingSession {
                session_id: sid.clone(),
                short_code: short_code.clone(),
                user_id: caller_user,
                initiator_ephemeral_pub: init_eph,
                status: "waiting".to_string(),
                requester_device_id: None,
                requester_pub_key: None,
                requester_ephemeral_pub: None,
                requester_name: None,
                requester_platform: None,
                encrypted_payload: None,
                expires_at,
            },
        );
        return (
            201,
            serde_json::json!({
                "sessionId": sid,
                "shortCode": short_code,
                "expiresAt": expires_at,
                "pairUrl": pair_url,
            }),
        );
    }

    if method == "GET" && path.starts_with("/auth/native/pair/") && path.ends_with("/status") {
        let sid = path
            .trim_start_matches("/auth/native/pair/")
            .trim_end_matches("/status");
        let Some(sess) = st.pairings.get(sid) else {
            return (404, serde_json::json!({ "error": "pairing_not_found" }));
        };
        if sess.user_id != caller_user {
            return (403, serde_json::json!({ "error": "forbidden" }));
        }
        return (
            200,
            serde_json::json!({
                "sessionId": sess.session_id,
                "shortCode": sess.short_code,
                "status": sess.status,
                "requesterDeviceId": sess.requester_device_id,
                "requesterPubKey": sess.requester_pub_key,
                "requesterEphemeralPub": sess.requester_ephemeral_pub,
                "requesterName": sess.requester_name,
                "requesterPlatform": sess.requester_platform,
                "expiresAt": sess.expires_at,
            }),
        );
    }

    if method == "POST" && path.starts_with("/auth/native/pair/") && path.ends_with("/approve") {
        let sid = path
            .trim_start_matches("/auth/native/pair/")
            .trim_end_matches("/approve");
        let Some(sess) = st.pairings.get_mut(sid) else {
            return (404, serde_json::json!({ "error": "pairing_not_found" }));
        };
        if sess.user_id != caller_user {
            return (403, serde_json::json!({ "error": "forbidden" }));
        }
        sess.encrypted_payload = json_body["encryptedPayload"].as_str().map(str::to_string);
        sess.status = "approved".to_string();
        return (200, serde_json::json!({ "ok": true }));
    }

    if method == "POST" && path.starts_with("/auth/native/pair/") && path.ends_with("/deny") {
        let sid = path
            .trim_start_matches("/auth/native/pair/")
            .trim_end_matches("/deny");
        let Some(sess) = st.pairings.get_mut(sid) else {
            return (404, serde_json::json!({ "error": "pairing_not_found" }));
        };
        if sess.user_id != caller_user {
            return (403, serde_json::json!({ "error": "forbidden" }));
        }
        sess.status = "denied".to_string();
        return (200, serde_json::json!({ "ok": true }));
    }

    if method == "GET" && path == "/auth/native/bookmarks" {
        let rec = st.bookmarks.get(&caller_user).map(|b| {
            serde_json::json!({
                "ciphertext": b.ciphertext,
                "nonce": b.nonce,
                "version": b.version,
            })
        });
        return (200, serde_json::json!({ "bookmarks": rec }));
    }

    if method == "PUT" && path == "/auth/native/bookmarks" {
        let expected = json_body["expectedVersion"].as_u64().unwrap_or(0);
        let cur = st.bookmarks.get(&caller_user).map(|b| b.version).unwrap_or(0);
        if cur != expected {
            return (409, serde_json::json!({ "error": "version_conflict", "version": cur }));
        }
        let rec = MockBookmarkRecord {
            ciphertext: json_body["ciphertext"].as_str().unwrap_or("").to_string(),
            nonce: json_body["nonce"].as_str().unwrap_or("").to_string(),
            version: cur + 1,
        };
        st.bookmarks.insert(caller_user, rec.clone());
        return (
            200,
            serde_json::json!({
                "bookmarks": {
                    "ciphertext": rec.ciphertext,
                    "nonce": rec.nonce,
                    "version": rec.version,
                }
            }),
        );
    }

    (404, serde_json::json!({ "error": "not_found", "path": path }))
}

fn urlencoding_simple(raw: &str) -> String {
    raw.replace(':', "%3A").replace('/', "%2F")
}

#[test]
fn cross_language_cid_and_canonical_messages_match_typescript_edge() {
    let zeros = B64URL.encode([0u8; 32]);
    assert_eq!(
        derive_native_user_id(&zeros).as_deref(),
        Some("cid_32dvoh23rilst7nprzxy47rxiy")
    );
    let seq_bytes: Vec<u8> = (0u8..32).collect();
    let seq = B64URL.encode(seq_bytes);
    assert_eq!(
        derive_native_user_id(&seq).as_deref(),
        Some("cid_emqecnouceu3lnxvolikkmvf2e")
    );

    let cert = DeviceDelegationCert {
        v: 1,
        user_id: "cid_32dvoh23rilst7nprzxy47rxiy".into(),
        root_pub_key: zeros.clone(),
        device_id: "dev_1".into(),
        device_pub_key: seq.clone(),
        issued_at: 1_800_000_000_000,
        tier: NativeDeviceTier::Full,
        device_name: Some("Alice Mac".into()),
        platform: Some("macos".into()),
    };
    assert_eq!(
        device_cert_message(&cert),
        format!(
            "cielon-device-cert:v1\ncid_32dvoh23rilst7nprzxy47rxiy\n{zeros}\ndev_1\n{seq}\n1800000000000\nfull"
        )
    );
    assert_eq!(
        native_token_message("cid_abc", "dev_1", "org_1", "n_1"),
        "cielon-auth-token:v1\ncid_abc\ndev_1\norg_1\nn_1"
    );
    assert_eq!(
        native_step_up_message("cid_abc", "dev_1", "n_2"),
        "cielon-step-up:v1\ncid_abc\ndev_1\nn_2"
    );
    assert_eq!(
        native_device_revoke_message("cid_abc", "dev_old", "n_3"),
        "cielon-device-revoke:v1\ncid_abc\ndev_old\nn_3"
    );
}

#[tokio::test]
async fn native_local_mode_stays_strictly_offline_and_exposes_identity_rpcs() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = hits.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let _ = s.shutdown().await;
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let cfg = native_config(dir.path(), format!("http://127.0.0.1:{port}"), None);
    let auth = Engine::build_auth(&cfg).await;
    assert!(auth.is_native());
    assert_eq!(Engine::initial_workspace_scope(&auth), WorkspaceScope::Local);

    let profile = Engine::resolve_profile(&cfg, &auth, WorkspaceScope::Local)
        .unwrap()
        .expect("local profile");
    let refresh_loop = auth.spawn_refresh_loop();
    let runtime = Engine::assemble_runtime(&cfg, auth.clone(), profile)
        .await
        .unwrap();

    let client = memory_client(runtime.core().rpc_service());
    let snap: serde_json::Value = client
        .call(methods::NATIVE_IDENTITY, serde_json::json!({}))
        .await
        .unwrap();
    let user_id = snap["userId"].as_str().unwrap().to_string();
    assert!(user_id.starts_with("cid_"));
    assert_eq!(snap["hasRootKey"], true);
    assert_eq!(snap["tier"], "full");

    let updated: serde_json::Value = client
        .call(
            methods::UPDATE_LOCAL_PROFILE,
            serde_json::json!({ "displayName": "Alice", "title": "Engineer" }),
        )
        .await
        .unwrap();
    assert_eq!(updated["displayName"], "Alice");
    assert_eq!(updated["title"], "Engineer");

    let exported: serde_json::Value = client
        .call(methods::EXPORT_RECOVERY_KEY, serde_json::json!({}))
        .await
        .unwrap();
    let recovery_key = exported["recoveryKey"].as_str().unwrap().to_string();
    assert!(recovery_key.starts_with("CLN-REC-"));

    // Restore onto a brand-new data_dir -> same cid_
    let dir2 = tempfile::tempdir().unwrap();
    let restored = NativeIdentity::restore_from_recovery_key(dir2.path(), &recovery_key).unwrap();
    assert_eq!(restored.user_id(), user_id);
    assert!(restored.has_root_key());

    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "Personal Local workspace in Native mode must make zero network connections"
    );

    refresh_loop.abort();
    drop(client);
    runtime.core().shutdown().await;
    server.abort();
}

#[tokio::test]
async fn native_multi_edge_teams_invites_delegation_and_step_up_end_to_end() {
    let edge = MockNativeEdge::start().await;

    // 1. Alice starts in Local mode with a dead default edge URL, creates a team on `edge.url`
    let alice_dir = tempfile::tempdir().unwrap();
    let alice_local_cfg = native_config(alice_dir.path(), "http://127.0.0.1:1".into(), None);
    let alice_auth = Engine::build_auth(&alice_local_cfg).await;
    let alice_profile = Engine::resolve_profile(&alice_local_cfg, &alice_auth, WorkspaceScope::Local)
        .unwrap()
        .unwrap();
    let alice_runtime = Engine::assemble_runtime(&alice_local_cfg, alice_auth.clone(), alice_profile)
        .await
        .unwrap();
    let alice_rpc = memory_client(alice_runtime.core().rpc_service());

    let created: serde_json::Value = alice_rpc
        .call(
            methods::CREATE_NATIVE_TEAM,
            serde_json::json!({ "name": "Acme Builders", "edgeUrl": edge.url }),
        )
        .await
        .unwrap();
    let org_id = created["team"]["orgId"].as_str().unwrap().to_string();
    assert_eq!(created["team"]["edgeUrl"], edge.url);

    // 2. Verify starting an engine pinned to `org_id` automatically routes to the team's custom Edge from teams.json
    let alice_team_cfg = native_config(
        alice_dir.path(),
        "http://127.0.0.1:1".into(), // default edge intentionally unreachable
        Some(&org_id),
    );
    let alice_team_auth = Engine::build_auth(&alice_team_cfg).await;
    assert_eq!(alice_team_auth.edge_url(), edge.url);
    assert_eq!(
        Engine::initial_workspace_scope(&alice_team_auth),
        WorkspaceScope::Synced
    );
    let team_profile =
        Engine::resolve_profile(&alice_team_cfg, &alice_team_auth, WorkspaceScope::Synced)
            .unwrap()
            .expect("synced team profile");
    assert_eq!(team_profile.org_id(), org_id);
    assert!(team_profile.user_id().starts_with("cid_"));
    let token = alice_team_auth.access_token().await.unwrap();
    assert!(!token.is_empty());

    // 3. Alice creates an invite link and lists it
    let invite: serde_json::Value = alice_rpc
        .call(
            methods::CREATE_INVITE_LINK,
            serde_json::json!({ "orgId": org_id, "role": "member" }),
        )
        .await
        .unwrap();
    let invite_url = invite["inviteUrl"].as_str().unwrap().to_string();
    assert!(invite_url.starts_with("cielon://join?"));
    let listed: serde_json::Value = alice_rpc
        .call(methods::LIST_INVITE_LINKS, serde_json::json!({ "orgId": org_id }))
        .await
        .unwrap();
    assert_eq!(listed["invites"].as_array().unwrap().len(), 1);

    // 4. Bob previews and redeems the invite URL (routing to Alice's custom edge automatically)
    let bob_dir = tempfile::tempdir().unwrap();
    let bob_cfg = native_config(bob_dir.path(), "http://127.0.0.1:1".into(), None);
    let bob_auth = Engine::build_auth(&bob_cfg).await;
    let preview = bob_auth.preview_team_invite(&invite_url, None).await.unwrap();
    assert_eq!(preview.org_id, org_id);
    assert_eq!(preview.org_name, "Acme Builders");
    assert_eq!(preview.edge_url, edge.url);
    assert!(preview.is_custom_edge);

    let redeemed = bob_auth
        .redeem_team_invite(&invite_url, None, Some("Bob"))
        .await
        .unwrap();
    assert_eq!(redeemed.status, "joined");
    assert_eq!(redeemed.organization_id, org_id);
    let bob_reg = load_team_registry(bob_dir.path(), None);
    assert_eq!(bob_reg.teams.len(), 1);
    assert_eq!(bob_reg.teams[0].edge_url, edge.url);
    assert_eq!(bob_reg.active_workspace, ActiveWorkspace::Local);
    let bob_reg = bob_auth
        .set_active_workspace(ActiveWorkspace::Team { org_id: org_id.clone() })
        .unwrap();
    assert_eq!(
        bob_reg.active_workspace,
        ActiveWorkspace::Team { org_id: org_id.clone() }
    );

    // 5. Alice pairs a delegated second device (no root key) and verifies delegate restrictions + revocation
    let alice_root = NativeIdentity::load_or_create(alice_dir.path()).unwrap();
    let delegate_dir = tempfile::tempdir().unwrap();
    let (delegate_seed, delegate_pub) = cielon_engine::identity::generate_ed25519_keypair().unwrap();
    let delegate_cert = DeviceDelegationCert {
        v: 1,
        user_id: alice_root.user_id().to_string(),
        root_pub_key: alice_root.root_pub_key().to_string(),
        device_id: "dev_delegate_phone".into(),
        device_pub_key: delegate_pub,
        issued_at: chrono::Utc::now().timestamp_millis(),
        tier: NativeDeviceTier::Delegate,
        device_name: Some("Alice's iPhone".into()),
        platform: Some("ios".into()),
    };
    let delegate_sig = alice_root.sign_delegated_cert(&delegate_cert).unwrap();
    NativeIdentity::install_delegated(
        delegate_dir.path(),
        delegate_cert,
        delegate_sig,
        delegate_seed,
        None,
    )
    .unwrap();

    let del_cfg = native_config(delegate_dir.path(), edge.url.clone(), Some(&org_id));
    let del_auth = Engine::build_auth(&del_cfg).await;
    assert!(del_auth.access_token().await.is_ok());
    assert!(del_auth.export_recovery_key().is_err());
    assert!(del_auth.revoke_native_device("dev_delegate_phone", Some(&edge.url)).await.is_err());

    // Primary device lists devices & revokes delegate device
    let devices: serde_json::Value = alice_rpc
        .call(
            methods::LIST_NATIVE_DEVICES,
            serde_json::json!({ "edgeUrl": edge.url }),
        )
        .await
        .unwrap();
    assert_eq!(devices["devices"].as_array().unwrap().len(), 2);

    let revoked: serde_json::Value = alice_rpc
        .call(
            methods::REVOKE_NATIVE_DEVICE,
            serde_json::json!({ "deviceId": "dev_delegate_phone", "edgeUrl": edge.url }),
        )
        .await
        .unwrap();
    assert_eq!(revoked["ok"], true);
    assert_eq!(revoked["status"], "revoked");
    assert_eq!(revoked["deviceId"], "dev_delegate_phone");

    // Revoked delegate device cannot mint fresh tokens
    assert!(del_auth.native_token_for(&edge.url, Some(&org_id)).await.is_err());

    // 6. Primary device deletes org using automatic native root-key step-up
    alice_team_auth
        .delete_org(&org_id, "Acme Builders")
        .await
        .expect("primary device root-key step-up deletes org");

    drop(alice_rpc);
    alice_runtime.core().shutdown().await;
}

#[tokio::test]
async fn promote_local_chat_copies_idle_and_forks_active_turns_cleanly() {
    let edge = MockNativeEdge::start().await;
    let data_dir = tempfile::tempdir().unwrap();

    // 1. Start in Personal Local mode and create a space + chat + snapshot + run journal.
    let local_cfg = native_config(data_dir.path(), edge.url.clone(), None);
    let local_auth = Engine::build_auth(&local_cfg).await;
    let local_profile = Engine::resolve_profile(&local_cfg, &local_auth, WorkspaceScope::Local)
        .unwrap()
        .unwrap();
    let local_runtime = Engine::assemble_runtime(&local_cfg, local_auth.clone(), local_profile)
        .await
        .unwrap();

    let now = chrono::Utc::now();
    let space: cielon_proto::Space = serde_json::from_value(serde_json::json!({
        "id": "space_local_1",
        "deviceId": local_runtime.core().device_id,
        "name": "My Repo",
        "path": "/tmp/my-repo",
        "createdAt": now,
    }))
    .unwrap();
    local_runtime.core().workspace.import_space_row(&space).unwrap();
    let chat: cielon_proto::Chat = serde_json::from_value(serde_json::json!({
        "id": "chat_local_42",
        "deviceId": local_runtime.core().device_id,
        "spaceId": "space_local_1",
        "title": "Fix login race",
        "cwd": "/tmp/my-repo",
        "archived": false,
        "createdAt": now,
    }))
    .unwrap();
    local_runtime.core().workspace.import_chat_row(&chat).unwrap();
    local_runtime.core().workspace.flush();
    local_runtime
        .core()
        .doc_host
        .store()
        .save_snapshot_with_cursor("chat_local_42", b"loro-snapshot-bytes", 0, 1)
        .unwrap();
    let journal_dir = data_dir.path().join("profiles").join("local").join("journals");
    std::fs::create_dir_all(&journal_dir).unwrap();
    std::fs::write(journal_dir.join("chat_local_42.events.jsonl"), b"{\"event\":1}\n").unwrap();

    // Create a native team so we have an org to promote into.
    let team = local_auth
        .create_native_team("Promote Squad", Some(&edge.url), None)
        .await
        .unwrap();

    // 2. Start synced engine for the team (while local profile remains intact on disk).
    let team_cfg = native_config(data_dir.path(), edge.url.clone(), Some(&team.org_id));
    let team_auth = Engine::build_auth(&team_cfg).await;
    let team_profile = Engine::resolve_profile(&team_cfg, &team_auth, WorkspaceScope::Synced)
        .unwrap()
        .unwrap();
    let team_runtime = Engine::assemble_runtime(&team_cfg, team_auth, team_profile)
        .await
        .unwrap();
    let team_rpc = memory_client(team_runtime.core().rpc_service());

    // 3. Promote idle local chat -> same chat_id, imports space + snapshot + journal.
    let promoted: serde_json::Value = team_rpc
        .call(
            methods::PROMOTE_LOCAL_CHAT,
            serde_json::json!({ "chatId": "chat_local_42", "fork": false }),
        )
        .await
        .unwrap();
    assert_eq!(promoted["sourceChatId"], "chat_local_42");
    assert_eq!(promoted["chatId"], "chat_local_42");
    assert_eq!(promoted["orgId"], team.org_id);
    assert_eq!(promoted["forked"], false);
    assert_eq!(promoted["alreadyPresent"], false);
    assert_eq!(promoted["spaceImported"], true);
    assert!(team_runtime.core().workspace.chat("chat_local_42").unwrap().is_some());
    assert!(team_runtime.core().workspace.space("space_local_1").unwrap().is_some());
    assert_eq!(
        team_runtime
            .core()
            .doc_host
            .store()
            .load_snapshot("chat_local_42")
            .unwrap()
            .as_deref(),
        Some(&b"loro-snapshot-bytes"[..])
    );

    // 4. Re-promoting the same idle chat is idempotent.
    let again: serde_json::Value = team_rpc
        .call(
            methods::PROMOTE_LOCAL_CHAT,
            serde_json::json!({ "chatId": "chat_local_42", "fork": false }),
        )
        .await
        .unwrap();
    assert_eq!(again["alreadyPresent"], true);

    // 5. Promoting with fork=true (active turn) creates a fresh chat_id with "(Shared)" suffix.
    let forked: serde_json::Value = team_rpc
        .call(
            methods::PROMOTE_LOCAL_CHAT,
            serde_json::json!({ "chatId": "chat_local_42", "fork": true }),
        )
        .await
        .unwrap();
    let forked_id = forked["chatId"].as_str().unwrap().to_string();
    assert_ne!(forked_id, "chat_local_42");
    assert_eq!(forked["forked"], true);
    let forked_row = team_runtime
        .core()
        .workspace
        .chat(&forked_id)
        .unwrap()
        .expect("forked chat row");
    assert_eq!(forked_row.title.as_deref(), Some("Fix login race (Shared)"));
    assert_eq!(
        team_runtime
            .core()
            .doc_host
            .store()
            .load_snapshot(&forked_id)
            .unwrap()
            .as_deref(),
        Some(&b"loro-snapshot-bytes"[..])
    );

    drop(team_rpc);
    team_runtime.core().shutdown().await;
    local_runtime.core().shutdown().await;
}

#[tokio::test]
async fn e2ee_device_pairing_and_encrypted_team_bookmarks_sync_end_to_end() {
    let default_edge = MockNativeEdge::start().await;
    let custom_edge = MockNativeEdge::start().await;

    // 1. Alice starts on her primary laptop, updates profile, creates teams on both default and custom Edges
    let laptop_dir = tempfile::tempdir().unwrap();
    let laptop_cfg = native_config(laptop_dir.path(), default_edge.url.clone(), None);
    let laptop_auth = Engine::build_auth(&laptop_cfg).await;
    let laptop_profile = Engine::resolve_profile(&laptop_cfg, &laptop_auth, WorkspaceScope::Local)
        .unwrap()
        .unwrap();
    let laptop_runtime = Engine::assemble_runtime(&laptop_cfg, laptop_auth.clone(), laptop_profile)
        .await
        .unwrap();
    let laptop_rpc = memory_client(laptop_runtime.core().rpc_service());

    let alice_snap: serde_json::Value = laptop_rpc
        .call(methods::NATIVE_IDENTITY, serde_json::json!({}))
        .await
        .unwrap();
    let alice_uid = alice_snap["userId"].as_str().unwrap().to_string();

    let _: serde_json::Value = laptop_rpc
        .call(
            methods::UPDATE_LOCAL_PROFILE,
            serde_json::json!({ "displayName": "Alice", "title": "Founder" }),
        )
        .await
        .unwrap();
    let team_a: serde_json::Value = laptop_rpc
        .call(
            methods::CREATE_NATIVE_TEAM,
            serde_json::json!({ "name": "Secret Cloud Team" }),
        )
        .await
        .unwrap();
    let team_b: serde_json::Value = laptop_rpc
        .call(
            methods::CREATE_NATIVE_TEAM,
            serde_json::json!({ "name": "Self-Hosted Labs", "edgeUrl": custom_edge.url }),
        )
        .await
        .unwrap();
    let team_a_id = team_a["team"]["orgId"].as_str().unwrap().to_string();
    let team_b_id = team_b["team"]["orgId"].as_str().unwrap().to_string();

    // 2. Push E2EE team bookmarks to default_edge and verify zero-knowledge on the server
    let synced: serde_json::Value = laptop_rpc
        .call(methods::SYNC_TEAM_BOOKMARKS, serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(synced["version"], 1);
    assert_eq!(synced["teamsCount"], 2);
    assert_eq!(synced["importedFromRemote"], 0);
    {
        let st = default_edge.state.lock().unwrap();
        let rec = st.bookmarks.get(&alice_uid).expect("encrypted bookmark record");
        assert!(!rec.ciphertext.contains("Secret Cloud Team"));
        assert!(!rec.ciphertext.contains("Self-Hosted Labs"));
        assert!(!rec.ciphertext.contains(&custom_edge.url));
    }

    // 3. Alice initiates E2EE device pairing on her primary laptop
    let started: serde_json::Value = laptop_rpc
        .call(methods::START_DEVICE_PAIRING, serde_json::json!({}))
        .await
        .unwrap();
    let session_id = started["sessionId"].as_str().unwrap().to_string();
    let pair_url = started["pairUrl"].as_str().unwrap().to_string();
    assert!(pair_url.starts_with("cielon://pair?"));

    // 4. Alice's new delegate device requests pairing using the deep link
    let phone_dir = tempfile::tempdir().unwrap();
    let phone_cfg = native_config(phone_dir.path(), "http://127.0.0.1:1".into(), None);
    let phone_auth = Engine::build_auth(&phone_cfg).await;
    let phone_profile = Engine::resolve_profile(&phone_cfg, &phone_auth, WorkspaceScope::Local)
        .unwrap()
        .unwrap();
    let phone_runtime = Engine::assemble_runtime(&phone_cfg, phone_auth.clone(), phone_profile)
        .await
        .unwrap();
    let phone_rpc = memory_client(phone_runtime.core().rpc_service());

    let req_view: serde_json::Value = phone_rpc
        .call(
            methods::REQUEST_DEVICE_PAIRING,
            serde_json::json!({ "input": pair_url, "deviceName": "Alice's iPhone" }),
        )
        .await
        .unwrap();
    let phone_sas = req_view["sas"].as_str().unwrap().to_string();
    assert_eq!(phone_sas.len(), 7);

    // Before approval, completion reports pending
    let pending: serde_json::Value = phone_rpc
        .call(
            methods::COMPLETE_DEVICE_PAIRING,
            serde_json::json!({ "sessionId": session_id }),
        )
        .await
        .unwrap();
    assert_eq!(pending["status"], "pending");

    // 5. Primary laptop polls status and verifies identical 6-digit SAS
    let status: serde_json::Value = laptop_rpc
        .call(
            methods::POLL_DEVICE_PAIRING,
            serde_json::json!({ "sessionId": session_id }),
        )
        .await
        .unwrap();
    assert_eq!(status["status"], "requested");
    assert_eq!(status["requesterName"], "Alice's iPhone");
    assert_eq!(status["sas"].as_str(), Some(phone_sas.as_str()));

    // 6. Primary laptop approves as delegate device -> E2EE sealed payload sent to Edge
    let _: serde_json::Value = laptop_rpc
        .call(
            methods::APPROVE_DEVICE_PAIRING,
            serde_json::json!({ "sessionId": session_id, "grantFullTier": false }),
        )
        .await
        .unwrap();

    // 7. Phone completes pairing, decrypts payload, installs delegated cert + teams + profile
    let done: serde_json::Value = phone_rpc
        .call(
            methods::COMPLETE_DEVICE_PAIRING,
            serde_json::json!({ "sessionId": session_id }),
        )
        .await
        .unwrap();
    assert_eq!(done["status"], "completed");
    assert_eq!(done["userId"].as_str(), Some(alice_uid.as_str()));
    assert_eq!(done["teamsImported"], 2);

    let phone_snap: serde_json::Value = phone_rpc
        .call(methods::NATIVE_IDENTITY, serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(phone_snap["userId"].as_str(), Some(alice_uid.as_str()));
    assert_eq!(phone_snap["hasRootKey"], false);
    assert_eq!(phone_snap["tier"], "delegate");
    assert_eq!(phone_snap["displayName"], "Alice");
    let phone_reg = load_team_registry(phone_dir.path(), None);
    assert_eq!(phone_reg.teams.len(), 2);
    assert!(phone_reg.teams.iter().any(|t| t.org_id == team_a_id));
    assert!(phone_reg.teams.iter().any(|t| t.org_id == team_b_id && t.edge_url == custom_edge.url));

    // Phone can mint real Edge JWTs for Alice's teams, but cannot export recovery key or sync root bookmarks
    assert!(phone_auth.native_token_for(&default_edge.url, Some(&team_a_id)).await.is_ok());
    assert!(phone_auth.native_token_for(&custom_edge.url, Some(&team_b_id)).await.is_ok());
    assert!(phone_auth.export_recovery_key().is_err());
    assert!(phone_auth.sync_team_bookmarks(Some(&default_edge.url)).await.is_err());

    // 8. A second primary machine restores Alice's Recovery Key and pulls all teams via encrypted bookmarks sync
    let recovery_key = laptop_auth.export_recovery_key().unwrap();
    let desktop_dir = tempfile::tempdir().unwrap();
    let desktop_cfg = native_config(desktop_dir.path(), default_edge.url.clone(), None);
    let desktop_auth = Engine::build_auth(&desktop_cfg).await;
    desktop_auth.restore_recovery_key(&recovery_key).unwrap();
    let pulled = desktop_auth.sync_team_bookmarks(None).await.unwrap();
    assert_eq!(pulled.teams_count, 2);
    assert_eq!(pulled.imported_from_remote, 2);
    let desktop_reg = load_team_registry(desktop_dir.path(), None);
    assert!(desktop_reg.teams.iter().any(|t| t.org_id == team_a_id));
    assert!(desktop_reg.teams.iter().any(|t| t.org_id == team_b_id && t.edge_url == custom_edge.url));

    drop(phone_rpc);
    drop(laptop_rpc);
    phone_runtime.core().shutdown().await;
    laptop_runtime.core().shutdown().await;
}
