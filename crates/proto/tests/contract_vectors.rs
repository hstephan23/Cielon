use std::path::PathBuf;

use cielon_proto::voice::{
    VoiceLease,
    remote::{
        Ack, AttemptKey, Cancel, Capabilities, Confirm, Envelope, Lease, MAX_SDP_BYTES, MediaState,
        Negotiate, Negotiated, Prepare, Prepared, Report, Sdp,
    },
};
use cielon_proto::{
    Chat, ChatConfig, CommandAuthor, ControlGrant, Device, MessageReaction, OrgCatalogItem,
    OrgFeatures, OrgNotification, OrgPolicies, OrgSigningKey, PreviewService, SessionComment,
    SessionHostKind, SessionProposal, ShareRole, ShareSummary, SharedPeerGrant, Space,
};
use serde_json::{Value, json};

fn load_contract(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../contracts/v1")
        .join(name);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()))
}

#[test]
fn org_policies_and_features_match_contracts_v1() {
    let fixture = load_contract("org-policies.json");

    let default_wire: OrgPolicies =
        serde_json::from_value(fixture["defaultOrgPolicies"].clone()).unwrap();
    assert_eq!(default_wire, OrgPolicies::default());

    for entry in fixture["validPolicies"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap();
        let value = &entry["value"];
        let parsed: OrgPolicies = serde_json::from_value(value.clone())
            .unwrap_or_else(|e| panic!("validPolicies[{name}] failed: {e}"));
        let reencoded = serde_json::to_value(&parsed).unwrap();
        assert_eq!(reencoded["allowWholeOrgShare"], value["allowWholeOrgShare"]);
        assert_eq!(reencoded["allowLocalHostDrivers"], value["allowLocalHostDrivers"]);
        assert_eq!(reencoded["allowLocalVaultLeases"], value["allowLocalVaultLeases"]);
        assert_eq!(
            reencoded["defaultLocalApprovalOwnerOnly"],
            value["defaultLocalApprovalOwnerOnly"]
        );
        assert_eq!(reencoded["orgCloudEnabled"], value["orgCloudEnabled"]);
        if value["orgCloudMemberMonthlyCreditCap"].is_null() {
            assert!(reencoded.get("orgCloudMemberMonthlyCreditCap").is_none());
            assert_eq!(parsed.org_cloud_member_monthly_credit_cap, None);
        } else {
            assert_eq!(
                reencoded["orgCloudMemberMonthlyCreditCap"],
                value["orgCloudMemberMonthlyCreditCap"]
            );
        }
    }

    for entry in fixture["orgFeatures"]["explicitFixtures"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap();
        let wire = &entry["features"];
        let parsed: OrgFeatures = serde_json::from_value(wire.clone())
            .unwrap_or_else(|e| panic!("explicitFixtures[{name}] failed: {e}"));
        assert_eq!(serde_json::to_value(&parsed).unwrap(), *wire, "{name}");
        if name == "all_disabled_edge_prod_unset_default" {
            assert_eq!(parsed, OrgFeatures::all_disabled());
        } else if name == "all_enabled_edge_dev_default" {
            assert_eq!(parsed, OrgFeatures::default());
        }
    }

    let norm = &fixture["orgFeatures"]["normalizationVector"];
    let input: OrgFeatures = serde_json::from_value(norm["input"].clone()).unwrap();
    let expected: OrgFeatures =
        serde_json::from_value(norm["expectedNormalized"].clone()).unwrap();
    assert_eq!(input.normalized(), expected);

    // Unknown extra fields must be ignored cleanly (forward compatibility).
    let unknown = &fixture["forwardCompatUnknownFields"];
    let policies_extra: OrgPolicies =
        serde_json::from_value(unknown["orgPoliciesWithUnknown"].clone()).unwrap();
    assert!(!policies_extra.allow_whole_org_share);
    assert!(policies_extra.org_cloud_enabled);
    assert_eq!(policies_extra.org_cloud_member_monthly_credit_cap, Some(12000));

    let features_extra: OrgFeatures =
        serde_json::from_value(unknown["orgFeaturesWithUnknown"].clone()).unwrap();
    assert_eq!(
        features_extra,
        OrgFeatures {
            multiplayer: true,
            driving: false,
            org_cloud: true,
            org_catalog: false,
        }
    );
}

