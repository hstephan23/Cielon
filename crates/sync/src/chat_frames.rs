use serde::{Deserialize, Serialize};

pub mod frame_type {
    pub const HELLO: u8 = 0x01;
    pub const STATE: u8 = 0x02;
    pub const ROWS_REQ: u8 = 0x03;
    pub const ROW: u8 = 0x04;
    pub const ROWS_DONE: u8 = 0x05;
    pub const PUSH: u8 = 0x06;
    pub const ACK: u8 = 0x07;
    pub const PRESENCE: u8 = 0x08;
    pub const PROBE: u8 = 0x09;
    pub const PROBE_OK: u8 = 0x0a;
    pub const ERROR: u8 = 0x0b;
    pub const RELAY: u8 = 0x0c;
    pub const ANNOUNCE: u8 = 0x0d;
    pub const SYNC_REQ: u8 = 0x0e;
    pub const SYNC_DATA: u8 = 0x0f;
    pub const ENQUEUE: u8 = 0x10;
    pub const QUEUED: u8 = 0x11;
    pub const QUEUE_REQ: u8 = 0x12;
    pub const QUEUE_DONE: u8 = 0x13;
    pub const DELIVERED: u8 = 0x14;
    pub const LEGACY_PEER: u8 = 0x15;
    pub const COMMENT_POST: u8 = 0x16;
    pub const COMMENT_EVENT: u8 = 0x17;
    pub const COMMENTS_SYNC: u8 = 0x18;
    pub const DRIVER_CMD: u8 = 0x19;
    pub const DRIVER_CMD_BROADCAST: u8 = 0x1a;
    pub const REACTION_EVENT: u8 = 0x1b;
    pub const REACTIONS_SYNC: u8 = 0x1c;
    pub const PROPOSAL_EVENT: u8 = 0x1d;
    pub const PROPOSALS_SYNC: u8 = 0x1e;
    pub const CONTROL_GRANT_EVENT: u8 = 0x1f;
    pub const CONTROL_GRANTS_SYNC: u8 = 0x20;
}

pub fn is_relay_frame(kind: u8) -> bool {
    matches!(
        kind,
        frame_type::RELAY
            | frame_type::ANNOUNCE
            | frame_type::SYNC_REQ
            | frame_type::SYNC_DATA
            | frame_type::ENQUEUE
            | frame_type::QUEUED
            | frame_type::QUEUE_REQ
            | frame_type::QUEUE_DONE
            | frame_type::DELIVERED
            | frame_type::LEGACY_PEER
    )
}

pub const MAX_HEADER_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
pub struct WireFrame {
    pub kind: u8,
    pub header: serde_json::Value,
    pub payload: Vec<u8>,
}

pub fn encode(kind: u8, header: &impl Serialize, payload: &[u8]) -> Vec<u8> {
    let header = serde_json::to_vec(header).expect("frame header serializes");
    let mut out = Vec::with_capacity(5 + header.len() + payload.len());
    out.push(kind);
    out.extend_from_slice(&(header.len() as u32).to_le_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(payload);
    out
}

pub fn decode(bytes: &[u8]) -> Option<WireFrame> {
    if bytes.len() < 5 {
        return None;
    }
    let kind = bytes[0];
    let header_len = u32::from_le_bytes(bytes[1..5].try_into().ok()?) as usize;
    if header_len > MAX_HEADER_BYTES || 5 + header_len > bytes.len() {
        return None;
    }
    let header: serde_json::Value = serde_json::from_slice(&bytes[5..5 + header_len]).ok()?;
    if !header.is_object() {
        return None;
    }
    Some(WireFrame {
        kind,
        header,
        payload: bytes[5 + header_len..].to_vec(),
    })
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloHeader<'a> {
    pub cursor: u64,
    pub device: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay: Option<u8>,
    #[serde(rename = "gen", skip_serializing_if = "Option::is_none")]
    pub room_gen: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relaying: Option<u8>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowsReqHeader {
    pub after: u64,
    pub exclude_own: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushHeader<'a> {
    pub batch_id: &'a str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceOutHeader {
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateHeader {
    pub head_seq: u64,
    pub seq_floor: u64,
    pub checkpoint_seq: u64,
    pub checkpoint_size: u64,
    #[serde(default)]
    pub row_count: u64,
    #[serde(default)]
    pub row_bytes: u64,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub frozen: Option<bool>,
    #[serde(default)]
    pub archived: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowHeader {
    pub seq: u64,
    pub device: String,
    pub batch_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowsDoneHeader {
    pub head_seq: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AckHeader {
    pub batch_id: String,
    pub seq: u64,
    #[serde(default)]
    pub dup: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceInHeader {
    pub device: String,
    pub at: i64,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CommentPostHeader {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CommentPostPayload {
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<cielon_proto::CommentAnchor>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CommentEventHeader {
    pub op: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentEventPayload {
    #[serde(default)]
    pub op: String,
    pub comment: cielon_proto::SessionComment,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentsSyncReqHeader {
    pub after_seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CommentsSyncHeader {
    pub head_seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CommentsSyncPayload {
    #[serde(default)]
    pub comments: Vec<cielon_proto::SessionComment>,
    #[serde(default)]
    pub head_seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReactionEventHeader {
    pub op: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rev_seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionEventPayload {
    #[serde(default)]
    pub op: String,
    pub reaction: cielon_proto::MessageReaction,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionsSyncReqHeader {
    pub after_seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReactionsSyncHeader {
    pub head_seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReactionsSyncPayload {
    #[serde(default)]
    pub reactions: Vec<cielon_proto::MessageReaction>,
    #[serde(default)]
    pub head_seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProposalEventHeader {
    pub op: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rev_seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_room_head_seq: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalEventPayload {
    #[serde(default)]
    pub op: String,
    pub proposal: cielon_proto::SessionProposal,
    #[serde(default)]
    pub current_room_head_seq: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalsSyncReqHeader {
    pub after_seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProposalsSyncHeader {
    pub head_seq: u64,
    #[serde(default)]
    pub current_room_head_seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProposalsSyncPayload {
    #[serde(default)]
    pub proposals: Vec<cielon_proto::SessionProposal>,
    #[serde(default)]
    pub head_seq: u64,
    #[serde(default)]
    pub current_room_head_seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DriverCmdHeader {
    pub command_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_kind: Option<cielon_proto::CommandAuthorKind>,
}

pub fn parse_driver_cmd(frame: &WireFrame) -> Option<DriverCmdHeader> {
    if frame.header.get("commandId").is_some()
        && let Ok(parsed) = serde_json::from_value::<DriverCmdHeader>(frame.header.clone())
        && !parsed.command_id.is_empty()
    {
        return Some(parsed);
    }
    if !frame.payload.is_empty()
        && let Ok(parsed) = serde_json::from_slice::<DriverCmdHeader>(&frame.payload)
        && !parsed.command_id.is_empty()
    {
        return Some(parsed);
    }
    None
}

pub fn parse_driver_cmd_broadcast(frame: &WireFrame) -> Option<cielon_proto::CommandAuthor> {
    if frame.header.get("commandId").is_some()
        && frame.header.get("authorUserId").is_some()
        && let Ok(parsed) =
            serde_json::from_value::<cielon_proto::CommandAuthor>(frame.header.clone())
        && !parsed.command_id.is_empty()
        && !parsed.author_user_id.is_empty()
    {
        return Some(parsed);
    }
    if !frame.payload.is_empty()
        && let Ok(parsed) = serde_json::from_slice::<cielon_proto::CommandAuthor>(&frame.payload)
        && !parsed.command_id.is_empty()
        && !parsed.author_user_id.is_empty()
    {
        return Some(parsed);
    }
    None
}

pub fn parse_comment_event(frame: &WireFrame) -> Option<CommentEventPayload> {
    let header_op = frame
        .header
        .get("op")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if !frame.payload.is_empty() {
        if let Ok(mut parsed) = serde_json::from_slice::<CommentEventPayload>(&frame.payload) {
            if parsed.op.is_empty() {
                parsed.op = header_op;
            }
            return Some(parsed);
        }
        if let Ok(comment) = serde_json::from_slice::<cielon_proto::SessionComment>(&frame.payload)
        {
            return Some(CommentEventPayload {
                op: header_op,
                comment,
            });
        }
    }
    if frame.header.get("comment").is_some()
        && let Ok(mut parsed) = serde_json::from_value::<CommentEventPayload>(frame.header.clone())
    {
        if parsed.op.is_empty() {
            parsed.op = header_op;
        }
        return Some(parsed);
    }
    None
}

pub fn parse_comments_sync(frame: &WireFrame) -> Option<CommentsSyncPayload> {
    let header = serde_json::from_value::<CommentsSyncHeader>(frame.header.clone()).ok();
    let header_head_seq = header.as_ref().map(|h| h.head_seq).unwrap_or(0);
    if !frame.payload.is_empty() {
        if let Ok(mut parsed) = serde_json::from_slice::<CommentsSyncPayload>(&frame.payload) {
            if parsed.head_seq == 0 {
                parsed.head_seq = header_head_seq;
            }
            return Some(parsed);
        }
        if let Ok(comments) =
            serde_json::from_slice::<Vec<cielon_proto::SessionComment>>(&frame.payload)
        {
            return Some(CommentsSyncPayload {
                comments,
                head_seq: header_head_seq,
            });
        }
    }
    if frame.header.get("comments").is_some()
        && let Ok(mut parsed) = serde_json::from_value::<CommentsSyncPayload>(frame.header.clone())
    {
        if parsed.head_seq == 0 {
            parsed.head_seq = header_head_seq;
        }
        return Some(parsed);
    }
    header.map(|h| CommentsSyncPayload {
        comments: Vec::new(),
        head_seq: h.head_seq,
    })
}

pub fn parse_reaction_event(frame: &WireFrame) -> Option<ReactionEventPayload> {
    let header_op = frame
        .header
        .get("op")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if !frame.payload.is_empty() {
        if let Ok(mut parsed) = serde_json::from_slice::<ReactionEventPayload>(&frame.payload) {
            if parsed.op.is_empty() {
                parsed.op = header_op;
            }
            return Some(parsed);
        }
        if let Ok(reaction) = serde_json::from_slice::<cielon_proto::MessageReaction>(&frame.payload)
        {
            return Some(ReactionEventPayload {
                op: header_op,
                reaction,
            });
        }
    }
    if frame.header.get("reaction").is_some()
        && let Ok(mut parsed) = serde_json::from_value::<ReactionEventPayload>(frame.header.clone())
    {
        if parsed.op.is_empty() {
            parsed.op = header_op;
        }
        return Some(parsed);
    }
    None
}

pub fn parse_reactions_sync(frame: &WireFrame) -> Option<ReactionsSyncPayload> {
    let header = serde_json::from_value::<ReactionsSyncHeader>(frame.header.clone()).ok();
    let header_head_seq = header.as_ref().map(|h| h.head_seq).unwrap_or(0);
    if !frame.payload.is_empty() {
        if let Ok(mut parsed) = serde_json::from_slice::<ReactionsSyncPayload>(&frame.payload) {
            if parsed.head_seq == 0 {
                parsed.head_seq = header_head_seq;
            }
            return Some(parsed);
        }
        if let Ok(reactions) =
            serde_json::from_slice::<Vec<cielon_proto::MessageReaction>>(&frame.payload)
        {
            return Some(ReactionsSyncPayload {
                reactions,
                head_seq: header_head_seq,
            });
        }
    }
    if frame.header.get("reactions").is_some()
        && let Ok(mut parsed) = serde_json::from_value::<ReactionsSyncPayload>(frame.header.clone())
    {
        if parsed.head_seq == 0 {
            parsed.head_seq = header_head_seq;
        }
        return Some(parsed);
    }
    header.map(|h| ReactionsSyncPayload {
        reactions: Vec::new(),
        head_seq: h.head_seq,
    })
}

pub fn parse_proposal_event(frame: &WireFrame) -> Option<ProposalEventPayload> {
    let header_op = frame
        .header
        .get("op")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let header_room_head = frame
        .header
        .get("currentRoomHeadSeq")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if !frame.payload.is_empty() {
        if let Ok(mut parsed) = serde_json::from_slice::<ProposalEventPayload>(&frame.payload) {
            if parsed.op.is_empty() {
                parsed.op = header_op;
            }
            if parsed.current_room_head_seq == 0 {
                parsed.current_room_head_seq = header_room_head;
            }
            return Some(parsed);
        }
        if let Ok(proposal) = serde_json::from_slice::<cielon_proto::SessionProposal>(&frame.payload)
        {
            return Some(ProposalEventPayload {
                op: header_op,
                proposal,
                current_room_head_seq: header_room_head,
            });
        }
    }
    if frame.header.get("proposal").is_some()
        && let Ok(mut parsed) = serde_json::from_value::<ProposalEventPayload>(frame.header.clone())
    {
        if parsed.op.is_empty() {
            parsed.op = header_op;
        }
        if parsed.current_room_head_seq == 0 {
            parsed.current_room_head_seq = header_room_head;
        }
        return Some(parsed);
    }
    None
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlGrantsSyncReqHeader {
    pub after_seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ControlGrantsSyncHeader {
    pub head_seq: u64,
    pub after_seq: u64,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_control_grants: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_driven_reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ControlGrantsSyncPayload {
    pub grants: Vec<cielon_proto::ControlGrant>,
    pub head_seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_control_grants: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_driven_reason: Option<String>,
}

pub fn parse_control_grant_event(frame: &WireFrame) -> Option<cielon_proto::ControlGrant> {
    if !frame.payload.is_empty()
        && let Ok(grant) = serde_json::from_slice::<cielon_proto::ControlGrant>(&frame.payload)
        && !grant.id.is_empty()
    {
        return Some(grant);
    }
    if let Some(val) = frame.header.get("grant")
        && let Ok(grant) = serde_json::from_value::<cielon_proto::ControlGrant>(val.clone())
        && !grant.id.is_empty()
    {
        return Some(grant);
    }
    None
}

pub fn parse_control_grants_sync(frame: &WireFrame) -> Option<ControlGrantsSyncPayload> {
    let header = serde_json::from_value::<ControlGrantsSyncHeader>(frame.header.clone()).ok();
    let header_head_seq = header.as_ref().map(|h| h.head_seq).unwrap_or(0);
    let header_supports = header.as_ref().and_then(|h| h.supports_control_grants);
    let header_owner_driven_reason = header
        .as_ref()
        .and_then(|h| h.owner_driven_reason.clone());
    if !frame.payload.is_empty() {
        if let Ok(mut parsed) = serde_json::from_slice::<ControlGrantsSyncPayload>(&frame.payload) {
            if parsed.head_seq == 0 {
                parsed.head_seq = header_head_seq;
            }
            if parsed.supports_control_grants.is_none() {
                parsed.supports_control_grants = header_supports;
            }
            if parsed.owner_driven_reason.is_none() {
                parsed.owner_driven_reason = header_owner_driven_reason;
            }
            return Some(parsed);
        }
        if let Ok(grants) = serde_json::from_slice::<Vec<cielon_proto::ControlGrant>>(&frame.payload)
        {
            return Some(ControlGrantsSyncPayload {
                grants,
                head_seq: header_head_seq,
                supports_control_grants: header_supports,
                owner_driven_reason: header_owner_driven_reason,
            });
        }
    }
    if frame.header.get("grants").is_some()
        && let Ok(mut parsed) =
            serde_json::from_value::<ControlGrantsSyncPayload>(frame.header.clone())
    {
        if parsed.head_seq == 0 {
            parsed.head_seq = header_head_seq;
        }
        if parsed.supports_control_grants.is_none() {
            parsed.supports_control_grants = header_supports;
        }
        if parsed.owner_driven_reason.is_none() {
            parsed.owner_driven_reason = header_owner_driven_reason;
        }
        return Some(parsed);
    }
    if header.is_some() {
        return Some(ControlGrantsSyncPayload {
            grants: Vec::new(),
            head_seq: header_head_seq,
            supports_control_grants: header_supports,
            owner_driven_reason: header_owner_driven_reason,
        });
    }
    None
}

pub fn parse_proposals_sync(frame: &WireFrame) -> Option<ProposalsSyncPayload> {
    let header = serde_json::from_value::<ProposalsSyncHeader>(frame.header.clone()).ok();
    let header_head_seq = header.as_ref().map(|h| h.head_seq).unwrap_or(0);
    let header_room_head = header
        .as_ref()
        .map(|h| h.current_room_head_seq)
        .unwrap_or(0);
    if !frame.payload.is_empty() {
        if let Ok(mut parsed) = serde_json::from_slice::<ProposalsSyncPayload>(&frame.payload) {
            if parsed.head_seq == 0 {
                parsed.head_seq = header_head_seq;
            }
            if parsed.current_room_head_seq == 0 {
                parsed.current_room_head_seq = header_room_head;
            }
            return Some(parsed);
        }
        if let Ok(proposals) =
            serde_json::from_slice::<Vec<cielon_proto::SessionProposal>>(&frame.payload)
        {
            return Some(ProposalsSyncPayload {
                proposals,
                head_seq: header_head_seq,
                current_room_head_seq: header_room_head,
            });
        }
    }
    if frame.header.get("proposals").is_some()
        && let Ok(mut parsed) = serde_json::from_value::<ProposalsSyncPayload>(frame.header.clone())
    {
        if parsed.head_seq == 0 {
            parsed.head_seq = header_head_seq;
        }
        if parsed.current_room_head_seq == 0 {
            parsed.current_room_head_seq = header_room_head;
        }
        return Some(parsed);
    }
    header.map(|h| ProposalsSyncPayload {
        proposals: Vec::new(),
        head_seq: h.head_seq,
        current_room_head_seq: h.current_room_head_seq,
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeOkHeader {
    pub head_seq: u64,
}

pub mod error_code {
    pub const FEATURE_DISABLED: &str = "feature_disabled";
    pub const PROVIDER_TOS_OWNER_ONLY: &str = "provider_tos_owner_only";
    pub const FORBIDDEN: &str = "forbidden";
    pub const INVALID: &str = "invalid";
    pub const BAD_FRAME: &str = "bad_frame";
    pub const HELLO_FIRST: &str = "hello_first";
    pub const BAD_PUSH: &str = "bad_push";
    pub const QUOTA: &str = "quota";
    pub const TOO_LARGE: &str = "too_large";
    pub const EMPTY: &str = "empty";
    pub const READ_ONLY: &str = "read_only";
    pub const SESSION_FROZEN: &str = "session_frozen";
    pub const FROZEN: &str = "frozen";
    pub const BAD_COMMENT: &str = "bad_comment";
    pub const BAD_COMMAND: &str = "bad_command";
    pub const COMMAND_KIND_CONFLICT: &str = "command_kind_conflict";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    FeatureDisabled,
    ProviderTosOwnerOnly,
    Forbidden,
    Invalid,
    BadFrame,
    HelloFirst,
    BadPush,
    Quota,
    TooLarge,
    Empty,
    ReadOnly,
    SessionFrozen,
    Frozen,
    BadComment,
    BadCommand,
    CommandKindConflict,
    #[serde(other)]
    Unknown,
}

impl ErrorCode {
    pub fn parse(raw: &str) -> Self {
        match raw {
            error_code::FEATURE_DISABLED => Self::FeatureDisabled,
            error_code::PROVIDER_TOS_OWNER_ONLY => Self::ProviderTosOwnerOnly,
            error_code::FORBIDDEN => Self::Forbidden,
            error_code::INVALID => Self::Invalid,
            error_code::BAD_FRAME => Self::BadFrame,
            error_code::HELLO_FIRST => Self::HelloFirst,
            error_code::BAD_PUSH => Self::BadPush,
            error_code::QUOTA => Self::Quota,
            error_code::TOO_LARGE => Self::TooLarge,
            error_code::EMPTY => Self::Empty,
            error_code::READ_ONLY => Self::ReadOnly,
            error_code::SESSION_FROZEN => Self::SessionFrozen,
            error_code::FROZEN => Self::Frozen,
            error_code::BAD_COMMENT => Self::BadComment,
            error_code::BAD_COMMAND => Self::BadCommand,
            error_code::COMMAND_KIND_CONFLICT => Self::CommandKindConflict,
            _ => Self::Unknown,
        }
    }

    pub const fn as_str(self) -> Option<&'static str> {
        match self {
            Self::FeatureDisabled => Some(error_code::FEATURE_DISABLED),
            Self::ProviderTosOwnerOnly => Some(error_code::PROVIDER_TOS_OWNER_ONLY),
            Self::Forbidden => Some(error_code::FORBIDDEN),
            Self::Invalid => Some(error_code::INVALID),
            Self::BadFrame => Some(error_code::BAD_FRAME),
            Self::HelloFirst => Some(error_code::HELLO_FIRST),
            Self::BadPush => Some(error_code::BAD_PUSH),
            Self::Quota => Some(error_code::QUOTA),
            Self::TooLarge => Some(error_code::TOO_LARGE),
            Self::Empty => Some(error_code::EMPTY),
            Self::ReadOnly => Some(error_code::READ_ONLY),
            Self::SessionFrozen => Some(error_code::SESSION_FROZEN),
            Self::Frozen => Some(error_code::FROZEN),
            Self::BadComment => Some(error_code::BAD_COMMENT),
            Self::BadCommand => Some(error_code::BAD_COMMAND),
            Self::CommandKindConflict => Some(error_code::COMMAND_KIND_CONFLICT),
            Self::Unknown => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorHeader {
    pub code: String,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_id: Option<String>,
}

impl ErrorHeader {
    pub fn parsed_code(&self) -> ErrorCode {
        ErrorCode::parse(&self.code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_the_wire_layout() {
        let frame = encode(
            frame_type::PUSH,
            &serde_json::json!({"batchId": "b1"}),
            &[9, 8, 7],
        );
        assert_eq!(frame[0], frame_type::PUSH);
        let header = br#"{"batchId":"b1"}"#;
        assert_eq!(&frame[1..5], &(header.len() as u32).to_le_bytes());
        assert_eq!(&frame[5..5 + header.len()], header);
        assert_eq!(&frame[5 + header.len()..], &[9, 8, 7]);
    }

    #[test]
    fn round_trips_and_rejects_malformed() {
        let payload = vec![1u8; 1000];
        let frame = encode(frame_type::ROW, &serde_json::json!({"seq": 7}), &payload);
        let decoded = decode(&frame).unwrap();
        assert_eq!(decoded.kind, frame_type::ROW);
        assert_eq!(decoded.header["seq"], 7);
        assert_eq!(decoded.payload, payload);

        assert!(decode(&[]).is_none());
        assert!(decode(&[frame_type::HELLO]).is_none());
        let mut truncated = encode(frame_type::HELLO, &serde_json::json!({}), &[]);
        truncated[1..5].copy_from_slice(&9999u32.to_le_bytes());
        assert!(decode(&truncated).is_none());
        let arr = encode(frame_type::HELLO, &serde_json::json!([1]), &[]);
        assert!(decode(&arr).is_none());
        let fat = encode(
            frame_type::HELLO,
            &serde_json::json!({"pad": "x".repeat(MAX_HEADER_BYTES)}),
            &[],
        );
        assert!(decode(&fat).is_none());
    }

    #[test]
    fn typed_headers_parse_server_shapes() {
        let state: StateHeader = serde_json::from_value(serde_json::json!({
            "headSeq": 10, "seqFloor": 3, "checkpointSeq": 3,
            "checkpointSize": 160_000, "rowCount": 7, "rowBytes": 14_000
        }))
        .unwrap();
        assert_eq!(state.head_seq, 10);
        assert_eq!(state.checkpoint_seq, 3);
        assert_eq!(state.role, None);
        assert_eq!(state.frozen, None);

        let viewer_state: StateHeader = serde_json::from_value(serde_json::json!({
            "headSeq": 10, "seqFloor": 3, "checkpointSeq": 3,
            "checkpointSize": 160_000, "role": "viewer", "frozen": true
        }))
        .unwrap();
        assert_eq!(viewer_state.role.as_deref(), Some("viewer"));
        assert_eq!(viewer_state.frozen, Some(true));

        let ack: AckHeader =
            serde_json::from_value(serde_json::json!({"batchId": "b", "seq": 4})).unwrap();
        assert!(!ack.dup);

        let presence_legacy: PresenceInHeader =
            serde_json::from_value(serde_json::json!({"device": "d1", "at": 100})).unwrap();
        assert_eq!(presence_legacy.user_id, None);
        assert_eq!(presence_legacy.state, None);
        assert_eq!(presence_legacy.role, None);

        let presence_v2: PresenceInHeader = serde_json::from_value(serde_json::json!({
            "device": "d1", "at": 100, "userId": "u1", "state": "typing", "role": "driver"
        }))
        .unwrap();
        assert_eq!(presence_v2.user_id.as_deref(), Some("u1"));
        assert_eq!(presence_v2.state.as_deref(), Some("typing"));
        assert_eq!(presence_v2.role.as_deref(), Some("driver"));
    }

    #[test]
    fn comment_frames_parse_header_and_payload() {
        let comment = cielon_proto::SessionComment {
            seq: 4,
            rev_seq: None,
            id: "c-4".into(),
            chat_id: "chat-1".into(),
            author_user_id: "u1".into(),
            body: "hi @u2".into(),
            reply_to_message_id: None,
            mentions: vec!["u2".into()],
            created_at: 1000,
            edited_at: None,
            deleted_at: None,
            ..Default::default()
        };
        let event_payload = serde_json::to_vec(&serde_json::json!({
            "op": "add",
            "comment": comment,
        }))
        .unwrap();
        let event_frame = decode(&encode(
            frame_type::COMMENT_EVENT,
            &CommentEventHeader {
                op: "add".into(),
                seq: Some(4),
                id: Some("c-4".into()),
                client_id: Some("cid-1".into()),
            },
            &event_payload,
        ))
        .unwrap();
        let parsed_event = parse_comment_event(&event_frame).unwrap();
        assert_eq!(parsed_event.op, "add");
        assert_eq!(parsed_event.comment, comment);

        let sync_payload = serde_json::to_vec(&CommentsSyncPayload {
            comments: vec![comment.clone()],
            head_seq: 4,
        })
        .unwrap();
        let sync_frame = decode(&encode(
            frame_type::COMMENTS_SYNC,
            &CommentsSyncHeader {
                head_seq: 4,
                after_seq: Some(0),
                count: Some(1),
            },
            &sync_payload,
        ))
        .unwrap();
        let parsed_sync = parse_comments_sync(&sync_frame).unwrap();
        assert_eq!(parsed_sync.head_seq, 4);
        assert_eq!(parsed_sync.comments, vec![comment]);
    }

    #[test]
    fn driver_cmd_frames_parse_header_and_payload() {
        let header_frame = decode(&encode(
            frame_type::DRIVER_CMD,
            &DriverCmdHeader {
                command_id: "cmd-h".into(),
                command_kind: Some(cielon_proto::CommandAuthorKind::HumanOnly),
            },
            &[],
        ))
        .unwrap();
        assert_eq!(
            parse_driver_cmd(&header_frame),
            Some(DriverCmdHeader {
                command_id: "cmd-h".into(),
                command_kind: Some(cielon_proto::CommandAuthorKind::HumanOnly),
            })
        );

        let payload_frame = decode(&encode(
            frame_type::DRIVER_CMD,
            &serde_json::json!({}),
            br#"{"commandId":"cmd-p"}"#,
        ))
        .unwrap();
        assert_eq!(
            parse_driver_cmd(&payload_frame),
            Some(DriverCmdHeader {
                command_id: "cmd-p".into(),
                command_kind: None,
            })
        );

        let author = cielon_proto::CommandAuthor {
            command_id: "cmd-1".into(),
            author_user_id: "user-2".into(),
            role: cielon_proto::ShareRole::Driver,
            created_at: 1_700_000_000_000,
            command_kind: Some(cielon_proto::CommandAuthorKind::Run),
        };
        let b_header = decode(&encode(frame_type::DRIVER_CMD_BROADCAST, &author, &[])).unwrap();
        assert_eq!(parse_driver_cmd_broadcast(&b_header), Some(author.clone()));

        let b_payload = decode(&encode(
            frame_type::DRIVER_CMD_BROADCAST,
            &serde_json::json!({}),
            &serde_json::to_vec(&author).unwrap(),
        ))
        .unwrap();
        assert_eq!(parse_driver_cmd_broadcast(&b_payload), Some(author));
    }

    #[test]
    fn reaction_frames_parse_header_and_payload() {
        let reaction = cielon_proto::MessageReaction {
            seq: 2,
            rev_seq: Some(5),
            chat_id: "chat-1".into(),
            message_id: "m-1".into(),
            user_id: "u-2".into(),
            emoji: "👍".into(),
            created_at: 1_700_000_000_000,
            removed_at: None,
        };
        let event_payload = serde_json::to_vec(&serde_json::json!({
            "op": "add",
            "reaction": reaction,
        }))
        .unwrap();
        let event_frame = decode(&encode(
            frame_type::REACTION_EVENT,
            &ReactionEventHeader {
                op: "add".into(),
                seq: Some(2),
                rev_seq: Some(5),
                message_id: Some("m-1".into()),
                user_id: Some("u-2".into()),
                emoji: Some("👍".into()),
            },
            &event_payload,
        ))
        .unwrap();
        let parsed_event = parse_reaction_event(&event_frame).unwrap();
        assert_eq!(parsed_event.op, "add");
        assert_eq!(parsed_event.reaction, reaction);

        let sync_payload = serde_json::to_vec(&ReactionsSyncPayload {
            reactions: vec![reaction.clone()],
            head_seq: 5,
        })
        .unwrap();
        let sync_frame = decode(&encode(
            frame_type::REACTIONS_SYNC,
            &ReactionsSyncHeader {
                head_seq: 5,
                after_seq: Some(0),
                count: Some(1),
            },
            &sync_payload,
        ))
        .unwrap();
        let parsed_sync = parse_reactions_sync(&sync_frame).unwrap();
        assert_eq!(parsed_sync.head_seq, 5);
        assert_eq!(parsed_sync.reactions, vec![reaction]);
    }

    #[test]
    fn proposal_frames_parse_header_and_payload() {
        let proposal = cielon_proto::SessionProposal {
            seq: 1,
            rev_seq: Some(4),
            id: "prop-1".into(),
            chat_id: "chat-1".into(),
            author_user_id: "u-viewer".into(),
            title: "Use safe timeout".into(),
            rationale: "Avoid hang on slow proxy".into(),
            test_evidence: Some("npm test: 12 passed".into()),
            base_message_id: Some("m-2".into()),
            base_head_seq: Some(10),
            base_branch: Some("main".into()),
            changes: vec![cielon_proto::ProposalChange::Diff {
                id: "c1".into(),
                file_path: "src/http.ts".into(),
                hunk_header: Some("@@ -10,3 +10,4 @@".into()),
                diff_text: "+const timeoutMs = 5000;".into(),
                added: Some(1),
                removed: Some(0),
            }],
            status: cielon_proto::ProposalStatus::Open,
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_000_500,
            decided_at: None,
            decided_by_user_id: None,
            decision_note: None,
            applied_request_message_id: None,
            applied_result_message_id: None,
            applied_by_user_id: None,
            applied_at: None,
        };
        let event_payload = serde_json::to_vec(&serde_json::json!({
            "op": "created",
            "proposal": proposal,
            "currentRoomHeadSeq": 14,
        }))
        .unwrap();
        let event_frame = decode(&encode(
            frame_type::PROPOSAL_EVENT,
            &ProposalEventHeader {
                op: "created".into(),
                seq: Some(1),
                rev_seq: Some(4),
                id: Some("prop-1".into()),
                status: Some("open".into()),
                current_room_head_seq: Some(14),
            },
            &event_payload,
        ))
        .unwrap();
        let parsed_event = parse_proposal_event(&event_frame).unwrap();
        assert_eq!(parsed_event.op, "created");
        assert_eq!(parsed_event.current_room_head_seq, 14);
        assert_eq!(parsed_event.proposal, proposal);

        let sync_payload = serde_json::to_vec(&ProposalsSyncPayload {
            proposals: vec![proposal.clone()],
            head_seq: 4,
            current_room_head_seq: 15,
        })
        .unwrap();
        let sync_frame = decode(&encode(
            frame_type::PROPOSALS_SYNC,
            &ProposalsSyncHeader {
                head_seq: 4,
                current_room_head_seq: 15,
                after_seq: Some(0),
                count: Some(1),
            },
            &sync_payload,
        ))
        .unwrap();
        let parsed_sync = parse_proposals_sync(&sync_frame).unwrap();
        assert_eq!(parsed_sync.head_seq, 4);
        assert_eq!(parsed_sync.current_room_head_seq, 15);
        assert_eq!(parsed_sync.proposals, vec![proposal]);
    }

    #[test]
    fn control_grant_event_and_sync_frames_round_trip() {
        let grant = cielon_proto::ControlGrant {
            seq: 1,
            rev_seq: Some(4),
            id: "cgrant-1".into(),
            chat_id: "chat-1".into(),
            requester_user_id: "user-viewer".into(),
            scope: cielon_proto::ControlGrantScope::OneTurn,
            status: cielon_proto::ControlGrantStatus::Approved,
            reason: Some("Run unit tests".into()),
            created_at: 1000,
            updated_at: 2000,
            decided_at: Some(2000),
            decided_by_user_id: Some("user-owner".into()),
            decision_note: None,
            expires_at: None,
            max_turns: Some(1),
            used_turns: 0,
            consumed_command_id: None,
            revoked_at: None,
            revoked_by_user_id: None,
            expire_reason: None,
        };
        let payload = serde_json::to_vec(&grant).unwrap();
        let decoded = decode(&encode(
            frame_type::CONTROL_GRANT_EVENT,
            &serde_json::json!({ "id": "cgrant-1", "seq": 1, "revSeq": 4, "status": "approved" }),
            &payload,
        ))
        .unwrap();
        assert_eq!(decoded.kind, frame_type::CONTROL_GRANT_EVENT);
        assert_eq!(parse_control_grant_event(&decoded).unwrap(), grant);

        let sync_payload = serde_json::to_vec(&vec![grant.clone()]).unwrap();
        let decoded_sync = decode(&encode(
            frame_type::CONTROL_GRANTS_SYNC,
            &serde_json::json!({
                "headSeq": 4,
                "afterSeq": 0,
                "count": 1,
                "supportsControlGrants": true,
                "ownerDrivenReason": "antigravity_consumer_oauth"
            }),
            &sync_payload,
        ))
        .unwrap();
        assert_eq!(decoded_sync.kind, frame_type::CONTROL_GRANTS_SYNC);
        let parsed_sync = parse_control_grants_sync(&decoded_sync).unwrap();
        assert_eq!(parsed_sync.head_seq, 4);
        assert_eq!(parsed_sync.supports_control_grants, Some(true));
        assert_eq!(
            parsed_sync.owner_driven_reason.as_deref(),
            Some("antigravity_consumer_oauth")
        );
        assert_eq!(parsed_sync.grants, vec![grant]);
    }

    #[test]
    fn relay_frame_classification_matches_edge_relay_frame_types() {
        for kind in 0x01u8..=0x20u8 {
            let expected = matches!(
                kind,
                frame_type::RELAY
                    | frame_type::ANNOUNCE
                    | frame_type::SYNC_REQ
                    | frame_type::SYNC_DATA
                    | frame_type::ENQUEUE
                    | frame_type::QUEUED
                    | frame_type::QUEUE_REQ
                    | frame_type::QUEUE_DONE
                    | frame_type::DELIVERED
                    | frame_type::LEGACY_PEER
            );
            assert_eq!(is_relay_frame(kind), expected, "opcode 0x{kind:02x}");
        }
    }

    #[test]
    fn error_header_recognizes_typed_codes_and_metadata() {
        let feat: ErrorHeader = serde_json::from_value(serde_json::json!({
            "code": "feature_disabled",
            "feature": "driving",
            "message": "Driving is disabled by feature flag.",
            "batchId": "b-1"
        }))
        .unwrap();
        assert_eq!(feat.parsed_code(), ErrorCode::FeatureDisabled);
        assert_eq!(feat.feature.as_deref(), Some("driving"));
        assert_eq!(feat.batch_id.as_deref(), Some("b-1"));

        let tos: ErrorHeader = serde_json::from_value(serde_json::json!({
            "code": "provider_tos_owner_only",
            "reason": "antigravity_consumer_oauth",
            "message": "Owner only.",
            "commandId": "cmd-9"
        }))
        .unwrap();
        assert_eq!(tos.parsed_code(), ErrorCode::ProviderTosOwnerOnly);
        assert_eq!(tos.reason.as_deref(), Some("antigravity_consumer_oauth"));
        assert_eq!(tos.command_id.as_deref(), Some("cmd-9"));

        assert_eq!(ErrorCode::parse("forbidden"), ErrorCode::Forbidden);
        assert_eq!(ErrorCode::parse("invalid"), ErrorCode::Invalid);
        assert_eq!(ErrorCode::parse("future_unknown_code"), ErrorCode::Unknown);
    }
}