#[test]
fn shared_peer_grant_vectors_and_forward_compat() {
    let fixture = load_contract("device-room-frames.json");
    let grants = &fixture["sharedPeerGrants"];

    let permanent: SharedPeerGrant =
        serde_json::from_value(grants["permanentDriver"].clone()).unwrap();
    assert_eq!(permanent.role, ShareRole::Driver);
    assert_eq!(permanent.host_kind, SessionHostKind::OrgCloud);
    assert_eq!(permanent.control_grant_id, None);
    assert_eq!(permanent.expires_at, None);
    assert_eq!(permanent.host_device_id, None);
    // Optional temporary fields must be omitted when None so Edge's isSharedPeerGrant stays happy.
    let permanent_json = serde_json::to_value(&permanent).unwrap();
    assert!(permanent_json.get("controlGrantId").is_none());
    assert!(permanent_json.get("expiresAt").is_none());
    assert!(permanent_json.get("hostDeviceId").is_none());
    assert_eq!(permanent_json, grants["permanentDriver"]);

    let temp: SharedPeerGrant =
        serde_json::from_value(grants["temporaryControlGrantDriver"].clone()).unwrap();
    assert_eq!(temp.control_grant_id.as_deref(), Some("cgrant-42"));
    assert_eq!(temp.expires_at, Some(1_700_000_900_000));
    assert_eq!(temp.host_device_id.as_deref(), Some("cloud-dev-1"));
    assert_eq!(
        serde_json::to_value(&temp).unwrap(),
        grants["temporaryControlGrantDriver"]
    );

    let extra: SharedPeerGrant =
        serde_json::from_value(grants["forwardCompatWithUnknownField"].clone()).unwrap();
    assert_eq!(extra, temp);
}

#[test]
fn preview_service_vectors_deserialize_and_ignore_unknown_fields() {
    let fixture = load_contract("preview-signals.json");

    for entry in fixture["validServices"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap();
        let svc: PreviewService = serde_json::from_value(entry["service"].clone())
            .unwrap_or_else(|e| panic!("validServices[{name}] failed: {e}"));
        assert_eq!(svc.device_id, entry["device"].as_str().unwrap());
        assert!(svc.port >= 1);
        assert!(svc.pid >= 1);
        let roundtrip: PreviewService =
            serde_json::from_value(serde_json::to_value(&svc).unwrap()).unwrap();
        assert_eq!(roundtrip, svc);
    }
}

#[test]
fn voice_remote_wire_structs_validate_schema_and_allow_additive_unknown_fields() {
    let key = AttemptKey::new();
    let neg_id = AttemptKey::new();
    let lease_json = json!({
        "hostDeviceId": "host-1",
        "voice": VoiceLease {
            session_id: "vs-1".into(),
            generation: 7,
            token: "lease-tok-1".into(),
        },
        "futureLeaseField": true
    });
    let lease: Lease = serde_json::from_value(lease_json.clone()).unwrap();
    assert_eq!(lease.host_device_id, "host-1");
    assert_eq!(lease.voice.generation, 7);

    let env: Envelope<Cancel> = serde_json::from_value(json!({
        "targetDeviceId": "host-1",
        "payload": { "attemptKey": key, "futureCancelField": "v2" },
        "futureEnvelopeField": 42
    }))
    .unwrap();
    assert_eq!(env.target_device_id, "host-1");
    assert_eq!(env.payload.attempt_key, key);

    let caps: Capabilities = serde_json::from_value(json!({
        "protocol": "voice-client-media-v1",
        "clientWebrtc": true,
        "voices": ["alloy"],
        "futureCaps": ["stereo"]
    }))
    .unwrap();
    assert!(caps.client_webrtc);

    let prepare: Prepare = serde_json::from_value(json!({
        "attemptKey": key,
        "config": { "harness": "codex", "sandbox": "danger-full-access", "futureConfig": 1 },
        "voice": "alloy",
        "futurePrepareField": true
    }))
    .unwrap();
    assert_eq!(prepare.attempt_key, key);
    assert_eq!(prepare.voice.as_deref(), Some("alloy"));

    let prepared: Prepared = serde_json::from_value(json!({
        "lease": lease_json,
        "chatId": "chat-1",
        "voices": ["alloy"],
        "heartbeatSeconds": 5,
        "leaseSeconds": 15,
        "futurePreparedField": "ok"
    }))
    .unwrap();
    assert_eq!(prepared.chat_id, "chat-1");

    let negotiate: Negotiate = serde_json::from_value(json!({
        "lease": lease_json,
        "negotiationId": neg_id,
        "offer": "v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\n",
        "futureNegotiateField": 9
    }))
    .unwrap();
    assert_eq!(negotiate.negotiation_id, neg_id);

    let negotiated: Negotiated = serde_json::from_value(json!({
        "negotiationId": neg_id,
        "answer": "v=0\r\no=- 2 2 IN IP4 127.0.0.1\r\n",
        "futureNegotiatedField": 10
    }))
    .unwrap();
    assert_eq!(negotiated.negotiation_id, neg_id);

    let confirm: Confirm = serde_json::from_value(json!({
        "lease": lease_json,
        "negotiationId": neg_id,
        "muted": false,
        "futureConfirmField": true
    }))
    .unwrap();
    assert!(!confirm.muted);

    let report: Report = serde_json::from_value(json!({
        "lease": lease_json,
        "sequence": 3,
        "muted": true,
        "state": "ready",
        "futureReportField": { "jitterMs": 12 }
    }))
    .unwrap();
    assert_eq!(report.sequence, 3);
    assert_eq!(report.state, MediaState::Ready);

    let ack: Ack = serde_json::from_value(json!({
        "sequence": 3,
        "futureAckField": "yes"
    }))
    .unwrap();
    assert_eq!(ack.sequence, 3);

    // Explicit schema validation checks remain strict.
    assert!(serde_json::from_value::<Cancel>(json!({ "targetDeviceId": "host-1" })).is_err());
    assert!(serde_json::from_value::<AttemptKey>(json!("not-a-uuid")).is_err());
    assert!(
        serde_json::from_value::<AttemptKey>(json!("00000000-0000-1000-8000-000000000000"))
            .is_err(),
        "non-v4 UUID must be rejected"
    );
    assert!(Sdp::new(String::new()).is_err());
    assert!(Sdp::new("a".repeat(MAX_SDP_BYTES + 1)).is_err());
    assert!(
        serde_json::from_value::<Report>(json!({
            "lease": lease_json,
            "sequence": 1,
            "muted": false,
            "state": "bogus"
        }))
        .is_err()
    );
}

#[test]
fn key_proto_entities_tolerate_unknown_additive_json_fields() {
    let _: Device = serde_json::from_value(json!({
        "id": "dev-1",
        "name": "Mac",
        "platform": "macos",
        "lastSeenAt": null,
        "futureDeviceField": 123
    }))
    .unwrap();

    let _: Space = serde_json::from_value(json!({
        "id": "sp-1",
        "deviceId": "dev-1",
        "path": "/repo",
        "createdAt": "2026-01-01T00:00:00Z",
        "futureSpaceField": true
    }))
    .unwrap();

    let _: ChatConfig = serde_json::from_value(json!({
        "harness": "claude",
        "model": null,
        "reasoning": "future-level-v9",
        "sandbox": "future-sandbox-v9",
        "futureConfigField": { "x": 1 }
    }))
    .unwrap();

    let _: Chat = serde_json::from_value(json!({
        "id": "chat-1",
        "deviceId": "dev-1",
        "title": "Test",
        "archived": false,
        "cwd": null,
        "branch": null,
        "checkoutId": null,
        "config": null,
        "lastMessagePreview": null,
        "lastMessageAt": null,
        "createdAt": "2026-01-01T00:00:00Z",
        "futureChatField": "ok"
    }))
    .unwrap();

    let _: SessionComment = serde_json::from_value(json!({
        "seq": 1,
        "id": "c-1",
        "chatId": "chat-1",
        "authorUserId": "u-1",
        "body": "hello",
        "createdAt": 1700000000000i64,
        "futureCommentField": true
    }))
    .unwrap();

    let _: MessageReaction = serde_json::from_value(json!({
        "seq": 1,
        "revSeq": 2,
        "chatId": "chat-1",
        "messageId": "m-1",
        "userId": "u-1",
        "emoji": "👍",
        "createdAt": 1700000000000i64,
        "futureReactionField": 7
    }))
    .unwrap();

    let _: SessionProposal = serde_json::from_value(json!({
        "seq": 1,
        "id": "p-1",
        "chatId": "chat-1",
        "authorUserId": "u-1",
        "title": "Fix",
        "rationale": "Because",
        "status": "open",
        "createdAt": 1700000000000i64,
        "updatedAt": 1700000000000i64,
        "futureProposalField": ["a"]
    }))
    .unwrap();

    let _: ControlGrant = serde_json::from_value(json!({
        "seq": 1,
        "id": "cg-1",
        "chatId": "chat-1",
        "requesterUserId": "u-2",
        "scope": "one_turn",
        "status": "pending",
        "createdAt": 1700000000000i64,
        "updatedAt": 1700000000000i64,
        "futureGrantField": "extra"
    }))
    .unwrap();

    let _: CommandAuthor = serde_json::from_value(json!({
        "commandId": "cmd-1",
        "authorUserId": "u-1",
        "role": "driver",
        "createdAt": 1700000000000i64,
        "futureAuthorField": false
    }))
    .unwrap();

    let _: ShareSummary = serde_json::from_value(json!({
        "chatId": "chat-1",
        "orgId": "org-1",
        "ownerUserId": "u-1",
        "hostDeviceId": "dev-1",
        "hostKind": "org_cloud",
        "role": "viewer",
        "futureShareField": 99
    }))
    .unwrap();

    let _: OrgNotification = serde_json::from_value(json!({
        "id": "n-1",
        "recipientUserId": "u-1",
        "kind": "mention",
        "actorUserId": "u-2",
        "createdAt": 1700000000000i64,
        "futureNotifField": true
    }))
    .unwrap();

    let _: OrgSigningKey = serde_json::from_value(json!({
        "key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "fingerprint": "0000 1111 2222 3333 4444 5555 6666 7777",
        "label": "CI",
        "addedBy": "u-1",
        "createdAt": 1700000000000i64,
        "futureKeyField": "v2"
    }))
    .unwrap();

    let _: OrgCatalogItem = serde_json::from_value(json!({
        "kind": "plugin",
        "id": "hello-plugin",
        "version": "1.0.0",
        "name": "Hello",
        "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
        "signingKey": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "publishedAt": 1700000000000i64,
        "futureCatalogField": 1
    }))
    .unwrap();
}
