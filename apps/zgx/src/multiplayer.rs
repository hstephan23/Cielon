use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Shared, Value};

use crate::auth::{set_up, setup_incomplete, text};
use crate::engine::{self, rpc::Rpc, rpc::Watch};

const MAX_SETUP_RETRIES: u32 = 4;

fn default_host_kind() -> String {
    "local".to_string()
}

fn default_org_role() -> String {
    "none".to_string()
}

fn default_role() -> String {
    "viewer".to_string()
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShareMember {
    #[serde(default)]
    pub user_id: String,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default)]
    pub invited_by: Option<String>,
    #[serde(default)]
    pub created_at: Json,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShareSummary {
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub root_chat_id: Option<String>,
    #[serde(default)]
    pub org_id: String,
    #[serde(default)]
    pub owner_user_id: String,
    #[serde(default)]
    pub host_device_id: Option<String>,
    #[serde(default = "default_host_kind")]
    pub host_kind: String,
    #[serde(default)]
    pub space_id: Option<String>,
    #[serde(default)]
    pub repo_id: Option<String>,
    #[serde(default)]
    pub github_repo: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default = "default_org_role")]
    pub org_role: String,
    #[serde(default)]
    pub local_terminal_opt_in: bool,
    #[serde(default)]
    pub local_write_opt_in: bool,
    #[serde(default)]
    pub owner_only_approvals: bool,
    #[serde(default)]
    pub frozen: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub acl_version: i64,
    #[serde(default)]
    pub updated_at: Json,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default)]
    pub members: Vec<ShareMember>,
    #[serde(default)]
    pub supports_control_grants: bool,
    #[serde(default, alias = "owner_driven_reason")]
    pub owner_driven_reason: Option<String>,
}

fn share_updated_ms(value: &Json) -> i64 {
    if let Some(n) = value.as_i64() {
        return if n <= 0 {
            0
        } else if n >= 100_000_000_000 {
            n
        } else {
            n.saturating_mul(1000)
        };
    }
    if let Some(n) = value.as_f64() {
        if !n.is_finite() || n <= 0.0 {
            return 0;
        }
        return if n >= 100_000_000_000.0 {
            n.floor() as i64
        } else {
            (n * 1000.0).floor() as i64
        };
    }
    if let Some(s) = value.as_str() {
        if let Some(secs) = crate::sessions::unix_seconds(s) {
            return secs.saturating_mul(1000);
        }
        if let Ok(n) = s.trim().parse::<f64>()
            && n.is_finite()
            && n > 0.0
        {
            return if n >= 100_000_000_000.0 {
                n.floor() as i64
            } else {
                (n * 1000.0).floor() as i64
            };
        }
    }
    0
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PresenceMember {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub updated_at: Json,
    #[serde(default)]
    pub viewport: Option<Json>,
    #[serde(default)]
    pub pointer: Option<Json>,
    #[serde(default, alias = "open_door")]
    pub open_door: Option<bool>,
    #[serde(default, alias = "typing_draft")]
    pub typing_draft: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChatComment {
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub rev_seq: Option<i64>,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub author_user_id: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub reply_to_message_id: Option<String>,
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default)]
    pub created_at: Json,
    #[serde(default)]
    pub edited_at: Json,
    #[serde(default)]
    pub deleted_at: Json,
    #[serde(default)]
    pub anchor: Option<Json>,
    #[serde(default)]
    pub resolved_at: Json,
    #[serde(default)]
    pub resolved_by_user_id: Option<String>,
    #[serde(default)]
    pub reopened_at: Json,
    #[serde(default)]
    pub reopened_by_user_id: Option<String>,
    #[serde(default)]
    pub reviewed_request_message_id: Option<String>,
    #[serde(default)]
    pub reviewed_result_message_id: Option<String>,
    #[serde(default)]
    pub reviewed_by_user_id: Option<String>,
    #[serde(default)]
    pub reviewed_at: Json,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChatReaction {
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub rev_seq: Option<i64>,
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub message_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub emoji: String,
    #[serde(default)]
    pub created_at: Json,
    #[serde(default)]
    pub removed_at: Json,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChatProposalChange {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub hunk_header: Option<String>,
    #[serde(default)]
    pub diff_text: Option<String>,
    #[serde(default)]
    pub added: Option<u64>,
    #[serde(default)]
    pub removed: Option<u64>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChatProposal {
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub rev_seq: Option<i64>,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub author_user_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub test_evidence: Option<String>,
    #[serde(default)]
    pub base_message_id: Option<String>,
    #[serde(default)]
    pub base_head_seq: Option<u64>,
    #[serde(default)]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub changes: Vec<ChatProposalChange>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub created_at: Json,
    #[serde(default)]
    pub updated_at: Json,
    #[serde(default)]
    pub decided_at: Json,
    #[serde(default)]
    pub decided_by_user_id: Option<String>,
    #[serde(default)]
    pub decision_note: Option<String>,
    #[serde(default)]
    pub applied_request_message_id: Option<String>,
    #[serde(default)]
    pub applied_result_message_id: Option<String>,
    #[serde(default)]
    pub applied_by_user_id: Option<String>,
    #[serde(default)]
    pub applied_at: Json,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChatControlGrant {
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub rev_seq: Option<i64>,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub requester_user_id: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub created_at: Json,
    #[serde(default)]
    pub updated_at: Json,
    #[serde(default)]
    pub decided_at: Json,
    #[serde(default)]
    pub decided_by_user_id: Option<String>,
    #[serde(default)]
    pub decision_note: Option<String>,
    #[serde(default)]
    pub expires_at: Json,
    #[serde(default)]
    pub max_turns: Option<u64>,
    #[serde(default)]
    pub used_turns: u64,
    #[serde(default)]
    pub consumed_command_id: Option<String>,
    #[serde(default)]
    pub revoked_at: Json,
    #[serde(default)]
    pub revoked_by_user_id: Option<String>,
    #[serde(default)]
    pub expire_reason: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OrgNotificationItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub recipient_user_id: String,
    #[serde(default)]
    pub actor_user_id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub payload: Json,
    #[serde(default)]
    pub created_at: Json,
    #[serde(default)]
    pub read_at: Json,
}

impl OrgNotificationItem {
    fn is_read(&self) -> bool {
        match &self.read_at {
            Json::Null => false,
            Json::Bool(b) => *b,
            Json::String(s) => !s.is_empty(),
            _ => true,
        }
    }

    fn created_at_ms(&self) -> i64 {
        self.created_at.as_i64().unwrap_or(0)
    }

    fn payload_org_id(&self) -> Option<&str> {
        self.payload
            .get("orgId")
            .or_else(|| self.payload.get("org_id"))
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChatVisitItem {
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub last_visited_at: i64,
    #[serde(default)]
    pub last_message_id: Option<String>,
    #[serde(default)]
    pub last_comment_seq: u64,
    #[serde(default)]
    pub last_reaction_seq: u64,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct InboxCursor {
    #[serde(default)]
    before_created_at: i64,
    #[serde(default)]
    before_id: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct InboxPage {
    #[serde(default)]
    notifications: Vec<OrgNotificationItem>,
    #[serde(default)]
    unread_count: u64,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    next_cursor: Option<InboxCursor>,
}

fn merge_chat_visit(existing: &mut ChatVisitItem, incoming: ChatVisitItem) {
    let regressed = incoming.last_comment_seq < existing.last_comment_seq
        || incoming.last_reaction_seq < existing.last_reaction_seq;
    let strictly_newer = incoming.last_visited_at > existing.last_visited_at
        || (incoming.last_visited_at == existing.last_visited_at
            && (incoming.last_comment_seq > existing.last_comment_seq
                || incoming.last_reaction_seq > existing.last_reaction_seq));
    existing.last_visited_at = existing.last_visited_at.max(incoming.last_visited_at);
    existing.last_comment_seq = existing.last_comment_seq.max(incoming.last_comment_seq);
    existing.last_reaction_seq = existing.last_reaction_seq.max(incoming.last_reaction_seq);
    existing.updated_at = existing.updated_at.max(incoming.updated_at);
    if existing.user_id.is_empty() && !incoming.user_id.is_empty() {
        existing.user_id = incoming.user_id;
    }
    if incoming.last_message_id.is_some()
        && !regressed
        && (strictly_newer || existing.last_message_id.is_none())
    {
        existing.last_message_id = incoming.last_message_id;
    }
}

impl ChatReaction {
    fn watermark(&self) -> i64 {
        self.rev_seq.unwrap_or(self.seq)
    }

    fn key(&self) -> (String, String, String) {
        (
            self.message_id.clone(),
            self.user_id.clone(),
            self.emoji.clone(),
        )
    }

    fn is_removed(&self) -> bool {
        match &self.removed_at {
            Json::Null => false,
            Json::Bool(b) => *b,
            Json::String(s) => !s.is_empty(),
            _ => true,
        }
    }
}

fn merge_chat_reaction(
    existing: Option<&ChatReaction>,
    incoming: ChatReaction,
) -> Option<ChatReaction> {
    if let Some(existing) = existing {
        let incoming_wm = incoming.watermark();
        let existing_wm = existing.watermark();
        if incoming_wm < existing_wm {
            return None;
        }
        if incoming_wm == existing_wm {
            if existing.is_removed() && !incoming.is_removed() {
                return None;
            }
            if existing == &incoming {
                return None;
            }
        }
    }
    Some(incoming)
}

impl ChatProposal {
    fn watermark(&self) -> i64 {
        self.rev_seq.unwrap_or(self.seq)
    }
}

fn merge_chat_proposal(
    existing: Option<&ChatProposal>,
    incoming: ChatProposal,
) -> Option<ChatProposal> {
    if let Some(existing) = existing {
        let incoming_wm = incoming.watermark();
        let existing_wm = existing.watermark();
        if incoming_wm < existing_wm {
            return None;
        }
        if incoming_wm == existing_wm {
            if existing.status == "applied" && incoming.status != "applied" {
                return None;
            }
            if existing == &incoming {
                return None;
            }
        }
    }
    Some(incoming)
}

impl ChatControlGrant {
    fn watermark(&self) -> i64 {
        self.rev_seq.unwrap_or(self.seq)
    }

    fn is_terminal(&self) -> bool {
        matches!(self.status.as_str(), "declined" | "revoked" | "expired")
    }

    fn expires_at_ms(&self) -> Option<i64> {
        match &self.expires_at {
            Json::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
            Json::String(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        }
    }

    fn is_active_at(&self, now_ms: i64) -> bool {
        if self.status != "approved" {
            return false;
        }
        if let Some(exp) = self.expires_at_ms()
            && exp <= now_ms
        {
            return false;
        }
        if let Some(max_turns) = self.max_turns
            && self.used_turns >= max_turns
        {
            return false;
        }
        true
    }
}

fn merge_chat_control_grant(
    existing: Option<&ChatControlGrant>,
    incoming: ChatControlGrant,
) -> Option<ChatControlGrant> {
    if let Some(existing) = existing {
        let incoming_wm = incoming.watermark();
        let existing_wm = existing.watermark();
        if incoming_wm < existing_wm {
            return None;
        }
        if incoming_wm == existing_wm {
            if existing.is_terminal() && !incoming.is_terminal() {
                return None;
            }
            if existing == &incoming {
                return None;
            }
        }
    }
    Some(incoming)
}

impl ChatComment {
    fn watermark(&self) -> i64 {
        self.rev_seq.unwrap_or(self.seq)
    }

    fn is_deleted(&self) -> bool {
        match &self.deleted_at {
            Json::Null => false,
            Json::Bool(b) => *b,
            Json::String(s) => !s.is_empty(),
            _ => true,
        }
    }
}

fn merge_chat_comment(existing: Option<&ChatComment>, incoming: ChatComment) -> Option<ChatComment> {
    if let Some(existing) = existing {
        let incoming_wm = incoming.watermark();
        let existing_wm = existing.watermark();
        if incoming_wm < existing_wm {
            return None;
        }
        if incoming_wm == existing_wm {
            if existing.is_deleted() && !incoming.is_deleted() {
                return None;
            }
            if existing == &incoming {
                return None;
            }
        }
    }
    Some(incoming)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ShareVersionState {
    max_acl_version: i64,
    removed: bool,
    last_non_owner: bool,
}

const MAX_PANE_PRESENCE: usize = 6;

struct PanePresenceSlot {
    watch: Option<Watch>,
    members: Vec<PresenceMember>,
    state: &'static str,
    error: Option<String>,
}

impl Default for PanePresenceSlot {
    fn default() -> Self {
        Self {
            watch: None,
            members: Vec::new(),
            state: "loading",
            error: None,
        }
    }
}

struct Multiplayer {
    installed: Cell<bool>,
    epoch: Cell<u64>,
    org_id: RefCell<Option<String>>,
    shares: RefCell<HashMap<String, ShareSummary>>,
    share_versions: RefCell<HashMap<String, ShareVersionState>>,
    removed_share_reasons: RefCell<HashMap<String, String>>,
    shares_order: RefCell<Vec<String>>,
    shares_state: RefCell<&'static str>,
    shares_error: RefCell<Option<String>>,
    shares_retries: Cell<u32>,
    active_chat: RefCell<Option<String>>,
    watching_chat: RefCell<Option<String>>,
    active_retries: Cell<u32>,
    presence: RefCell<Vec<PresenceMember>>,
    presence_state: RefCell<&'static str>,
    presence_error: RefCell<Option<String>>,
    pane_presence_order: RefCell<Vec<String>>,
    pane_presence: RefCell<HashMap<String, PanePresenceSlot>>,
    comments: RefCell<Vec<ChatComment>>,
    comments_state: RefCell<&'static str>,
    comments_error: RefCell<Option<String>>,
    reactions: RefCell<Vec<ChatReaction>>,
    reactions_state: RefCell<&'static str>,
    reactions_error: RefCell<Option<String>>,
    proposals: RefCell<Vec<ChatProposal>>,
    proposals_room_head_seq: Cell<u64>,
    proposals_state: RefCell<&'static str>,
    proposals_error: RefCell<Option<String>>,
    control_grants: RefCell<Vec<ChatControlGrant>>,
    control_grants_active: RefCell<Option<ChatControlGrant>>,
    control_grants_supports: Cell<bool>,
    control_grants_state: RefCell<&'static str>,
    control_grants_error: RefCell<Option<String>>,
    inbox_notifications: RefCell<Vec<OrgNotificationItem>>,
    inbox_unread_count: Cell<u64>,
    inbox_visits: RefCell<Vec<ChatVisitItem>>,
    inbox_sync_seq: Cell<u64>,
    inbox_last_sync: RefCell<Option<Json>>,
    inbox_state: RefCell<&'static str>,
    inbox_error: RefCell<Option<String>>,
    inbox_retries: Cell<u32>,
    shares_watch: RefCell<Option<Watch>>,
    inbox_watch: RefCell<Option<Watch>>,
    presence_watch: RefCell<Option<Watch>>,
    comments_watch: RefCell<Option<Watch>>,
    reactions_watch: RefCell<Option<Watch>>,
    proposals_watch: RefCell<Option<Watch>>,
    control_grants_watch: RefCell<Option<Watch>>,
    shares_shared: RefCell<Vec<(u64, Shared)>>,
    inbox_shared: RefCell<Vec<(u64, Shared)>>,
    visits_shared: RefCell<Vec<(u64, Shared)>>,
    presence_shared: RefCell<Vec<(u64, Shared)>>,
    pane_presence_shared: RefCell<Vec<(u64, Shared)>>,
    comments_shared: RefCell<Vec<(u64, Shared)>>,
    reactions_shared: RefCell<Vec<(u64, Shared)>>,
    proposals_shared: RefCell<Vec<(u64, Shared)>>,
    control_grants_shared: RefCell<Vec<(u64, Shared)>>,
    runtimes: RefCell<Vec<(u64, zgx::reactive::Runtime)>>,
    next_window: Cell<u64>,
}

impl Default for Multiplayer {
    fn default() -> Self {
        Self {
            installed: Cell::new(false),
            epoch: Cell::new(0),
            org_id: RefCell::new(None),
            shares: RefCell::new(HashMap::new()),
            share_versions: RefCell::new(HashMap::new()),
            removed_share_reasons: RefCell::new(HashMap::new()),
            shares_order: RefCell::new(Vec::new()),
            shares_state: RefCell::new("idle"),
            shares_error: RefCell::new(None),
            shares_retries: Cell::new(0),
            active_chat: RefCell::new(None),
            watching_chat: RefCell::new(None),
            active_retries: Cell::new(0),
            presence: RefCell::new(Vec::new()),
            presence_state: RefCell::new("idle"),
            presence_error: RefCell::new(None),
            pane_presence_order: RefCell::new(Vec::new()),
            pane_presence: RefCell::new(HashMap::new()),
            comments: RefCell::new(Vec::new()),
            comments_state: RefCell::new("idle"),
            comments_error: RefCell::new(None),
            reactions: RefCell::new(Vec::new()),
            reactions_state: RefCell::new("idle"),
            reactions_error: RefCell::new(None),
            proposals: RefCell::new(Vec::new()),
            proposals_room_head_seq: Cell::new(0),
            proposals_state: RefCell::new("idle"),
            proposals_error: RefCell::new(None),
            control_grants: RefCell::new(Vec::new()),
            control_grants_active: RefCell::new(None),
            control_grants_supports: Cell::new(false),
            control_grants_state: RefCell::new("idle"),
            control_grants_error: RefCell::new(None),
            inbox_notifications: RefCell::new(Vec::new()),
            inbox_unread_count: Cell::new(0),
            inbox_visits: RefCell::new(Vec::new()),
            inbox_sync_seq: Cell::new(0),
            inbox_last_sync: RefCell::new(None),
            inbox_state: RefCell::new("idle"),
            inbox_error: RefCell::new(None),
            inbox_retries: Cell::new(0),
            shares_watch: RefCell::new(None),
            inbox_watch: RefCell::new(None),
            presence_watch: RefCell::new(None),
            comments_watch: RefCell::new(None),
            reactions_watch: RefCell::new(None),
            proposals_watch: RefCell::new(None),
            control_grants_watch: RefCell::new(None),
            shares_shared: RefCell::new(Vec::new()),
            inbox_shared: RefCell::new(Vec::new()),
            visits_shared: RefCell::new(Vec::new()),
            presence_shared: RefCell::new(Vec::new()),
            pane_presence_shared: RefCell::new(Vec::new()),
            comments_shared: RefCell::new(Vec::new()),
            reactions_shared: RefCell::new(Vec::new()),
            proposals_shared: RefCell::new(Vec::new()),
            control_grants_shared: RefCell::new(Vec::new()),
            runtimes: RefCell::new(Vec::new()),
            next_window: Cell::new(0),
        }
    }
}

thread_local! {
    static MULTIPLAYER: Rc<Multiplayer> = Rc::new(Multiplayer::default());
}

fn opt_str(v: &Option<String>) -> Value {
    v.as_deref().filter(|s| !s.is_empty()).map_or(Value::Nil, Value::from)
}

fn json_scalar(v: &Json) -> Value {
    match v {
        Json::Null => Value::Nil,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => n.as_f64().map(Value::from).unwrap_or(Value::Nil),
        Json::String(s) => Value::from(s.as_str()),
        _ => crate::plugins::json_value(v),
    }
}

fn extract_array<'a>(item: &'a Json, keys: &[&str]) -> Option<&'a Vec<Json>> {
    if let Some(arr) = item.as_array() {
        return Some(arr);
    }
    for key in keys {
        if let Some(arr) = item.get(*key).and_then(Json::as_array) {
            return Some(arr);
        }
    }
    None
}

fn str_field(args: &Value, snake: &str, camel: &str) -> Option<String> {
    args.field(snake)
        .or_else(|| args.field(camel))
        .map(text)
        .filter(|s| !s.trim().is_empty())
}

fn raw_str_field(args: &Value, snake: &str, camel: &str) -> Option<String> {
    args.field(snake)
        .or_else(|| args.field(camel))
        .and_then(|v| match v {
            Value::Str(s) => Some(s.trim().to_string()),
            _ => None,
        })
}

fn bool_field(args: &Value, snake: &str, camel: &str) -> Option<bool> {
    args.field(snake)
        .or_else(|| args.field(camel))
        .and_then(|v| match v {
            Value::Bool(b) => Some(*b),
            _ => None,
        })
}

fn string_list_field(args: &Value, snake: &str, camel: &str) -> Option<Vec<String>> {
    let list = args.field(snake).or_else(|| args.field(camel))?;
    match list {
        Value::List(items) => {
            let values: Vec<String> = items
                .iter()
                .map(text)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            Some(values)
        }
        _ => None,
    }
}

fn member_value(member: &ShareMember) -> Value {
    Value::record([
        ("user_id", Value::from(member.user_id.as_str())),
        ("role", Value::from(member.role.as_str())),
        ("invited_by", opt_str(&member.invited_by)),
        ("created_at", json_scalar(&member.created_at)),
    ])
}

pub(crate) fn share_value(share: &ShareSummary) -> Value {
    let members: Vec<Value> = share.members.iter().map(member_value).collect();
    Value::record([
        ("chat_id", Value::from(share.chat_id.as_str())),
        ("root_chat_id", opt_str(&share.root_chat_id)),
        ("org_id", Value::from(share.org_id.as_str())),
        ("owner_user_id", Value::from(share.owner_user_id.as_str())),
        ("host_device_id", opt_str(&share.host_device_id)),
        ("host_kind", Value::from(share.host_kind.as_str())),
        ("space_id", opt_str(&share.space_id)),
        ("repo_id", opt_str(&share.repo_id)),
        ("github_repo", opt_str(&share.github_repo)),
        ("branch", opt_str(&share.branch)),
        ("title", opt_str(&share.title)),
        ("org_role", Value::from(share.org_role.as_str())),
        ("local_terminal_opt_in", Value::Bool(share.local_terminal_opt_in)),
        ("local_write_opt_in", Value::Bool(share.local_write_opt_in)),
        ("owner_only_approvals", Value::Bool(share.owner_only_approvals)),
        ("frozen", Value::Bool(share.frozen)),
        ("archived", Value::Bool(share.archived)),
        ("acl_version", Value::from(share.acl_version as f64)),
        ("updated_at", json_scalar(&share.updated_at)),
        ("role", Value::from(share.role.as_str())),
        ("members", Value::List(members.into())),
        ("supports_control_grants", Value::Bool(share.supports_control_grants)),
        ("owner_driven_reason", opt_str(&share.owner_driven_reason)),
    ])
}

fn presence_viewport_value(val: Option<&Json>) -> Value {
    let Some(obj) = val.and_then(Json::as_object) else {
        return Value::Nil;
    };
    let get_str = |a: &str, b: &str| {
        obj.get(a)
            .or_else(|| obj.get(b))
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .map_or(Value::Nil, Value::from)
    };
    let get_num = |a: &str, b: &str| {
        obj.get(a)
            .or_else(|| obj.get(b))
            .and_then(Json::as_f64)
            .filter(|n| n.is_finite())
            .map_or(Value::Nil, Value::from)
    };
    let kind = obj.get("kind").and_then(Json::as_str).unwrap_or_default();
    if kind.is_empty() {
        return Value::Nil;
    }
    Value::record([
        ("kind", Value::from(kind)),
        ("message_id", get_str("messageId", "message_id")),
        ("artifact_id", get_str("artifactId", "artifact_id")),
        ("file_path", get_str("filePath", "file_path")),
        ("preview_id", get_str("previewId", "preview_id")),
        ("preview_path", get_str("previewPath", "preview_path")),
        ("hunk_header", get_str("hunkHeader", "hunk_header")),
        ("line", get_num("line", "line")),
        ("revision", get_str("revision", "revision")),
        ("seq", get_num("seq", "seq")),
        ("updated_at", get_num("updatedAt", "updated_at")),
    ])
}

fn presence_pointer_value(val: Option<&Json>) -> Value {
    let Some(obj) = val.and_then(Json::as_object) else {
        return Value::Nil;
    };
    let kind = obj.get("kind").and_then(Json::as_str).unwrap_or_default();
    let target_id = obj
        .get("targetId")
        .or_else(|| obj.get("target_id"))
        .and_then(Json::as_str)
        .unwrap_or_default();
    let (Some(x), Some(y)) = (
        obj.get("x").and_then(Json::as_f64).filter(|n| n.is_finite()),
        obj.get("y").and_then(Json::as_f64).filter(|n| n.is_finite()),
    ) else {
        return Value::Nil;
    };
    if kind.is_empty() || target_id.is_empty() {
        return Value::Nil;
    }
    let expires_at = obj
        .get("expiresAt")
        .or_else(|| obj.get("expires_at"))
        .and_then(Json::as_f64)
        .filter(|n| n.is_finite())
        .unwrap_or(0.0);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0);
    if expires_at <= 0.0 || expires_at <= now_ms {
        return Value::Nil;
    }
    let get_str = |a: &str, b: &str| {
        obj.get(a)
            .or_else(|| obj.get(b))
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .map_or(Value::Nil, Value::from)
    };
    let rect = obj
        .get("rect")
        .and_then(Json::as_object)
        .and_then(|r| {
            let rx = r.get("x").and_then(Json::as_f64).filter(|n| n.is_finite())?;
            let ry = r.get("y").and_then(Json::as_f64).filter(|n| n.is_finite())?;
            let rw = r.get("w").and_then(Json::as_f64).filter(|n| n.is_finite())?;
            let rh = r.get("h").and_then(Json::as_f64).filter(|n| n.is_finite())?;
            Some(Value::record([
                ("x", Value::from(rx)),
                ("y", Value::from(ry)),
                ("w", Value::from(rw)),
                ("h", Value::from(rh)),
            ]))
        })
        .unwrap_or(Value::Nil);
    let seq = obj
        .get("seq")
        .and_then(Json::as_f64)
        .filter(|n| n.is_finite())
        .unwrap_or(0.0);
    Value::record([
        ("kind", Value::from(kind)),
        ("target_id", Value::from(target_id)),
        ("subtarget", get_str("subtarget", "subtarget")),
        ("revision", get_str("revision", "revision")),
        ("x", Value::from(x)),
        ("y", Value::from(y)),
        ("rect", rect),
        ("label", get_str("label", "label")),
        ("seq", Value::from(seq)),
        ("expires_at", Value::from(expires_at)),
    ])
}

fn viewport_to_json(val: &Value) -> Option<Json> {
    if matches!(val, Value::Bool(false)) {
        return Some(Json::Null);
    }
    let kind = str_field(val, "kind", "kind")?;
    let mut obj = serde_json::Map::new();
    obj.insert("kind".into(), Json::String(kind));
    for (snake, camel) in [
        ("message_id", "messageId"),
        ("artifact_id", "artifactId"),
        ("file_path", "filePath"),
        ("preview_id", "previewId"),
        ("preview_path", "previewPath"),
        ("hunk_header", "hunkHeader"),
        ("revision", "revision"),
    ] {
        if let Some(s) = str_field(val, snake, camel) {
            obj.insert(camel.into(), Json::String(s));
        }
    }
    if let Some(line) = num_field(val, "line", "line")
        && line >= 1.0
    {
        obj.insert("line".into(), json!(line as u64));
    }
    if let Some(seq) = num_field(val, "seq", "seq")
        && seq >= 0.0
    {
        obj.insert("seq".into(), json!(seq as u64));
    }
    if let Some(updated_at) = num_field(val, "updated_at", "updatedAt") {
        obj.insert("updatedAt".into(), json!(updated_at as i64));
    }
    Some(Json::Object(obj))
}

fn pointer_to_json(val: &Value) -> Option<Json> {
    if matches!(val, Value::Bool(false)) {
        return Some(Json::Null);
    }
    let kind = str_field(val, "kind", "kind")?;
    let target_id = str_field(val, "target_id", "targetId")?;
    let x = num_field(val, "x", "x")?;
    let y = num_field(val, "y", "y")?;
    let mut obj = serde_json::Map::new();
    obj.insert("kind".into(), Json::String(kind));
    obj.insert("targetId".into(), Json::String(target_id));
    obj.insert("x".into(), json!(x));
    obj.insert("y".into(), json!(y));
    for (snake, camel) in [
        ("subtarget", "subtarget"),
        ("revision", "revision"),
        ("label", "label"),
    ] {
        if let Some(s) = str_field(val, snake, camel) {
            obj.insert(camel.into(), Json::String(s));
        }
    }
    if let Some(rect) = val.field("rect")
        && let (Some(rx), Some(ry), Some(rw), Some(rh)) = (
            num_field(rect, "x", "x"),
            num_field(rect, "y", "y"),
            num_field(rect, "w", "w"),
            num_field(rect, "h", "h"),
        )
    {
        obj.insert("rect".into(), json!({ "x": rx, "y": ry, "w": rw, "h": rh }));
    }
    if let Some(seq) = num_field(val, "seq", "seq")
        && seq >= 0.0
    {
        obj.insert("seq".into(), json!(seq as u64));
    }
    if let Some(ttl_ms) = num_field(val, "ttl_ms", "ttlMs")
        && ttl_ms > 0.0
    {
        obj.insert("ttlMs".into(), json!(ttl_ms as i64));
    }
    if let Some(exp) = num_field(val, "expires_at", "expiresAt")
        && exp > 0.0
    {
        obj.insert("expiresAt".into(), json!(exp as i64));
    }
    Some(Json::Object(obj))
}

fn presence_value(member: &PresenceMember) -> Value {
    Value::record([
        ("user_id", Value::from(member.user_id.as_str())),
        ("device_id", opt_str(&member.device_id)),
        ("state", Value::from(member.state.as_str())),
        ("role", opt_str(&member.role)),
        ("updated_at", json_scalar(&member.updated_at)),
        ("viewport", presence_viewport_value(member.viewport.as_ref())),
        ("pointer", presence_pointer_value(member.pointer.as_ref())),
        (
            "open_door",
            if member.open_door == Some(true) {
                Value::Bool(true)
            } else {
                Value::Nil
            },
        ),
        (
            "typing_draft",
            if member.state == "typing" {
                opt_str(&member.typing_draft)
            } else {
                Value::Nil
            },
        ),
    ])
}

fn num_field(args: &Value, snake: &str, camel: &str) -> Option<f64> {
    args.field(snake)
        .or_else(|| args.field(camel))
        .and_then(|v| match v {
            Value::Num(n) if n.is_finite() => Some(*n),
            _ => None,
        })
}

fn anchor_to_json(val: &Value) -> Option<Json> {
    let kind = str_field(val, "kind", "kind")?;
    let mut obj = serde_json::Map::new();
    obj.insert("kind".into(), Json::String(kind.clone()));
    let opt_str_fields: &[(&str, &str)] = match kind.as_str() {
        "message" => &[
            ("message_id", "messageId"),
            ("excerpt", "excerpt"),
            ("revision", "revision"),
        ],
        "code" => &[
            ("file_path", "filePath"),
            ("revision", "revision"),
            ("excerpt", "excerpt"),
        ],
        "diff" => &[
            ("file_path", "filePath"),
            ("side", "side"),
            ("hunk_header", "hunkHeader"),
            ("revision", "revision"),
            ("excerpt", "excerpt"),
        ],
        "preview" => &[
            ("preview_id", "previewId"),
            ("url", "url"),
            ("selector", "selector"),
            ("label", "label"),
            ("excerpt", "excerpt"),
            ("revision", "revision"),
        ],
        _ => return None,
    };
    for &(snake, camel) in opt_str_fields {
        if let Some(s) = str_field(val, snake, camel) {
            obj.insert(camel.into(), Json::String(s));
        }
    }
    match kind.as_str() {
        "message" => {
            if let Some(n) = num_field(val, "start_offset", "startOffset") {
                obj.insert("startOffset".into(), json!(n.max(0.0) as u64));
            }
            if let Some(n) = num_field(val, "end_offset", "endOffset") {
                obj.insert("endOffset".into(), json!(n.max(0.0) as u64));
            }
        }
        "code" | "diff" => {
            if let Some(n) = num_field(val, "start_line", "startLine") {
                obj.insert("startLine".into(), json!(n.max(1.0) as u64));
            }
            if let Some(n) = num_field(val, "end_line", "endLine") {
                obj.insert("endLine".into(), json!(n.max(1.0) as u64));
            }
        }
        "preview" => {
            if let Some(x) = num_field(val, "x", "x") {
                obj.insert("x".into(), json!(x));
            }
            if let Some(y) = num_field(val, "y", "y") {
                obj.insert("y".into(), json!(y));
            }
        }
        _ => {}
    }
    Some(Json::Object(obj))
}

fn anchor_value(anchor: &Option<Json>) -> Value {
    let Some(Json::Object(map)) = anchor else {
        return Value::Nil;
    };
    let get_str = |camel: &str, snake: &str| {
        map.get(camel)
            .or_else(|| map.get(snake))
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .map(Value::from)
            .unwrap_or(Value::Nil)
    };
    let get_num = |camel: &str, snake: &str| {
        map.get(camel)
            .or_else(|| map.get(snake))
            .and_then(Json::as_f64)
            .map(Value::from)
            .unwrap_or(Value::Nil)
    };
    let kind = get_str("kind", "kind");
    if matches!(kind, Value::Nil) {
        return Value::Nil;
    }
    Value::record([
        ("kind", kind),
        ("message_id", get_str("messageId", "message_id")),
        ("file_path", get_str("filePath", "file_path")),
        ("start_line", get_num("startLine", "start_line")),
        ("end_line", get_num("endLine", "end_line")),
        ("side", get_str("side", "side")),
        ("hunk_header", get_str("hunkHeader", "hunk_header")),
        ("preview_id", get_str("previewId", "preview_id")),
        ("url", get_str("url", "url")),
        ("selector", get_str("selector", "selector")),
        ("label", get_str("label", "label")),
        ("excerpt", get_str("excerpt", "excerpt")),
        ("start_offset", get_num("startOffset", "start_offset")),
        ("end_offset", get_num("endOffset", "end_offset")),
        ("x", get_num("x", "x")),
        ("y", get_num("y", "y")),
        ("revision", get_str("revision", "revision")),
    ])
}

fn comment_value(comment: &ChatComment) -> Value {
    let mentions: Vec<Value> = comment.mentions.iter().map(|m| Value::from(m.as_str())).collect();
    Value::record([
        ("seq", Value::from(comment.seq as f64)),
        ("rev_seq", comment.rev_seq.map_or(Value::Nil, |r| Value::from(r as f64))),
        ("id", Value::from(comment.id.as_str())),
        ("chat_id", Value::from(comment.chat_id.as_str())),
        ("author_user_id", Value::from(comment.author_user_id.as_str())),
        ("body", Value::from(comment.body.as_str())),
        ("reply_to_message_id", opt_str(&comment.reply_to_message_id)),
        ("mentions", Value::List(mentions.into())),
        ("created_at", json_scalar(&comment.created_at)),
        ("edited_at", json_scalar(&comment.edited_at)),
        ("deleted_at", json_scalar(&comment.deleted_at)),
        ("anchor", anchor_value(&comment.anchor)),
        ("resolved_at", json_scalar(&comment.resolved_at)),
        ("resolved_by_user_id", opt_str(&comment.resolved_by_user_id)),
        ("reopened_at", json_scalar(&comment.reopened_at)),
        ("reopened_by_user_id", opt_str(&comment.reopened_by_user_id)),
        ("reviewed_request_message_id", opt_str(&comment.reviewed_request_message_id)),
        ("reviewed_result_message_id", opt_str(&comment.reviewed_result_message_id)),
        ("reviewed_by_user_id", opt_str(&comment.reviewed_by_user_id)),
        ("reviewed_at", json_scalar(&comment.reviewed_at)),
    ])
}

fn reaction_value(reaction: &ChatReaction) -> Value {
    Value::record([
        ("seq", Value::from(reaction.seq as f64)),
        ("rev_seq", reaction.rev_seq.map_or(Value::Nil, |r| Value::from(r as f64))),
        ("chat_id", Value::from(reaction.chat_id.as_str())),
        ("message_id", Value::from(reaction.message_id.as_str())),
        ("user_id", Value::from(reaction.user_id.as_str())),
        ("emoji", Value::from(reaction.emoji.as_str())),
        ("created_at", json_scalar(&reaction.created_at)),
        ("removed_at", json_scalar(&reaction.removed_at)),
    ])
}

fn proposal_change_value(change: &ChatProposalChange) -> Value {
    Value::record([
        ("id", Value::from(change.id.as_str())),
        ("kind", Value::from(change.kind.as_str())),
        ("file_path", opt_str(&change.file_path)),
        ("hunk_header", opt_str(&change.hunk_header)),
        ("diff_text", opt_str(&change.diff_text)),
        ("added", change.added.map_or(Value::Nil, |n| Value::from(n as f64))),
        ("removed", change.removed.map_or(Value::Nil, |n| Value::from(n as f64))),
        ("title", opt_str(&change.title)),
        ("content", opt_str(&change.content)),
    ])
}

fn proposal_value(proposal: &ChatProposal) -> Value {
    let changes: Vec<Value> = proposal.changes.iter().map(proposal_change_value).collect();
    Value::record([
        ("seq", Value::from(proposal.seq as f64)),
        ("rev_seq", proposal.rev_seq.map_or(Value::Nil, |r| Value::from(r as f64))),
        ("id", Value::from(proposal.id.as_str())),
        ("chat_id", Value::from(proposal.chat_id.as_str())),
        ("author_user_id", Value::from(proposal.author_user_id.as_str())),
        ("title", Value::from(proposal.title.as_str())),
        ("rationale", Value::from(proposal.rationale.as_str())),
        ("test_evidence", opt_str(&proposal.test_evidence)),
        ("base_message_id", opt_str(&proposal.base_message_id)),
        ("base_head_seq", proposal.base_head_seq.map_or(Value::Nil, |n| Value::from(n as f64))),
        ("base_branch", opt_str(&proposal.base_branch)),
        ("changes", Value::List(changes.into())),
        ("status", Value::from(if proposal.status.is_empty() { "open" } else { proposal.status.as_str() })),
        ("created_at", json_scalar(&proposal.created_at)),
        ("updated_at", json_scalar(&proposal.updated_at)),
        ("decided_at", json_scalar(&proposal.decided_at)),
        ("decided_by_user_id", opt_str(&proposal.decided_by_user_id)),
        ("decision_note", opt_str(&proposal.decision_note)),
        ("applied_request_message_id", opt_str(&proposal.applied_request_message_id)),
        ("applied_result_message_id", opt_str(&proposal.applied_result_message_id)),
        ("applied_by_user_id", opt_str(&proposal.applied_by_user_id)),
        ("applied_at", json_scalar(&proposal.applied_at)),
    ])
}

fn control_grant_value(grant: &ChatControlGrant) -> Value {
    Value::record([
        ("seq", Value::from(grant.seq as f64)),
        ("rev_seq", grant.rev_seq.map_or(Value::Nil, |r| Value::from(r as f64))),
        ("id", Value::from(grant.id.as_str())),
        ("chat_id", Value::from(grant.chat_id.as_str())),
        ("requester_user_id", Value::from(grant.requester_user_id.as_str())),
        ("scope", Value::from(if grant.scope.is_empty() { "one_turn" } else { grant.scope.as_str() })),
        ("status", Value::from(if grant.status.is_empty() { "pending" } else { grant.status.as_str() })),
        ("reason", opt_str(&grant.reason)),
        ("created_at", json_scalar(&grant.created_at)),
        ("updated_at", json_scalar(&grant.updated_at)),
        ("decided_at", json_scalar(&grant.decided_at)),
        ("decided_by_user_id", opt_str(&grant.decided_by_user_id)),
        ("decision_note", opt_str(&grant.decision_note)),
        ("expires_at", json_scalar(&grant.expires_at)),
        ("max_turns", grant.max_turns.map_or(Value::Nil, |n| Value::from(n as f64))),
        ("used_turns", Value::from(grant.used_turns as f64)),
        ("consumed_command_id", opt_str(&grant.consumed_command_id)),
        ("revoked_at", json_scalar(&grant.revoked_at)),
        ("revoked_by_user_id", opt_str(&grant.revoked_by_user_id)),
        ("expire_reason", opt_str(&grant.expire_reason)),
    ])
}

fn proposal_changes_to_json(val: &Value) -> Option<Vec<Json>> {
    let Value::List(items) = val else {
        return None;
    };
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let kind = str_field(item, "kind", "kind")?;
        let id = str_field(item, "id", "id").unwrap_or_else(|| format!("chg-{}", idx + 1));
        match kind.as_str() {
            "diff" => {
                let file_path = str_field(item, "file_path", "filePath")?;
                let diff_text = item
                    .field("diff_text")
                    .or_else(|| item.field("diffText"))
                    .map(text)
                    .filter(|s| !s.is_empty())?;
                let mut obj = serde_json::Map::new();
                obj.insert("id".into(), Json::String(id));
                obj.insert("kind".into(), Json::String("diff".into()));
                obj.insert("filePath".into(), Json::String(file_path));
                if let Some(hunk) = str_field(item, "hunk_header", "hunkHeader") {
                    obj.insert("hunkHeader".into(), Json::String(hunk));
                }
                obj.insert("diffText".into(), Json::String(diff_text));
                if let Some(n) = num_field(item, "added", "added") {
                    obj.insert("added".into(), json!(n.max(0.0) as u64));
                }
                if let Some(n) = num_field(item, "removed", "removed") {
                    obj.insert("removed".into(), json!(n.max(0.0) as u64));
                }
                out.push(Json::Object(obj));
            }
            "note" => {
                let content = item
                    .field("content")
                    .map(text)
                    .filter(|s| !s.trim().is_empty())?;
                let mut obj = serde_json::Map::new();
                obj.insert("id".into(), Json::String(id));
                obj.insert("kind".into(), Json::String("note".into()));
                if let Some(title) = str_field(item, "title", "title") {
                    obj.insert("title".into(), Json::String(title));
                }
                obj.insert("content".into(), Json::String(content));
                out.push(Json::Object(obj));
            }
            _ => return None,
        }
    }
    Some(out)
}

fn notification_value(notif: &OrgNotificationItem) -> Value {
    Value::record([
        ("id", Value::from(notif.id.as_str())),
        ("recipient_user_id", Value::from(notif.recipient_user_id.as_str())),
        ("actor_user_id", Value::from(notif.actor_user_id.as_str())),
        ("kind", Value::from(notif.kind.as_str())),
        ("chat_id", opt_str(&notif.chat_id)),
        ("payload", crate::plugins::json_value(&notif.payload)),
        ("created_at", json_scalar(&notif.created_at)),
        ("read_at", json_scalar(&notif.read_at)),
    ])
}

fn visit_value(visit: &ChatVisitItem) -> Value {
    Value::record([
        ("chat_id", Value::from(visit.chat_id.as_str())),
        ("user_id", Value::from(visit.user_id.as_str())),
        ("last_visited_at", Value::from(visit.last_visited_at as f64)),
        ("last_message_id", opt_str(&visit.last_message_id)),
        ("last_comment_seq", Value::from(visit.last_comment_seq as f64)),
        ("last_reaction_seq", Value::from(visit.last_reaction_seq as f64)),
        ("updated_at", Value::from(visit.updated_at as f64)),
    ])
}

fn json_string_list(val: Option<&Json>) -> Value {
    let items: Vec<Value> = val
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(Value::from)
        .collect();
    Value::List(items.into())
}

fn inbox_last_sync_value(sync: Option<&Json>) -> Value {
    let Some(obj) = sync.and_then(Json::as_object) else {
        return Value::Nil;
    };
    let get = |a: &str, b: &str| obj.get(a).or_else(|| obj.get(b));
    Value::record([
        (
            "unread_count",
            get("unreadCount", "unread_count")
                .and_then(Json::as_u64)
                .map_or(Value::Nil, |c| Value::from(c as f64)),
        ),
        ("read_ids", json_string_list(get("readIds", "read_ids"))),
        (
            "read_all",
            Value::Bool(
                get("readAll", "read_all")
                    .and_then(Json::as_bool)
                    .unwrap_or(false),
            ),
        ),
        (
            "read_at",
            get("readAt", "read_at").map_or(Value::Nil, json_scalar),
        ),
        (
            "chat_id",
            get("chatId", "chat_id")
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
                .map_or(Value::Nil, Value::from),
        ),
        (
            "kind",
            get("kind", "kind")
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
                .map_or(Value::Nil, Value::from),
        ),
        (
            "up_to_created_at",
            get("upToCreatedAt", "up_to_created_at")
                .and_then(Json::as_i64)
                .map_or(Value::Nil, |ts| Value::from(ts as f64)),
        ),
        ("cleared_ids", json_string_list(get("clearedIds", "cleared_ids"))),
        (
            "cleared_chat_id",
            get("clearedChatId", "cleared_chat_id")
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
                .map_or(Value::Nil, Value::from),
        ),
    ])
}

fn inbox_page_value(page: &InboxPage) -> Value {
    let items: Vec<Value> = page.notifications.iter().map(notification_value).collect();
    let next_cursor = match &page.next_cursor {
        Some(cursor) if !cursor.before_id.is_empty() => Value::record([
            ("before_created_at", Value::from(cursor.before_created_at as f64)),
            ("before_id", Value::from(cursor.before_id.as_str())),
        ]),
        _ => Value::Nil,
    };
    Value::record([
        ("notifications", Value::List(items.into())),
        ("unread_count", Value::from(page.unread_count as f64)),
        ("has_more", Value::Bool(page.has_more)),
        ("next_cursor", next_cursor),
    ])
}

fn provider_tos_error_code(lower: &str) -> Option<&'static str> {
    if lower.contains("antigravity_consumer_oauth")
        || (lower.contains("antigravity")
            && (lower.contains("terms of service")
                || lower.contains("individual antigravity account")))
    {
        return Some("provider_tos_owner_only:antigravity_consumer_oauth");
    }
    if lower.contains("codex_consumer_oauth")
        || ((lower.contains("openai") && lower.contains("terms of use"))
            || lower.contains("individual chatgpt/codex account")
            || lower.contains("individual codex account")
            || lower.contains("individual chatgpt account"))
    {
        return Some("provider_tos_owner_only:codex_consumer_oauth");
    }
    if lower.contains("claude_consumer_oauth")
        || ((lower.contains("anthropic") && lower.contains("consumer terms"))
            || lower.contains("individual claude account"))
    {
        return Some("provider_tos_owner_only:claude_consumer_oauth");
    }
    if lower.contains("unverified_provider_auth")
        || lower.contains("credential provenance cannot be verified")
        || lower.contains("cannot be verified as shareable across users")
    {
        return Some("provider_tos_owner_only:unverified_provider_auth");
    }
    if lower.contains("provider_tos_owner_only") {
        return Some("provider_tos_owner_only");
    }
    None
}

fn map_rpc_error(error: &str) -> String {
    let outcome = engine::outcome(error);
    if outcome == "offline" || outcome == "signed_out" {
        return outcome.to_string();
    }
    let lower = error.to_ascii_lowercase();
    if lower.contains("unknown method") {
        "outdated".to_string()
    } else if lower.contains("member_spend_cap_exceeded") {
        "member_spend_cap_exceeded".to_string()
    } else if lower.contains("org_cloud_disabled") {
        "org_cloud_disabled".to_string()
    } else if lower.contains("local_vault_leases_disabled") {
        "local_vault_leases_disabled".to_string()
    } else if lower.contains("membership_revoked") {
        "membership_revoked".to_string()
    } else if lower.contains("stale_review_request") {
        "stale_review_request".to_string()
    } else if lower.contains("stale_proposal_apply") {
        "stale_proposal_apply".to_string()
    } else if lower.contains("proposal_request_conflict") {
        "proposal_request_conflict".to_string()
    } else if lower.contains("proposal_declined") {
        "proposal_declined".to_string()
    } else if lower.contains("stale_proposal") {
        "stale_proposal".to_string()
    } else if lower.contains("proposal_conflict") {
        "proposal_conflict".to_string()
    } else if lower.contains("stale_base") {
        "stale_base".to_string()
    } else if lower.contains("already_applied") {
        "already_applied".to_string()
    } else if lower.contains("invalid_proposal") {
        "invalid_proposal".to_string()
    } else if lower.contains("incompatible_host") {
        "incompatible_host".to_string()
    } else if lower.contains("pending_request_exists") {
        "pending_request_exists".to_string()
    } else if lower.contains("control_grant_request_conflict") {
        "control_grant_request_conflict".to_string()
    } else if lower.contains("stale_control_grant") {
        "stale_control_grant".to_string()
    } else if lower.contains("already_has_control") {
        "already_has_control".to_string()
    } else if lower.contains("turn_already_used") {
        "turn_already_used".to_string()
    } else if lower.contains("grant_expired") {
        "grant_expired".to_string()
    } else if lower.contains("grant_revoked") {
        "grant_revoked".to_string()
    } else if lower.contains("command_already_dispatched") {
        "command_already_dispatched".to_string()
    } else if lower.contains("command_id_conflict") {
        "command_id_conflict".to_string()
    } else if lower.contains("local_driver_confirmation_required") {
        "local_driver_confirmation_required".to_string()
    } else if lower.contains("invalid_transition") {
        "invalid_transition".to_string()
    } else if lower.contains("host_disconnected") {
        "host_disconnected".to_string()
    } else if let Some(code) = provider_tos_error_code(&lower) {
        code.to_string()
    } else if lower.contains("too_large") {
        "too_large".to_string()
    } else if lower.contains("frozen") {
        "frozen".to_string()
    } else if lower.contains("policy") {
        "policy_denied".to_string()
    } else if lower.contains("forbidden") || lower.contains("unauthorized") || lower.contains("permission") || lower.contains("not_allowed") {
        "forbidden".to_string()
    } else if lower.contains("not_found") || lower.contains("not found") {
        "not_found".to_string()
    } else if lower.contains("invalid") {
        "invalid".to_string()
    } else {
        outcome.to_string()
    }
}

fn map_fork_error(error: &str) -> String {
    let mapped = map_rpc_error(error);
    if mapped == "failed" {
        let trimmed = error.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    mapped
}

fn end_state(why: &str) -> &'static str {
    let lower = why.to_ascii_lowercase();
    if lower.contains("unknown method") {
        "unavailable"
    } else if lower.contains("not_found")
        || lower.contains("not found")
        || lower.contains("not_shared")
        || lower.contains("unshared")
    {
        "idle"
    } else if engine::outcome(why) == "offline"
        || lower.contains("disconnected")
        || lower.contains("transport")
    {
        "disconnected"
    } else {
        "failed"
    }
}

fn normalize_envelope_state(raw: Option<&str>, has_items: bool) -> Option<&'static str> {
    match raw {
        Some("loading") => Some("loading"),
        Some("ready") => Some("ready"),
        Some("disconnected") | Some("offline") => Some("disconnected"),
        Some("failed") | Some("error") => Some("failed"),
        Some("idle") => Some("idle"),
        Some("unavailable") => Some("unavailable"),
        None if has_items => Some("ready"),
        _ => None,
    }
}

struct StreamEnvelope<'a> {
    state: &'static str,
    org_id: Option<&'a str>,
    chat_id: Option<&'a str>,
    error: Option<&'a str>,
    items: Option<&'a Vec<Json>>,
}

fn parse_envelope<'a>(item: &'a Json, keys: &[&str]) -> Option<StreamEnvelope<'a>> {
    if let Some(arr) = item.as_array() {
        return Some(StreamEnvelope {
            state: "ready",
            org_id: None,
            chat_id: None,
            error: None,
            items: Some(arr),
        });
    }
    if !item.is_object() {
        return None;
    }
    let items = extract_array(item, keys);
    let state = normalize_envelope_state(item.get("state").and_then(Json::as_str), items.is_some())?;
    let org_id = item
        .get("orgId")
        .or_else(|| item.get("org_id"))
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let chat_id = item
        .get("chatId")
        .or_else(|| item.get("chat_id"))
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let error = item
        .get("error")
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    Some(StreamEnvelope {
        state,
        org_id,
        chat_id,
        error,
        items,
    })
}

fn parse_share_answer(answer: &Json) -> Option<ShareSummary> {
    let candidate = answer.get("share").unwrap_or(answer);
    if candidate.is_null() || !candidate.is_object() {
        return None;
    }
    let share: ShareSummary = serde_json::from_value(candidate.clone()).ok()?;
    if share.chat_id.is_empty() {
        return None;
    }
    Some(share)
}

fn parse_comment_answer(answer: &Json) -> Option<ChatComment> {
    let candidate = answer.get("comment").unwrap_or(answer);
    if candidate.is_null() || !candidate.is_object() {
        return None;
    }
    let comment: ChatComment = serde_json::from_value(candidate.clone()).ok()?;
    if comment.id.is_empty() {
        return None;
    }
    Some(comment)
}

fn parse_reaction_answer(answer: &Json) -> Option<ChatReaction> {
    let candidate = answer.get("reaction").unwrap_or(answer);
    if candidate.is_null() || !candidate.is_object() {
        return None;
    }
    let reaction: ChatReaction = serde_json::from_value(candidate.clone()).ok()?;
    if reaction.message_id.is_empty() || reaction.emoji.is_empty() {
        return None;
    }
    Some(reaction)
}

fn parse_proposal_answer(answer: &Json) -> Option<(ChatProposal, u64)> {
    let room_head = answer
        .get("currentRoomHeadSeq")
        .or_else(|| answer.get("current_room_head_seq"))
        .and_then(Json::as_u64)
        .unwrap_or(0);
    let candidate = answer.get("proposal").unwrap_or(answer);
    if candidate.is_null() || !candidate.is_object() {
        return None;
    }
    let proposal: ChatProposal = serde_json::from_value(candidate.clone()).ok()?;
    if proposal.id.is_empty() {
        return None;
    }
    Some((proposal, room_head))
}

fn parse_control_grant_answer(answer: &Json) -> Option<ChatControlGrant> {
    let candidate = answer.get("grant").unwrap_or(answer);
    if candidate.is_null() || !candidate.is_object() {
        return None;
    }
    let grant: ChatControlGrant = serde_json::from_value(candidate.clone()).ok()?;
    if grant.id.is_empty() {
        return None;
    }
    Some(grant)
}

fn current_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl Multiplayer {
    fn bump_epoch(&self) -> u64 {
        let next = self.epoch.get().wrapping_add(1);
        self.epoch.set(next);
        next
    }

    fn shares_value(&self) -> Value {
        let map = self.shares.borrow();
        let order = self.shares_order.borrow();
        let mut items = Vec::with_capacity(order.len());
        for id in order.iter() {
            if let Some(share) = map.get(id) {
                items.push(share_value(share));
            }
        }
        let removed_reasons = {
            let reasons = self.removed_share_reasons.borrow();
            Value::record(
                reasons
                    .iter()
                    .map(|(k, v)| (k.as_str(), Value::from(v.as_str()))),
            )
        };
        Value::record([
            ("org_id", opt_str(&self.org_id.borrow())),
            ("shares", Value::List(items.into())),
            ("removed_reasons", removed_reasons),
            ("state", Value::from(*self.shares_state.borrow())),
            ("error", opt_str(&self.shares_error.borrow())),
        ])
    }

    fn presence_value(&self) -> Value {
        let active = self.active_chat.borrow();
        let items: Vec<Value> = self.presence.borrow().iter().map(presence_value).collect();
        Value::record([
            ("org_id", opt_str(&self.org_id.borrow())),
            ("chat_id", active.as_deref().map_or(Value::Nil, Value::from)),
            ("members", Value::List(items.into())),
            ("state", Value::from(*self.presence_state.borrow())),
            ("error", opt_str(&self.presence_error.borrow())),
        ])
    }

    fn pane_presence_value(&self) -> Value {
        let slots = self.pane_presence.borrow();
        let entries: Vec<(String, Value)> = self
            .pane_presence_order
            .borrow()
            .iter()
            .filter_map(|chat_id| {
                let slot = slots.get(chat_id)?;
                let members: Vec<Value> = slot.members.iter().map(presence_value).collect();
                Some((
                    chat_id.clone(),
                    Value::record([
                        ("members", Value::List(members.into())),
                        ("state", Value::from(slot.state)),
                        ("error", opt_str(&slot.error)),
                    ]),
                ))
            })
            .collect();
        Value::record([
            ("org_id", opt_str(&self.org_id.borrow())),
            ("chats", Value::record(entries)),
        ])
    }

    fn comments_value(&self) -> Value {
        let active = self.active_chat.borrow();
        let items: Vec<Value> = self.comments.borrow().iter().map(comment_value).collect();
        Value::record([
            ("org_id", opt_str(&self.org_id.borrow())),
            ("chat_id", active.as_deref().map_or(Value::Nil, Value::from)),
            ("comments", Value::List(items.into())),
            ("state", Value::from(*self.comments_state.borrow())),
            ("error", opt_str(&self.comments_error.borrow())),
        ])
    }

    fn reactions_value(&self) -> Value {
        let active = self.active_chat.borrow();
        let items: Vec<Value> = self.reactions.borrow().iter().map(reaction_value).collect();
        Value::record([
            ("org_id", opt_str(&self.org_id.borrow())),
            ("chat_id", active.as_deref().map_or(Value::Nil, Value::from)),
            ("reactions", Value::List(items.into())),
            ("state", Value::from(*self.reactions_state.borrow())),
            ("error", opt_str(&self.reactions_error.borrow())),
        ])
    }

    fn proposals_value(&self) -> Value {
        let active = self.active_chat.borrow();
        let items: Vec<Value> = self.proposals.borrow().iter().map(proposal_value).collect();
        Value::record([
            ("org_id", opt_str(&self.org_id.borrow())),
            ("chat_id", active.as_deref().map_or(Value::Nil, Value::from)),
            ("proposals", Value::List(items.into())),
            ("current_room_head_seq", Value::from(self.proposals_room_head_seq.get() as f64)),
            ("state", Value::from(*self.proposals_state.borrow())),
            ("error", opt_str(&self.proposals_error.borrow())),
        ])
    }

    fn control_grants_value(&self) -> Value {
        let active = self.active_chat.borrow();
        let items: Vec<Value> = self
            .control_grants
            .borrow()
            .iter()
            .map(control_grant_value)
            .collect();
        let active_val = self
            .control_grants_active
            .borrow()
            .as_ref()
            .map(control_grant_value)
            .unwrap_or(Value::Nil);
        Value::record([
            ("org_id", opt_str(&self.org_id.borrow())),
            ("chat_id", active.as_deref().map_or(Value::Nil, Value::from)),
            ("grants", Value::List(items.into())),
            ("active_grant", active_val),
            ("supports_control_grants", Value::Bool(self.control_grants_supports.get())),
            ("state", Value::from(*self.control_grants_state.borrow())),
            ("error", opt_str(&self.control_grants_error.borrow())),
        ])
    }

    fn inbox_value(&self) -> Value {
        let items: Vec<Value> = self
            .inbox_notifications
            .borrow()
            .iter()
            .map(notification_value)
            .collect();
        Value::record([
            ("org_id", opt_str(&self.org_id.borrow())),
            ("notifications", Value::List(items.into())),
            ("unread_count", Value::from(self.inbox_unread_count.get() as f64)),
            ("sync_seq", Value::from(self.inbox_sync_seq.get() as f64)),
            ("last_sync", inbox_last_sync_value(self.inbox_last_sync.borrow().as_ref())),
            ("state", Value::from(*self.inbox_state.borrow())),
            ("error", opt_str(&self.inbox_error.borrow())),
        ])
    }

    fn visits_value(&self) -> Value {
        let items: Vec<Value> = self
            .inbox_visits
            .borrow()
            .iter()
            .map(visit_value)
            .collect();
        Value::record([
            ("org_id", opt_str(&self.org_id.borrow())),
            ("visits", Value::List(items.into())),
            ("state", Value::from(*self.inbox_state.borrow())),
            ("error", opt_str(&self.inbox_error.borrow())),
        ])
    }

    fn batch<R>(&self, f: impl FnOnce() -> R) -> R {
        let runtimes: Vec<zgx::reactive::Runtime> = self
            .runtimes
            .borrow()
            .iter()
            .map(|(_, rt)| rt.clone())
            .collect();
        fn nest<R>(runtimes: &[zgx::reactive::Runtime], f: impl FnOnce() -> R) -> R {
            match runtimes.split_first() {
                Some((first, rest)) => first.batch(|| nest(rest, f)),
                None => f(),
            }
        }
        nest(&runtimes, f)
    }

    fn publish_shared(slots: &RefCell<Vec<(u64, Shared)>>, value: Value) {
        let targets: Vec<Shared> = slots.borrow().iter().map(|(_, s)| s.clone()).collect();
        for shared in targets {
            shared.set(value.clone());
        }
    }

    fn publish_shares(&self) {
        Self::publish_shared(&self.shares_shared, self.shares_value());
    }

    fn publish_inbox(&self) {
        Self::publish_shared(&self.inbox_shared, self.inbox_value());
    }

    fn publish_visits(&self) {
        Self::publish_shared(&self.visits_shared, self.visits_value());
    }

    fn publish_presence(&self) {
        Self::publish_shared(&self.presence_shared, self.presence_value());
    }

    fn publish_pane_presence(&self) {
        Self::publish_shared(&self.pane_presence_shared, self.pane_presence_value());
    }

    fn publish_comments(&self) {
        Self::publish_shared(&self.comments_shared, self.comments_value());
    }

    fn publish_reactions(&self) {
        Self::publish_shared(&self.reactions_shared, self.reactions_value());
    }

    fn publish_proposals(&self) {
        Self::publish_shared(&self.proposals_shared, self.proposals_value());
    }

    fn publish_control_grants(&self) {
        Self::publish_shared(&self.control_grants_shared, self.control_grants_value());
    }

    fn clear_active_watches(&self) {
        drop(self.presence_watch.borrow_mut().take());
        drop(self.comments_watch.borrow_mut().take());
        drop(self.reactions_watch.borrow_mut().take());
        drop(self.proposals_watch.borrow_mut().take());
        drop(self.control_grants_watch.borrow_mut().take());
        *self.watching_chat.borrow_mut() = None;
        self.presence.borrow_mut().clear();
        self.comments.borrow_mut().clear();
        self.reactions.borrow_mut().clear();
        self.proposals.borrow_mut().clear();
        self.proposals_room_head_seq.set(0);
        self.control_grants.borrow_mut().clear();
        *self.control_grants_active.borrow_mut() = None;
        self.control_grants_supports.set(false);
        *self.presence_error.borrow_mut() = None;
        *self.comments_error.borrow_mut() = None;
        *self.reactions_error.borrow_mut() = None;
        *self.proposals_error.borrow_mut() = None;
        *self.control_grants_error.borrow_mut() = None;
        *self.presence_state.borrow_mut() = "idle";
        *self.comments_state.borrow_mut() = "idle";
        *self.reactions_state.borrow_mut() = "idle";
        *self.proposals_state.borrow_mut() = "idle";
        *self.control_grants_state.borrow_mut() = "idle";
        self.batch(|| {
            self.publish_presence();
            self.publish_comments();
            self.publish_reactions();
            self.publish_proposals();
            self.publish_control_grants();
        });
    }

    fn reset_for_connection(&self) -> u64 {
        self.reset_for_connection_with_org(engine::get().active_org())
    }

    fn reset_for_connection_with_org(&self, org_id: Option<String>) -> u64 {
        let epoch = self.bump_epoch();
        *self.shares_watch.borrow_mut() = None;
        *self.inbox_watch.borrow_mut() = None;
        *self.presence_watch.borrow_mut() = None;
        *self.comments_watch.borrow_mut() = None;
        *self.reactions_watch.borrow_mut() = None;
        *self.proposals_watch.borrow_mut() = None;
        *self.control_grants_watch.borrow_mut() = None;
        *self.watching_chat.borrow_mut() = None;
        self.shares_retries.set(0);
        self.inbox_retries.set(0);
        self.active_retries.set(0);
        *self.org_id.borrow_mut() = org_id;
        self.shares.borrow_mut().clear();
        self.share_versions.borrow_mut().clear();
        self.removed_share_reasons.borrow_mut().clear();
        self.shares_order.borrow_mut().clear();
        *self.shares_error.borrow_mut() = None;
        *self.shares_state.borrow_mut() = "loading";
        self.inbox_notifications.borrow_mut().clear();
        self.inbox_unread_count.set(0);
        self.inbox_visits.borrow_mut().clear();
        self.inbox_sync_seq.set(self.inbox_sync_seq.get().saturating_add(1));
        *self.inbox_last_sync.borrow_mut() = None;
        *self.inbox_error.borrow_mut() = None;
        *self.inbox_state.borrow_mut() = "loading";
        self.presence.borrow_mut().clear();
        for slot in self.pane_presence.borrow_mut().values_mut() {
            slot.watch = None;
            slot.members.clear();
            slot.error = None;
            slot.state = "loading";
        }
        self.comments.borrow_mut().clear();
        self.reactions.borrow_mut().clear();
        self.proposals.borrow_mut().clear();
        self.proposals_room_head_seq.set(0);
        self.control_grants.borrow_mut().clear();
        *self.control_grants_active.borrow_mut() = None;
        self.control_grants_supports.set(false);
        *self.presence_error.borrow_mut() = None;
        *self.comments_error.borrow_mut() = None;
        *self.reactions_error.borrow_mut() = None;
        *self.proposals_error.borrow_mut() = None;
        *self.control_grants_error.borrow_mut() = None;
        *self.presence_state.borrow_mut() = if self.active_chat.borrow().is_some() { "loading" } else { "idle" };
        *self.comments_state.borrow_mut() = if self.active_chat.borrow().is_some() { "loading" } else { "idle" };
        *self.reactions_state.borrow_mut() = if self.active_chat.borrow().is_some() { "loading" } else { "idle" };
        *self.proposals_state.borrow_mut() = if self.active_chat.borrow().is_some() { "loading" } else { "idle" };
        *self.control_grants_state.borrow_mut() = if self.active_chat.borrow().is_some() { "loading" } else { "idle" };
        self.batch(|| {
            self.publish_shares();
            self.publish_inbox();
            self.publish_visits();
            self.publish_presence();
            self.publish_pane_presence();
            self.publish_comments();
            self.publish_reactions();
            self.publish_proposals();
            self.publish_control_grants();
            crate::chat::refresh_sessions();
        });
        epoch
    }

    fn clear_on_unreachable(&self) {
        self.bump_epoch();
        *self.shares_watch.borrow_mut() = None;
        *self.inbox_watch.borrow_mut() = None;
        *self.presence_watch.borrow_mut() = None;
        *self.comments_watch.borrow_mut() = None;
        *self.reactions_watch.borrow_mut() = None;
        *self.proposals_watch.borrow_mut() = None;
        *self.control_grants_watch.borrow_mut() = None;
        *self.watching_chat.borrow_mut() = None;
        if *self.shares_state.borrow() != "ready" {
            self.shares.borrow_mut().clear();
            self.share_versions.borrow_mut().clear();
            self.removed_share_reasons.borrow_mut().clear();
            self.shares_order.borrow_mut().clear();
        }
        *self.shares_error.borrow_mut() = None;
        *self.shares_state.borrow_mut() = "disconnected";
        if *self.inbox_state.borrow() != "ready" {
            self.inbox_notifications.borrow_mut().clear();
            self.inbox_unread_count.set(0);
            self.inbox_visits.borrow_mut().clear();
        }
        *self.inbox_error.borrow_mut() = None;
        *self.inbox_state.borrow_mut() = "disconnected";
        self.presence.borrow_mut().clear();
        *self.presence_error.borrow_mut() = None;
        *self.presence_state.borrow_mut() = if self.active_chat.borrow().is_some() { "disconnected" } else { "idle" };
        for slot in self.pane_presence.borrow_mut().values_mut() {
            slot.watch = None;
            slot.members.clear();
            slot.error = None;
            slot.state = "disconnected";
        }
        if *self.comments_state.borrow() != "ready" {
            self.comments.borrow_mut().clear();
        }
        *self.comments_error.borrow_mut() = None;
        *self.comments_state.borrow_mut() = if self.active_chat.borrow().is_some() { "disconnected" } else { "idle" };
        if *self.reactions_state.borrow() != "ready" {
            self.reactions.borrow_mut().clear();
        }
        *self.reactions_error.borrow_mut() = None;
        *self.reactions_state.borrow_mut() = if self.active_chat.borrow().is_some() { "disconnected" } else { "idle" };
        if *self.proposals_state.borrow() != "ready" {
            self.proposals.borrow_mut().clear();
            self.proposals_room_head_seq.set(0);
        }
        *self.proposals_error.borrow_mut() = None;
        *self.proposals_state.borrow_mut() = if self.active_chat.borrow().is_some() { "disconnected" } else { "idle" };
        if *self.control_grants_state.borrow() != "ready" {
            self.control_grants.borrow_mut().clear();
            *self.control_grants_active.borrow_mut() = None;
            self.control_grants_supports.set(false);
        }
        *self.control_grants_error.borrow_mut() = None;
        *self.control_grants_state.borrow_mut() = if self.active_chat.borrow().is_some() { "disconnected" } else { "idle" };
        self.batch(|| {
            self.publish_shares();
            self.publish_inbox();
            self.publish_visits();
            self.publish_presence();
            self.publish_pane_presence();
            self.publish_comments();
            self.publish_reactions();
            self.publish_proposals();
            self.publish_control_grants();
            crate::chat::refresh_sessions();
        });
    }

    fn clear_for_sign_out(&self) {
        self.bump_epoch();
        *self.shares_watch.borrow_mut() = None;
        *self.inbox_watch.borrow_mut() = None;
        *self.presence_watch.borrow_mut() = None;
        *self.comments_watch.borrow_mut() = None;
        *self.reactions_watch.borrow_mut() = None;
        *self.proposals_watch.borrow_mut() = None;
        *self.control_grants_watch.borrow_mut() = None;
        *self.watching_chat.borrow_mut() = None;
        self.shares_retries.set(0);
        self.inbox_retries.set(0);
        self.active_retries.set(0);
        *self.org_id.borrow_mut() = None;
        self.shares.borrow_mut().clear();
        self.share_versions.borrow_mut().clear();
        self.removed_share_reasons.borrow_mut().clear();
        self.shares_order.borrow_mut().clear();
        *self.shares_error.borrow_mut() = None;
        *self.shares_state.borrow_mut() = "idle";
        self.inbox_notifications.borrow_mut().clear();
        self.inbox_unread_count.set(0);
        self.inbox_visits.borrow_mut().clear();
        self.inbox_sync_seq.set(self.inbox_sync_seq.get().saturating_add(1));
        *self.inbox_last_sync.borrow_mut() = None;
        *self.inbox_error.borrow_mut() = None;
        *self.inbox_state.borrow_mut() = "idle";
        self.presence.borrow_mut().clear();
        self.pane_presence.borrow_mut().clear();
        self.pane_presence_order.borrow_mut().clear();
        self.comments.borrow_mut().clear();
        self.reactions.borrow_mut().clear();
        self.proposals.borrow_mut().clear();
        self.proposals_room_head_seq.set(0);
        self.control_grants.borrow_mut().clear();
        *self.control_grants_active.borrow_mut() = None;
        self.control_grants_supports.set(false);
        *self.presence_error.borrow_mut() = None;
        *self.comments_error.borrow_mut() = None;
        *self.reactions_error.borrow_mut() = None;
        *self.proposals_error.borrow_mut() = None;
        *self.control_grants_error.borrow_mut() = None;
        *self.presence_state.borrow_mut() = "idle";
        *self.comments_state.borrow_mut() = "idle";
        *self.reactions_state.borrow_mut() = "idle";
        *self.proposals_state.borrow_mut() = "idle";
        *self.control_grants_state.borrow_mut() = "idle";
        self.batch(|| {
            self.publish_shares();
            self.publish_inbox();
            self.publish_visits();
            self.publish_presence();
            self.publish_pane_presence();
            self.publish_comments();
            self.publish_reactions();
            self.publish_proposals();
            self.publish_control_grants();
            crate::chat::refresh_sessions();
        });
    }

    #[allow(dead_code)]
    fn reset_for_org_switch(&self, org_id: Option<String>) -> u64 {
        self.reset_for_connection_with_org(org_id)
    }

    fn resolve_and_check_org(&self, active_org: Option<&str>, env_org: Option<&str>) -> Option<Option<String>> {
        let known = active_org
            .map(str::to_string)
            .or_else(|| self.org_id.borrow().clone());
        if let (Some(expected), Some(actual)) = (known.as_deref(), env_org)
            && expected != actual
        {
            return None;
        }
        let resolved = known.or_else(|| env_org.map(str::to_string));
        if self.org_id.borrow().is_none()
            && let Some(org) = resolved.as_ref()
        {
            *self.org_id.borrow_mut() = Some(org.clone());
        } else if let Some(active) = active_org
            && self.org_id.borrow().as_deref() != Some(active)
        {
            if self.org_id.borrow().is_some() {
                self.shares.borrow_mut().clear();
                self.share_versions.borrow_mut().clear();
                self.removed_share_reasons.borrow_mut().clear();
                self.shares_order.borrow_mut().clear();
                self.inbox_notifications.borrow_mut().clear();
                self.inbox_unread_count.set(0);
                self.inbox_visits.borrow_mut().clear();
                self.inbox_sync_seq.set(self.inbox_sync_seq.get().saturating_add(1));
                *self.inbox_last_sync.borrow_mut() = None;
            }
            *self.org_id.borrow_mut() = Some(active.to_string());
        }
        Some(resolved)
    }

    fn apply_shares_list(&self, list: Vec<ShareSummary>, expected_org: Option<&str>) {
        let mut deduped: HashMap<String, ShareSummary> = HashMap::with_capacity(list.len());
        let mut incoming_order = Vec::with_capacity(list.len());
        for share in list {
            if share.chat_id.is_empty() {
                continue;
            }
            if let Some(org) = expected_org
                && !share.org_id.is_empty()
                && share.org_id != org
            {
                continue;
            }
            match deduped.get(&share.chat_id) {
                Some(existing)
                    if existing.acl_version > share.acl_version
                        || (existing.acl_version == share.acl_version
                            && share_updated_ms(&existing.updated_at) > share_updated_ms(&share.updated_at)) => {}
                Some(_) => {
                    deduped.insert(share.chat_id.clone(), share);
                }
                None => {
                    incoming_order.push(share.chat_id.clone());
                    deduped.insert(share.chat_id.clone(), share);
                }
            }
        }

        let mut map = HashMap::with_capacity(deduped.len());
        let mut order = Vec::with_capacity(deduped.len());
        {
            let existing_shares = self.shares.borrow();
            let mut versions = self.share_versions.borrow_mut();

            for chat_id in incoming_order {
                let Some(mut share) = deduped.remove(&chat_id) else {
                    continue;
                };
                match versions.get(&chat_id).copied() {
                    Some(seen) if seen.removed && share.acl_version <= seen.max_acl_version => {
                        continue;
                    }
                    Some(seen) if !seen.removed && share.acl_version < seen.max_acl_version => {
                        if let Some(existing) = existing_shares
                            .get(&chat_id)
                            .filter(|e| e.acl_version >= share.acl_version)
                        {
                            order.push(chat_id.clone());
                            map.insert(chat_id, existing.clone());
                        } else {
                            versions.insert(
                                chat_id.clone(),
                                ShareVersionState {
                                    max_acl_version: share.acl_version,
                                    removed: false,
                                    last_non_owner: share.role != "owner",
                                },
                            );
                            order.push(chat_id.clone());
                            map.insert(chat_id, share);
                        }
                    }
                    _ => {
                        if let Some(existing) = existing_shares.get(&chat_id)
                            && existing.acl_version == share.acl_version
                            && share_updated_ms(&existing.updated_at) > share_updated_ms(&share.updated_at)
                        {
                            share.updated_at = existing.updated_at.clone();
                        }
                        versions.insert(
                            chat_id.clone(),
                            ShareVersionState {
                                max_acl_version: share.acl_version,
                                removed: false,
                                last_non_owner: share.role != "owner",
                            },
                        );
                        order.push(chat_id.clone());
                        map.insert(chat_id, share);
                    }
                }
            }

            for (chat_id, existing) in existing_shares.iter() {
                if !map.contains_key(chat_id) {
                    let prev = versions.get(chat_id).copied();
                    let max_acl_version =
                        prev.map_or(existing.acl_version, |v| v.max_acl_version.max(existing.acl_version));
                    versions.insert(
                        chat_id.clone(),
                        ShareVersionState {
                            max_acl_version,
                            removed: true,
                            last_non_owner: existing.role != "owner"
                                || prev.is_some_and(|v| v.last_non_owner),
                        },
                    );
                }
            }
        }

        Self::sort_shares_order(&mut order, &map);
        {
            let mut reasons = self.removed_share_reasons.borrow_mut();
            for chat_id in map.keys() {
                reasons.remove(chat_id);
            }
        }
        *self.shares.borrow_mut() = map;
        *self.shares_order.borrow_mut() = order;
        *self.shares_error.borrow_mut() = None;
        *self.shares_state.borrow_mut() = "ready";
        self.shares_retries.set(0);
        self.publish_shares();
        crate::chat::refresh_sessions();
    }

    fn sort_shares_order(order: &mut [String], shares: &HashMap<String, ShareSummary>) {
        order.sort_by(|a, b| {
            let a_ts = shares.get(a).map_or(0, |s| share_updated_ms(&s.updated_at));
            let b_ts = shares.get(b).map_or(0, |s| share_updated_ms(&s.updated_at));
            b_ts.cmp(&a_ts).then_with(|| a.cmp(b))
        });
    }

    fn upsert_share(&self, mut share: ShareSummary) {
        if share.chat_id.is_empty() {
            return;
        }
        if let Some(org) = self.org_id.borrow().as_deref()
            && !share.org_id.is_empty()
            && share.org_id != org
        {
            return;
        }
        let id = share.chat_id.clone();
        {
            let mut versions = self.share_versions.borrow_mut();
            if let Some(&seen) = versions.get(&id)
                && (share.acl_version < seen.max_acl_version
                    || (seen.removed && share.acl_version <= seen.max_acl_version))
            {
                return;
            }
            versions.insert(
                id.clone(),
                ShareVersionState {
                    max_acl_version: share.acl_version,
                    removed: false,
                    last_non_owner: share.role != "owner",
                },
            );
        }
        self.removed_share_reasons.borrow_mut().remove(&id);
        {
            let mut shares = self.shares.borrow_mut();
            if let Some(existing) = shares.get(&id)
                && existing.acl_version == share.acl_version
                && share_updated_ms(&existing.updated_at) > share_updated_ms(&share.updated_at)
            {
                share.updated_at = existing.updated_at.clone();
            }
            shares.insert(id.clone(), share);
            let mut order = self.shares_order.borrow_mut();
            if !order.iter().any(|existing| existing == &id) {
                order.push(id);
            }
            Self::sort_shares_order(&mut order, &shares);
        }
        if *self.shares_state.borrow() == "idle" {
            *self.shares_state.borrow_mut() = "ready";
        }
        self.publish_shares();
        crate::chat::refresh_sessions();
    }

    fn remove_share(
        &self,
        chat_id: &str,
        acl_version: Option<i64>,
        reason: Option<&str>,
        child_ids: &[String],
    ) {
        if chat_id.is_empty() {
            return;
        }
        let parent_last_non_owner = {
            let mut versions = self.share_versions.borrow_mut();
            let prev_version = versions.get(chat_id).copied();
            let current_share = self.shares.borrow().get(chat_id).cloned();
            let seen_version = prev_version
                .map(|v| v.max_acl_version)
                .or_else(|| current_share.as_ref().map(|s| s.acl_version));
            let last_non_owner = current_share
                .as_ref()
                .map_or(prev_version.is_some_and(|v| v.last_non_owner), |s| {
                    s.role != "owner"
                });
            if let Some(version) = acl_version {
                if seen_version.is_some_and(|seen| version < seen) {
                    return;
                }
                versions.insert(
                    chat_id.to_string(),
                    ShareVersionState {
                        max_acl_version: version,
                        removed: true,
                        last_non_owner,
                    },
                );
            } else {
                versions.insert(
                    chat_id.to_string(),
                    ShareVersionState {
                        max_acl_version: seen_version.unwrap_or(0),
                        removed: true,
                        last_non_owner,
                    },
                );
            }
            for child_id in child_ids {
                let child_id = child_id.trim();
                if child_id.is_empty() || child_id == chat_id {
                    continue;
                }
                let child_prev = versions.get(child_id).copied();
                let child_share = self.shares.borrow().get(child_id).cloned();
                let child_seen = child_prev
                    .map(|v| v.max_acl_version)
                    .or_else(|| child_share.as_ref().map(|s| s.acl_version));
                let child_non_owner = child_share.as_ref().map_or(
                    child_prev.map_or(last_non_owner, |v| v.last_non_owner),
                    |s| s.role != "owner",
                );
                versions.insert(
                    child_id.to_string(),
                    ShareVersionState {
                        max_acl_version: child_seen.unwrap_or(0).max(acl_version.unwrap_or(0)),
                        removed: true,
                        last_non_owner: child_non_owner,
                    },
                );
            }
            last_non_owner
        };
        let _ = parent_last_non_owner;

        let mut affected: Vec<String> = Vec::with_capacity(1 + child_ids.len());
        affected.push(chat_id.to_string());
        for child_id in child_ids {
            let trimmed = child_id.trim();
            if !trimmed.is_empty() && !affected.iter().any(|id| id == trimmed) {
                affected.push(trimmed.to_string());
            }
        }

        let resolved_reason = reason
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("unshared");
        let mut reason_changed = false;
        {
            let mut reasons = self.removed_share_reasons.borrow_mut();
            for id in &affected {
                if reasons.get(id).map(String::as_str) != Some(resolved_reason) {
                    reasons.insert(id.clone(), resolved_reason.to_string());
                    reason_changed = true;
                }
            }
        }

        let mut removed_any_share = false;
        {
            let mut shares = self.shares.borrow_mut();
            for id in &affected {
                if shares.remove(id).is_some() {
                    removed_any_share = true;
                }
            }
        }
        if removed_any_share {
            self.shares_order
                .borrow_mut()
                .retain(|id| !affected.iter().any(|a| a == id));
        }

        let mut removed_any_pane = false;
        {
            let mut panes = self.pane_presence.borrow_mut();
            for id in &affected {
                if panes.remove(id).is_some() {
                    removed_any_pane = true;
                }
            }
        }
        if removed_any_pane {
            self.pane_presence_order
                .borrow_mut()
                .retain(|id| !affected.iter().any(|a| a == id));
            self.publish_pane_presence();
        }

        let active_affected = self
            .active_chat
            .borrow()
            .as_deref()
            .is_some_and(|active| affected.iter().any(|id| id == active));
        if active_affected {
            self.clear_active_watches();
        }

        if removed_any_share || reason_changed {
            self.publish_shares();
        }
        for id in &affected {
            self.purge_inbox_chat(id);
            crate::chat::on_chat_removed(id);
        }
        if removed_any_share || reason_changed {
            crate::chat::refresh_sessions();
        }
    }

    fn purge_inbox_chat(&self, chat_id: &str) {
        let mut notifications = self.inbox_notifications.borrow_mut();
        let before_n = notifications.len();
        let removed_unread = notifications
            .iter()
            .filter(|n| n.chat_id.as_deref() == Some(chat_id) && !n.is_read())
            .count() as u64;
        notifications.retain(|n| n.chat_id.as_deref() != Some(chat_id));
        let changed_n = notifications.len() != before_n;
        drop(notifications);

        let mut visits = self.inbox_visits.borrow_mut();
        let before_v = visits.len();
        visits.retain(|v| v.chat_id != chat_id);
        let changed_v = visits.len() != before_v;
        drop(visits);

        let next_unread = self.inbox_unread_count.get().saturating_sub(removed_unread);
        if changed_n {
            self.inbox_unread_count.set(next_unread);
        }
        self.inbox_sync_seq.set(self.inbox_sync_seq.get().saturating_add(1));
        *self.inbox_last_sync.borrow_mut() = Some(json!({
            "unreadCount": next_unread,
            "clearedChatId": chat_id,
        }));
        self.publish_inbox();
        if changed_v {
            self.publish_visits();
        }
    }

    fn upsert_visit(&self, visit: ChatVisitItem) {
        if visit.chat_id.is_empty() {
            return;
        }
        let mut visits = self.inbox_visits.borrow_mut();
        if let Some(existing) = visits.iter_mut().find(|v| v.chat_id == visit.chat_id) {
            merge_chat_visit(existing, visit);
        } else {
            visits.push(visit);
        }
        drop(visits);
        self.publish_visits();
    }

    fn apply_notifications_read(
        &self,
        read_ids: &[String],
        read_all: bool,
        chat_id: Option<&str>,
        kind: Option<&str>,
        up_to_created_at: Option<i64>,
        read_at: Option<Json>,
        unread_count: Option<u64>,
    ) {
        let stamp = read_at.unwrap_or_else(|| json!(1));
        {
            let mut notifications = self.inbox_notifications.borrow_mut();
            for notif in notifications.iter_mut() {
                if notif.is_read() {
                    continue;
                }
                let matched_id = !read_ids.is_empty() && read_ids.iter().any(|id| id == &notif.id);
                let matched_bulk = (read_all
                    || chat_id.is_some()
                    || kind.is_some()
                    || up_to_created_at.is_some())
                    && chat_id.is_none_or(|cid| notif.chat_id.as_deref() == Some(cid))
                    && kind.is_none_or(|k| notif.kind == k)
                    && up_to_created_at.is_none_or(|ts| notif.created_at_ms() <= ts);
                if matched_id || matched_bulk {
                    notif.read_at = stamp.clone();
                }
            }
        }
        if let Some(count) = unread_count {
            self.inbox_unread_count.set(count);
        }
        self.inbox_sync_seq.set(self.inbox_sync_seq.get().saturating_add(1));
        let mut sync_obj = serde_json::Map::new();
        sync_obj.insert("unreadCount".into(), json!(self.inbox_unread_count.get()));
        if !read_ids.is_empty() {
            sync_obj.insert("readIds".into(), json!(read_ids));
        }
        if read_all {
            sync_obj.insert("readAll".into(), json!(true));
        }
        sync_obj.insert("readAt".into(), stamp);
        if let Some(cid) = chat_id {
            sync_obj.insert("chatId".into(), json!(cid));
        }
        if let Some(k) = kind {
            sync_obj.insert("kind".into(), json!(k));
        }
        if let Some(ts) = up_to_created_at {
            sync_obj.insert("upToCreatedAt".into(), json!(ts));
        }
        *self.inbox_last_sync.borrow_mut() = Some(Json::Object(sync_obj));
        self.publish_inbox();
    }

    fn handle_inbox_frame(&self, item: &Json, active_org: Option<&str>) {
        if !item.is_object() {
            return;
        }
        let has_payload = item.get("notifications").is_some() || item.get("visits").is_some();
        let Some(state) = normalize_envelope_state(item.get("state").and_then(Json::as_str), has_payload) else {
            return;
        };
        let env_org = item
            .get("orgId")
            .or_else(|| item.get("org_id"))
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let error = item
            .get("error")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(expected_org) = self.resolve_and_check_org(active_org, env_org) else {
            return;
        };
        match state {
            "ready" => {
                if let Some(arr) = item.get("notifications").and_then(Json::as_array) {
                    let mut parsed: Vec<OrgNotificationItem> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value::<OrgNotificationItem>(v.clone()).ok())
                        .filter(|n| {
                            !n.id.is_empty()
                                && expected_org
                                    .as_deref()
                                    .is_none_or(|org| n.payload_org_id().is_none_or(|porg| porg == org))
                        })
                        .collect();
                    parsed.sort_by(|a, b| {
                        b.created_at_ms()
                            .cmp(&a.created_at_ms())
                            .then_with(|| b.id.cmp(&a.id))
                    });
                    *self.inbox_notifications.borrow_mut() = parsed;
                }
                if let Some(count) = item
                    .get("unreadCount")
                    .or_else(|| item.get("unread_count"))
                    .and_then(Json::as_u64)
                {
                    self.inbox_unread_count.set(count);
                }
                if let Some(arr) = item.get("visits").and_then(Json::as_array) {
                    let parsed: Vec<ChatVisitItem> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value::<ChatVisitItem>(v.clone()).ok())
                        .filter(|v| !v.chat_id.is_empty())
                        .collect();
                    *self.inbox_visits.borrow_mut() = parsed;
                }
                if let Some(seq) = item
                    .get("syncSeq")
                    .or_else(|| item.get("sync_seq"))
                    .and_then(Json::as_u64)
                {
                    let next = self.inbox_sync_seq.get().max(seq);
                    self.inbox_sync_seq.set(next);
                } else {
                    self.inbox_sync_seq
                        .set(self.inbox_sync_seq.get().saturating_add(1));
                }
                *self.inbox_last_sync.borrow_mut() = item
                    .get("lastSync")
                    .or_else(|| item.get("last_sync"))
                    .filter(|v| v.is_object())
                    .cloned();
                *self.inbox_error.borrow_mut() = None;
                *self.inbox_state.borrow_mut() = "ready";
                self.inbox_retries.set(0);
                self.publish_inbox();
                self.publish_visits();
            }
            "loading" => {
                *self.inbox_error.borrow_mut() = None;
                *self.inbox_state.borrow_mut() = "loading";
                self.publish_inbox();
                self.publish_visits();
            }
            "disconnected" => {
                *self.inbox_error.borrow_mut() = error.map(str::to_string);
                *self.inbox_state.borrow_mut() = "disconnected";
                self.publish_inbox();
                self.publish_visits();
            }
            other => {
                let revoked = other == "idle"
                    || error.is_some_and(|e| {
                        let lower = e.to_ascii_lowercase();
                        lower.contains("revoked") || lower.contains("forbidden")
                    });
                if revoked {
                    self.inbox_notifications.borrow_mut().clear();
                    self.inbox_unread_count.set(0);
                    self.inbox_visits.borrow_mut().clear();
                }
                *self.inbox_error.borrow_mut() = error.map(str::to_string);
                *self.inbox_state.borrow_mut() = other;
                self.publish_inbox();
                self.publish_visits();
            }
        }
    }

    fn upsert_comment(&self, comment: ChatComment) {
        if comment.id.is_empty() || self.active_chat.borrow().as_deref() != Some(comment.chat_id.as_str()) {
            return;
        }
        let mut comments = self.comments.borrow_mut();
        let existing = comments.iter().find(|c| c.id == comment.id);
        let Some(merged) = merge_chat_comment(existing, comment) else {
            return;
        };
        if let Some(slot) = comments.iter_mut().find(|c| c.id == merged.id) {
            *slot = merged;
        } else {
            comments.push(merged);
        }
        comments.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        drop(comments);
        self.publish_comments();
    }

    fn apply_comments_list(&self, chat_id: &str, list: Vec<ChatComment>) {
        if self.active_chat.borrow().as_deref() != Some(chat_id) {
            return;
        }
        let mut merged_map: HashMap<String, ChatComment> = {
            let existing = self.comments.borrow();
            let mut map = HashMap::with_capacity(existing.len().max(list.len()));
            for comment in existing.iter() {
                if !comment.id.is_empty() && (comment.chat_id.is_empty() || comment.chat_id == chat_id) {
                    map.insert(comment.id.clone(), comment.clone());
                }
            }
            map
        };
        for comment in list {
            if comment.id.is_empty() || (!comment.chat_id.is_empty() && comment.chat_id != chat_id) {
                continue;
            }
            if let Some(merged) = merge_chat_comment(merged_map.get(&comment.id), comment) {
                merged_map.insert(merged.id.clone(), merged);
            }
        }
        let mut merged: Vec<ChatComment> = merged_map.into_values().collect();
        merged.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        *self.comments.borrow_mut() = merged;
        *self.comments_error.borrow_mut() = None;
        *self.comments_state.borrow_mut() = "ready";
        self.active_retries.set(0);
        self.publish_comments();
    }

    fn upsert_reaction(&self, reaction: ChatReaction) {
        if reaction.message_id.is_empty()
            || reaction.emoji.is_empty()
            || (!reaction.chat_id.is_empty()
                && self.active_chat.borrow().as_deref() != Some(reaction.chat_id.as_str()))
        {
            return;
        }
        let mut reactions = self.reactions.borrow_mut();
        let key = reaction.key();
        let existing = reactions.iter().find(|r| r.key() == key);
        let Some(merged) = merge_chat_reaction(existing, reaction) else {
            return;
        };
        if let Some(slot) = reactions.iter_mut().find(|r| r.key() == key) {
            *slot = merged;
        } else {
            reactions.push(merged);
        }
        reactions.sort_by(|a, b| {
            a.seq
                .cmp(&b.seq)
                .then_with(|| a.message_id.cmp(&b.message_id))
                .then_with(|| a.user_id.cmp(&b.user_id))
                .then_with(|| a.emoji.cmp(&b.emoji))
        });
        drop(reactions);
        self.publish_reactions();
    }

    fn apply_reactions_list(&self, chat_id: &str, list: Vec<ChatReaction>) {
        if self.active_chat.borrow().as_deref() != Some(chat_id) {
            return;
        }
        let mut merged_map: HashMap<(String, String, String), ChatReaction> = {
            let existing = self.reactions.borrow();
            let mut map = HashMap::with_capacity(existing.len().max(list.len()));
            for reaction in existing.iter() {
                if !reaction.message_id.is_empty()
                    && !reaction.emoji.is_empty()
                    && (reaction.chat_id.is_empty() || reaction.chat_id == chat_id)
                {
                    map.insert(reaction.key(), reaction.clone());
                }
            }
            map
        };
        for reaction in list {
            if reaction.message_id.is_empty()
                || reaction.emoji.is_empty()
                || (!reaction.chat_id.is_empty() && reaction.chat_id != chat_id)
            {
                continue;
            }
            let key = reaction.key();
            if let Some(merged) = merge_chat_reaction(merged_map.get(&key), reaction) {
                merged_map.insert(key, merged);
            }
        }
        let mut merged: Vec<ChatReaction> = merged_map.into_values().collect();
        merged.sort_by(|a, b| {
            a.seq
                .cmp(&b.seq)
                .then_with(|| a.message_id.cmp(&b.message_id))
                .then_with(|| a.user_id.cmp(&b.user_id))
                .then_with(|| a.emoji.cmp(&b.emoji))
        });
        *self.reactions.borrow_mut() = merged;
        *self.reactions_error.borrow_mut() = None;
        *self.reactions_state.borrow_mut() = "ready";
        self.active_retries.set(0);
        self.publish_reactions();
    }

    fn upsert_proposal(&self, proposal: ChatProposal, room_head_seq: u64) {
        if proposal.id.is_empty()
            || (!proposal.chat_id.is_empty()
                && self.active_chat.borrow().as_deref() != Some(proposal.chat_id.as_str()))
        {
            return;
        }
        if room_head_seq > self.proposals_room_head_seq.get() {
            self.proposals_room_head_seq.set(room_head_seq);
        }
        let mut proposals = self.proposals.borrow_mut();
        let existing = proposals.iter().find(|p| p.id == proposal.id);
        let Some(merged) = merge_chat_proposal(existing, proposal) else {
            drop(proposals);
            if room_head_seq > 0 {
                self.publish_proposals();
            }
            return;
        };
        if let Some(slot) = proposals.iter_mut().find(|p| p.id == merged.id) {
            *slot = merged;
        } else {
            proposals.push(merged);
        }
        proposals.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        drop(proposals);
        self.publish_proposals();
    }

    fn apply_proposals_list(&self, chat_id: &str, list: Vec<ChatProposal>, room_head_seq: u64) {
        if self.active_chat.borrow().as_deref() != Some(chat_id) {
            return;
        }
        if room_head_seq > self.proposals_room_head_seq.get() {
            self.proposals_room_head_seq.set(room_head_seq);
        }
        let mut merged_map: HashMap<String, ChatProposal> = {
            let existing = self.proposals.borrow();
            let mut map = HashMap::with_capacity(existing.len().max(list.len()));
            for proposal in existing.iter() {
                if !proposal.id.is_empty()
                    && (proposal.chat_id.is_empty() || proposal.chat_id == chat_id)
                {
                    map.insert(proposal.id.clone(), proposal.clone());
                }
            }
            map
        };
        for proposal in list {
            if proposal.id.is_empty()
                || (!proposal.chat_id.is_empty() && proposal.chat_id != chat_id)
            {
                continue;
            }
            let id = proposal.id.clone();
            if let Some(merged) = merge_chat_proposal(merged_map.get(&id), proposal) {
                merged_map.insert(id, merged);
            }
        }
        let mut merged: Vec<ChatProposal> = merged_map.into_values().collect();
        merged.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        *self.proposals.borrow_mut() = merged;
        *self.proposals_error.borrow_mut() = None;
        *self.proposals_state.borrow_mut() = "ready";
        self.active_retries.set(0);
        self.publish_proposals();
    }

    fn recompute_active_control_grant(&self, chat_id: &str, hinted: Option<ChatControlGrant>) {
        let supports = self.control_grants_supports.get();
        let share = self.shares.borrow().get(chat_id).cloned();
        if !supports
            || share.as_ref().is_some_and(|s| {
                s.frozen
                    || s.archived
                    || s.role != "viewer"
                    || !s.supports_control_grants
                    || s.owner_driven_reason.as_deref().is_some_and(|r| !r.is_empty())
            })
        {
            *self.control_grants_active.borrow_mut() = None;
            return;
        }
        let now_ms = current_epoch_ms();
        if let Some(hint) = hinted
            && hint.is_active_at(now_ms)
        {
            *self.control_grants_active.borrow_mut() = Some(hint);
            return;
        }
        let current_uid = crate::auth::signed_in().map(|(u, _)| u);
        let picked = current_uid.and_then(|uid| {
            self.control_grants
                .borrow()
                .iter()
                .filter(|g| g.requester_user_id == uid && g.is_active_at(now_ms))
                .max_by_key(|g| g.watermark())
                .cloned()
        });
        *self.control_grants_active.borrow_mut() = picked;
    }

    fn upsert_control_grant(&self, grant: ChatControlGrant) {
        if grant.id.is_empty()
            || (!grant.chat_id.is_empty()
                && self.active_chat.borrow().as_deref() != Some(grant.chat_id.as_str()))
        {
            return;
        }
        let chat_id = self.active_chat.borrow().clone().unwrap_or_else(|| grant.chat_id.clone());
        let mut grants = self.control_grants.borrow_mut();
        let existing = grants.iter().find(|g| g.id == grant.id);
        let Some(merged) = merge_chat_control_grant(existing, grant) else {
            return;
        };
        if let Some(slot) = grants.iter_mut().find(|g| g.id == merged.id) {
            *slot = merged;
        } else {
            grants.push(merged);
        }
        grants.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        drop(grants);
        self.recompute_active_control_grant(&chat_id, None);
        self.publish_control_grants();
    }

    fn apply_control_grants_list(
        &self,
        chat_id: &str,
        list: Vec<ChatControlGrant>,
        active_grant: Option<ChatControlGrant>,
        supports_control_grants: bool,
    ) {
        if self.active_chat.borrow().as_deref() != Some(chat_id) {
            return;
        }
        let mut merged_map: HashMap<String, ChatControlGrant> = {
            let existing = self.control_grants.borrow();
            let mut map = HashMap::with_capacity(existing.len().max(list.len()));
            for grant in existing.iter() {
                if !grant.id.is_empty() && (grant.chat_id.is_empty() || grant.chat_id == chat_id) {
                    map.insert(grant.id.clone(), grant.clone());
                }
            }
            map
        };
        for grant in list {
            if grant.id.is_empty() || (!grant.chat_id.is_empty() && grant.chat_id != chat_id) {
                continue;
            }
            let id = grant.id.clone();
            if let Some(merged) = merge_chat_control_grant(merged_map.get(&id), grant) {
                merged_map.insert(id, merged);
            }
        }
        let mut merged: Vec<ChatControlGrant> = merged_map.into_values().collect();
        merged.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        *self.control_grants.borrow_mut() = merged;
        self.control_grants_supports.set(supports_control_grants);
        *self.control_grants_error.borrow_mut() = None;
        *self.control_grants_state.borrow_mut() = "ready";
        self.active_retries.set(0);
        self.recompute_active_control_grant(chat_id, active_grant);
        self.publish_control_grants();
    }

    fn active_control_grant_scope(&self, chat_id: &str) -> Option<String> {
        if self.active_chat.borrow().as_deref() != Some(chat_id) {
            return None;
        }
        if *self.control_grants_state.borrow() != "ready" || !self.control_grants_supports.get() {
            return None;
        }
        let share = self.shares.borrow().get(chat_id).cloned()?;
        if share.frozen
            || share.archived
            || share.role != "viewer"
            || !share.supports_control_grants
            || share.owner_driven_reason.as_deref().is_some_and(|r| !r.is_empty())
        {
            return None;
        }
        let now_ms = current_epoch_ms();
        let active = self.control_grants_active.borrow();
        let grant = active.as_ref()?;
        if grant.chat_id == chat_id && grant.is_active_at(now_ms) {
            Some(grant.scope.clone())
        } else {
            None
        }
    }

    fn handle_shares_frame(&self, item: &Json, active_org: Option<&str>) {
        if matches!(
            item.get("type").and_then(Json::as_str),
            Some("share_remove" | "share_removed")
        ) {
            let env_org = item
                .get("orgId")
                .or_else(|| item.get("org_id"))
                .and_then(Json::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if self.resolve_and_check_org(active_org, env_org).is_none() {
                return;
            }
            if let Some(chat_id) = item
                .get("chatId")
                .or_else(|| item.get("chat_id"))
                .and_then(Json::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let acl_version = item
                    .get("aclVersion")
                    .or_else(|| item.get("acl_version"))
                    .and_then(Json::as_i64);
                let reason = item
                    .get("reason")
                    .and_then(Json::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let child_ids: Vec<String> = item
                    .get("childChatIds")
                    .or_else(|| item.get("child_chat_ids"))
                    .and_then(Json::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Json::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                self.remove_share(chat_id, acl_version, reason, &child_ids);
            }
            return;
        }
        let Some(env) = parse_envelope(item, &["shares", "items"]) else {
            return;
        };
        let Some(expected_org) = self.resolve_and_check_org(active_org, env.org_id) else {
            return;
        };
        match env.state {
            "ready" => {
                if let Some(arr) = env.items {
                    let parsed: Vec<ShareSummary> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value::<ShareSummary>(v.clone()).ok())
                        .collect();
                    self.apply_shares_list(parsed, expected_org.as_deref());
                } else {
                    *self.shares_error.borrow_mut() = None;
                    *self.shares_state.borrow_mut() = "ready";
                    self.shares_retries.set(0);
                    self.publish_shares();
                    crate::chat::refresh_sessions();
                }
            }
            "loading" => {
                *self.shares_error.borrow_mut() = None;
                *self.shares_state.borrow_mut() = "loading";
                self.publish_shares();
            }
            "disconnected" => {
                *self.shares_error.borrow_mut() = env.error.map(str::to_string);
                *self.shares_state.borrow_mut() = "disconnected";
                self.publish_shares();
            }
            other => {
                *self.shares_error.borrow_mut() = env.error.map(str::to_string);
                *self.shares_state.borrow_mut() = other;
                self.publish_shares();
            }
        }
    }

    fn handle_presence_frame(&self, chat_id: &str, item: &Json, active_org: Option<&str>) {
        if self.active_chat.borrow().as_deref() != Some(chat_id) {
            return;
        }
        let Some(env) = parse_envelope(item, &["presence", "members", "items"]) else {
            return;
        };
        if env.chat_id.is_some_and(|id| id != chat_id) {
            return;
        }
        if self.resolve_and_check_org(active_org, env.org_id).is_none() {
            return;
        }
        match env.state {
            "ready" => {
                if let Some(arr) = env.items {
                    let parsed: Vec<PresenceMember> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value::<PresenceMember>(v.clone()).ok())
                        .filter(|p| !p.user_id.is_empty() && p.state != "left")
                        .collect();
                    *self.presence.borrow_mut() = parsed;
                }
                *self.presence_error.borrow_mut() = None;
                *self.presence_state.borrow_mut() = "ready";
                self.active_retries.set(0);
                self.publish_presence();
            }
            "loading" => {
                *self.presence_error.borrow_mut() = None;
                *self.presence_state.borrow_mut() = "loading";
                self.publish_presence();
            }
            other => {
                self.presence.borrow_mut().clear();
                *self.presence_error.borrow_mut() = env.error.map(str::to_string);
                *self.presence_state.borrow_mut() = other;
                self.publish_presence();
            }
        }
    }

    fn handle_pane_presence_frame(&self, chat_id: &str, item: &Json, active_org: Option<&str>) {
        if !self.pane_presence.borrow().contains_key(chat_id) {
            return;
        }
        let Some(env) = parse_envelope(item, &["presence", "members", "items"]) else {
            return;
        };
        if env.chat_id.is_some_and(|id| id != chat_id) {
            return;
        }
        if self.resolve_and_check_org(active_org, env.org_id).is_none() {
            return;
        }
        {
            let mut slots = self.pane_presence.borrow_mut();
            let Some(slot) = slots.get_mut(chat_id) else {
                return;
            };
            match env.state {
                "ready" => {
                    if let Some(arr) = env.items {
                        slot.members = arr
                            .iter()
                            .filter_map(|v| serde_json::from_value::<PresenceMember>(v.clone()).ok())
                            .filter(|p| !p.user_id.is_empty() && p.state != "left")
                            .collect();
                    }
                    slot.error = None;
                    slot.state = "ready";
                }
                "loading" => {
                    slot.error = None;
                    slot.state = "loading";
                }
                other => {
                    slot.members.clear();
                    slot.error = env.error.map(str::to_string);
                    slot.state = other;
                }
            }
        }
        self.publish_pane_presence();
    }

    fn watch_pane_presence_slot(self: &Rc<Self>, rpc: &Rpc, chat_id: &str, epoch: u64) {
        if self.epoch.get() != epoch || rpc.is_closed() || !self.pane_presence.borrow().contains_key(chat_id) {
            return;
        }
        let chat = chat_id.to_string();
        let weak_p = Rc::downgrade(self);
        let ended_p = weak_p.clone();
        let chat_p = chat.clone();
        let chat_pe = chat.clone();
        let watch = rpc.watch_ending(
            "WatchChatPresence",
            json!({ "chatId": chat_id }),
            move |item| {
                let Some(me) = weak_p.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                me.handle_pane_presence_frame(&chat_p, &item, engine::get().active_org().as_deref());
            },
            move |why| {
                let Some(me) = ended_p.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                let changed = {
                    let mut slots = me.pane_presence.borrow_mut();
                    if let Some(slot) = slots.get_mut(&chat_pe) {
                        slot.watch = None;
                        let next_state = end_state(&why);
                        slot.members.clear();
                        slot.error = matches!(next_state, "failed" | "disconnected")
                            .then(|| why.clone())
                            .filter(|s| !s.is_empty());
                        slot.state = next_state;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    me.publish_pane_presence();
                }
            },
        );
        if let Some(slot) = self.pane_presence.borrow_mut().get_mut(chat_id) {
            slot.watch = Some(watch);
        }
    }

    fn set_pane_presence_chats(self: &Rc<Self>, chat_ids: Vec<String>) {
        let mut next_order: Vec<String> = Vec::new();
        for raw in chat_ids {
            let trimmed = raw.trim();
            if trimmed.is_empty() || next_order.iter().any(|id| id == trimmed) {
                continue;
            }
            next_order.push(trimmed.to_string());
            if next_order.len() >= MAX_PANE_PRESENCE {
                break;
            }
        }
        if *self.pane_presence_order.borrow() == next_order {
            return;
        }
        let mut added: Vec<String> = Vec::new();
        {
            let mut slots = self.pane_presence.borrow_mut();
            slots.retain(|id, _| next_order.iter().any(|keep| keep == id));
            for id in &next_order {
                if !slots.contains_key(id) {
                    slots.insert(id.clone(), PanePresenceSlot::default());
                    added.push(id.clone());
                }
            }
        }
        *self.pane_presence_order.borrow_mut() = next_order;
        self.publish_pane_presence();
        if !added.is_empty()
            && let Some(rpc) = engine::get().current().filter(|r| !r.is_closed())
        {
            let epoch = self.epoch.get();
            for id in added {
                self.watch_pane_presence_slot(&rpc, &id, epoch);
            }
        }
    }

    fn rewatch_pane_presence(self: &Rc<Self>, rpc: &Rpc, epoch: u64) {
        let ids = self.pane_presence_order.borrow().clone();
        for id in ids {
            self.watch_pane_presence_slot(rpc, &id, epoch);
        }
    }

    fn handle_comments_frame(&self, chat_id: &str, item: &Json, active_org: Option<&str>) {
        if self.active_chat.borrow().as_deref() != Some(chat_id) {
            return;
        }
        let Some(env) = parse_envelope(item, &["comments", "items"]) else {
            return;
        };
        if env.chat_id.is_some_and(|id| id != chat_id) {
            return;
        }
        if self.resolve_and_check_org(active_org, env.org_id).is_none() {
            return;
        }
        match env.state {
            "ready" => {
                if let Some(arr) = env.items {
                    let parsed: Vec<ChatComment> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value::<ChatComment>(v.clone()).ok())
                        .filter(|c| !c.id.is_empty() && (c.chat_id.is_empty() || c.chat_id == chat_id))
                        .collect();
                    self.apply_comments_list(chat_id, parsed);
                } else {
                    *self.comments_error.borrow_mut() = None;
                    *self.comments_state.borrow_mut() = "ready";
                    self.active_retries.set(0);
                    self.publish_comments();
                }
            }
            "loading" => {
                *self.comments_error.borrow_mut() = None;
                *self.comments_state.borrow_mut() = "loading";
                self.publish_comments();
            }
            "disconnected" => {
                *self.comments_error.borrow_mut() = env.error.map(str::to_string);
                *self.comments_state.borrow_mut() = "disconnected";
                self.publish_comments();
            }
            other => {
                if other == "idle" {
                    self.comments.borrow_mut().clear();
                }
                *self.comments_error.borrow_mut() = env.error.map(str::to_string);
                *self.comments_state.borrow_mut() = other;
                self.publish_comments();
            }
        }
    }

    fn handle_reactions_frame(&self, chat_id: &str, item: &Json, active_org: Option<&str>) {
        if self.active_chat.borrow().as_deref() != Some(chat_id) {
            return;
        }
        let Some(env) = parse_envelope(item, &["reactions", "items"]) else {
            return;
        };
        if env.chat_id.is_some_and(|id| id != chat_id) {
            return;
        }
        if self.resolve_and_check_org(active_org, env.org_id).is_none() {
            return;
        }
        match env.state {
            "ready" => {
                if let Some(arr) = env.items {
                    let parsed: Vec<ChatReaction> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value::<ChatReaction>(v.clone()).ok())
                        .filter(|r| {
                            !r.message_id.is_empty()
                                && !r.emoji.is_empty()
                                && (r.chat_id.is_empty() || r.chat_id == chat_id)
                        })
                        .collect();
                    self.apply_reactions_list(chat_id, parsed);
                } else {
                    *self.reactions_error.borrow_mut() = None;
                    *self.reactions_state.borrow_mut() = "ready";
                    self.active_retries.set(0);
                    self.publish_reactions();
                }
            }
            "loading" => {
                *self.reactions_error.borrow_mut() = None;
                *self.reactions_state.borrow_mut() = "loading";
                self.publish_reactions();
            }
            "disconnected" => {
                *self.reactions_error.borrow_mut() = env.error.map(str::to_string);
                *self.reactions_state.borrow_mut() = "disconnected";
                self.publish_reactions();
            }
            other => {
                if other == "idle" {
                    self.reactions.borrow_mut().clear();
                }
                *self.reactions_error.borrow_mut() = env.error.map(str::to_string);
                *self.reactions_state.borrow_mut() = other;
                self.publish_reactions();
            }
        }
    }

    fn handle_proposals_frame(&self, chat_id: &str, item: &Json, active_org: Option<&str>) {
        if self.active_chat.borrow().as_deref() != Some(chat_id) {
            return;
        }
        let Some(env) = parse_envelope(item, &["proposals", "items"]) else {
            return;
        };
        if env.chat_id.is_some_and(|id| id != chat_id) {
            return;
        }
        if self.resolve_and_check_org(active_org, env.org_id).is_none() {
            return;
        }
        let room_head = item
            .get("currentRoomHeadSeq")
            .or_else(|| item.get("current_room_head_seq"))
            .and_then(Json::as_u64)
            .unwrap_or(0);
        match env.state {
            "ready" => {
                if let Some(arr) = env.items {
                    let parsed: Vec<ChatProposal> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value::<ChatProposal>(v.clone()).ok())
                        .filter(|p| {
                            !p.id.is_empty() && (p.chat_id.is_empty() || p.chat_id == chat_id)
                        })
                        .collect();
                    self.apply_proposals_list(chat_id, parsed, room_head);
                } else {
                    if room_head > self.proposals_room_head_seq.get() {
                        self.proposals_room_head_seq.set(room_head);
                    }
                    *self.proposals_error.borrow_mut() = None;
                    *self.proposals_state.borrow_mut() = "ready";
                    self.active_retries.set(0);
                    self.publish_proposals();
                }
            }
            "loading" => {
                *self.proposals_error.borrow_mut() = None;
                *self.proposals_state.borrow_mut() = "loading";
                self.publish_proposals();
            }
            "disconnected" => {
                *self.proposals_error.borrow_mut() = env.error.map(str::to_string);
                *self.proposals_state.borrow_mut() = "disconnected";
                self.publish_proposals();
            }
            other => {
                if other == "idle" {
                    self.proposals.borrow_mut().clear();
                    self.proposals_room_head_seq.set(0);
                }
                *self.proposals_error.borrow_mut() = env.error.map(str::to_string);
                *self.proposals_state.borrow_mut() = other;
                self.publish_proposals();
            }
        }
    }

    fn handle_control_grants_frame(&self, chat_id: &str, item: &Json, active_org: Option<&str>) {
        if self.active_chat.borrow().as_deref() != Some(chat_id) {
            return;
        }
        let Some(env) = parse_envelope(item, &["grants", "items"]) else {
            return;
        };
        if env.chat_id.is_some_and(|id| id != chat_id) {
            return;
        }
        if self.resolve_and_check_org(active_org, env.org_id).is_none() {
            return;
        }
        let supports = item
            .get("supportsControlGrants")
            .or_else(|| item.get("supports_control_grants"))
            .and_then(Json::as_bool)
            .unwrap_or_else(|| {
                self.shares
                    .borrow()
                    .get(chat_id)
                    .is_some_and(|s| s.supports_control_grants)
            });
        let active_grant: Option<ChatControlGrant> = item
            .get("activeGrant")
            .or_else(|| item.get("active_grant"))
            .filter(|v| v.is_object())
            .and_then(|v| serde_json::from_value::<ChatControlGrant>(v.clone()).ok())
            .filter(|g| !g.id.is_empty());
        match env.state {
            "ready" => {
                if let Some(arr) = env.items {
                    let parsed: Vec<ChatControlGrant> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value::<ChatControlGrant>(v.clone()).ok())
                        .filter(|g| !g.id.is_empty() && (g.chat_id.is_empty() || g.chat_id == chat_id))
                        .collect();
                    self.apply_control_grants_list(chat_id, parsed, active_grant, supports);
                } else {
                    self.control_grants_supports.set(supports);
                    *self.control_grants_error.borrow_mut() = None;
                    *self.control_grants_state.borrow_mut() = "ready";
                    self.active_retries.set(0);
                    self.recompute_active_control_grant(chat_id, active_grant);
                    self.publish_control_grants();
                }
            }
            "loading" => {
                *self.control_grants_error.borrow_mut() = None;
                *self.control_grants_state.borrow_mut() = "loading";
                self.publish_control_grants();
            }
            "disconnected" => {
                *self.control_grants_error.borrow_mut() = env.error.map(str::to_string);
                *self.control_grants_state.borrow_mut() = "disconnected";
                self.publish_control_grants();
            }
            other => {
                if other == "idle" {
                    self.control_grants.borrow_mut().clear();
                    *self.control_grants_active.borrow_mut() = None;
                    self.control_grants_supports.set(false);
                }
                *self.control_grants_error.borrow_mut() = env.error.map(str::to_string);
                *self.control_grants_state.borrow_mut() = other;
                self.publish_control_grants();
            }
        }
    }

    fn check_scope(
        &self,
        req_epoch: u64,
        req_org: &Option<String>,
        current_org: Option<&str>,
        share_org_id: Option<&str>,
    ) -> Result<(), String> {
        if self.epoch.get() != req_epoch {
            return Err("stale".to_string());
        }
        if req_org.as_deref() != current_org {
            return Err("stale".to_string());
        }
        if let (Some(active), Some(share_org)) = (current_org, share_org_id.filter(|s| !s.is_empty()))
            && active != share_org
        {
            return Err("stale".to_string());
        }
        Ok(())
    }

    fn apply_share_answer(
        &self,
        answer: &Json,
        req_epoch: u64,
        req_org: &Option<String>,
        current_org: Option<&str>,
    ) -> Result<Value, String> {
        self.check_scope(req_epoch, req_org, current_org, None)?;
        if let Some(share) = parse_share_answer(answer) {
            self.check_scope(req_epoch, req_org, current_org, Some(share.org_id.as_str()))?;
            let value = share_value(&share);
            self.upsert_share(share);
            Ok(Value::record([("share", value)]))
        } else {
            Ok(Value::record([("share", Value::Nil)]))
        }
    }

    fn apply_comment_answer(
        &self,
        answer: &Json,
        req_epoch: u64,
        req_org: &Option<String>,
        current_org: Option<&str>,
        fallback_ok: bool,
    ) -> Result<Value, String> {
        self.check_scope(req_epoch, req_org, current_org, None)?;
        if let Some(comment) = parse_comment_answer(answer) {
            let value = comment_value(&comment);
            self.upsert_comment(comment);
            Ok(Value::record([("comment", value)]))
        } else if fallback_ok {
            Ok(Value::record([("ok", Value::Bool(true))]))
        } else {
            Ok(Value::record([("comment", Value::Nil)]))
        }
    }

    fn apply_reaction_answer(
        &self,
        answer: &Json,
        req_epoch: u64,
        req_org: &Option<String>,
        current_org: Option<&str>,
    ) -> Result<Value, String> {
        self.check_scope(req_epoch, req_org, current_org, None)?;
        if let Some(reaction) = parse_reaction_answer(answer) {
            let value = reaction_value(&reaction);
            self.upsert_reaction(reaction);
            Ok(Value::record([("ok", Value::Bool(true)), ("reaction", value)]))
        } else {
            Ok(Value::record([("ok", Value::Bool(true)), ("reaction", Value::Nil)]))
        }
    }

    fn apply_proposal_answer(
        &self,
        answer: &Json,
        req_epoch: u64,
        req_org: &Option<String>,
        current_org: Option<&str>,
    ) -> Result<Value, String> {
        self.check_scope(req_epoch, req_org, current_org, None)?;
        let duplicate = answer
            .get("duplicate")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let changed = answer
            .get("changed")
            .and_then(Json::as_bool)
            .unwrap_or(!duplicate);
        let idempotent = answer
            .get("idempotent")
            .and_then(Json::as_bool)
            .unwrap_or(duplicate);
        if let Some((proposal, room_head)) = parse_proposal_answer(answer) {
            let value = proposal_value(&proposal);
            self.upsert_proposal(proposal, room_head);
            Ok(Value::record([
                ("ok", Value::Bool(true)),
                ("proposal", value),
                ("duplicate", Value::Bool(duplicate)),
                ("changed", Value::Bool(changed)),
                ("idempotent", Value::Bool(idempotent)),
                ("current_room_head_seq", Value::from(room_head as f64)),
            ]))
        } else {
            Ok(Value::record([("ok", Value::Bool(true)), ("proposal", Value::Nil)]))
        }
    }

    fn apply_control_grant_answer(
        &self,
        answer: &Json,
        req_epoch: u64,
        req_org: &Option<String>,
        current_org: Option<&str>,
    ) -> Result<Value, String> {
        self.check_scope(req_epoch, req_org, current_org, None)?;
        let changed = answer
            .get("changed")
            .and_then(Json::as_bool)
            .unwrap_or(true);
        let idempotent = answer
            .get("idempotent")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        if let Some(grant) = parse_control_grant_answer(answer) {
            let value = control_grant_value(&grant);
            self.upsert_control_grant(grant);
            Ok(Value::record([
                ("ok", Value::Bool(true)),
                ("grant", value),
                ("changed", Value::Bool(changed)),
                ("idempotent", Value::Bool(idempotent)),
            ]))
        } else {
            Ok(Value::record([("ok", Value::Bool(true)), ("grant", Value::Nil)]))
        }
    }

    fn watch_shares(self: &Rc<Self>, rpc: &Rpc, epoch: u64) {
        if self.epoch.get() != epoch || rpc.is_closed() {
            return;
        }
        *self.shares_error.borrow_mut() = None;
        *self.shares_state.borrow_mut() = "loading";
        self.publish_shares();

        let weak = Rc::downgrade(self);
        let ended = weak.clone();
        let watch = rpc.watch_ending(
            "WatchSharedChats",
            json!({}),
            move |item| {
                let Some(me) = weak.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                me.handle_shares_frame(&item, engine::get().active_org().as_deref());
            },
            move |why| {
                let Some(me) = ended.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                *me.shares_watch.borrow_mut() = None;
                if setup_incomplete(&why) && me.shares_retries.get() < MAX_SETUP_RETRIES {
                    me.shares_retries.set(me.shares_retries.get() + 1);
                    let retry = Rc::downgrade(&me);
                    engine::get().spawn(async move {
                        set_up().await;
                        let Some(me) = retry.upgrade() else { return };
                        if me.epoch.get() == epoch {
                            if let Some(rpc) = engine::get().current() {
                                me.watch_shares(&rpc, epoch);
                            }
                        }
                    });
                    return;
                }
                let next_state = end_state(&why);
                *me.shares_error.borrow_mut() = matches!(next_state, "failed" | "disconnected")
                    .then(|| why.clone())
                    .filter(|s| !s.is_empty());
                *me.shares_state.borrow_mut() = next_state;
                me.publish_shares();
            },
        );
        *self.shares_watch.borrow_mut() = Some(watch);
    }

    fn watch_inbox(self: &Rc<Self>, rpc: &Rpc, epoch: u64) {
        if self.epoch.get() != epoch || rpc.is_closed() {
            return;
        }
        *self.inbox_error.borrow_mut() = None;
        *self.inbox_state.borrow_mut() = "loading";
        self.publish_inbox();
        self.publish_visits();

        let weak = Rc::downgrade(self);
        let ended = weak.clone();
        let watch = rpc.watch_ending(
            "WatchOrgInbox",
            json!({}),
            move |item| {
                let Some(me) = weak.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                me.handle_inbox_frame(&item, engine::get().active_org().as_deref());
            },
            move |why| {
                let Some(me) = ended.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                *me.inbox_watch.borrow_mut() = None;
                if setup_incomplete(&why) && me.inbox_retries.get() < MAX_SETUP_RETRIES {
                    me.inbox_retries.set(me.inbox_retries.get() + 1);
                    let retry = Rc::downgrade(&me);
                    engine::get().spawn(async move {
                        set_up().await;
                        let Some(me) = retry.upgrade() else { return };
                        if me.epoch.get() == epoch {
                            if let Some(rpc) = engine::get().current() {
                                me.watch_inbox(&rpc, epoch);
                            }
                        }
                    });
                    return;
                }
                let next_state = end_state(&why);
                if next_state == "idle" {
                    me.inbox_notifications.borrow_mut().clear();
                    me.inbox_unread_count.set(0);
                    me.inbox_visits.borrow_mut().clear();
                }
                *me.inbox_error.borrow_mut() = matches!(next_state, "failed" | "disconnected")
                    .then(|| why.clone())
                    .filter(|s| !s.is_empty());
                *me.inbox_state.borrow_mut() = next_state;
                me.publish_inbox();
                me.publish_visits();
            },
        );
        *self.inbox_watch.borrow_mut() = Some(watch);
    }

    fn retry_inbox(self: &Rc<Self>) {
        *self.inbox_watch.borrow_mut() = None;
        self.inbox_retries.set(0);
        *self.inbox_error.borrow_mut() = None;
        if let Some(rpc) = engine::get().current().filter(|r| !r.is_closed()) {
            self.watch_inbox(&rpc, self.epoch.get());
        } else {
            *self.inbox_state.borrow_mut() = if engine::get().unreachable() {
                "disconnected"
            } else {
                "loading"
            };
            self.publish_inbox();
            self.publish_visits();
        }
    }

    fn watch_active(self: &Rc<Self>, rpc: &Rpc, chat_id: &str, epoch: u64) {
        if self.epoch.get() != epoch || rpc.is_closed() || self.active_chat.borrow().as_deref() != Some(chat_id) {
            return;
        }
        *self.watching_chat.borrow_mut() = Some(chat_id.to_string());
        *self.presence_error.borrow_mut() = None;
        *self.comments_error.borrow_mut() = None;
        *self.reactions_error.borrow_mut() = None;
        *self.proposals_error.borrow_mut() = None;
        *self.control_grants_error.borrow_mut() = None;
        *self.presence_state.borrow_mut() = "loading";
        *self.comments_state.borrow_mut() = "loading";
        *self.reactions_state.borrow_mut() = "loading";
        *self.proposals_state.borrow_mut() = "loading";
        *self.control_grants_state.borrow_mut() = "loading";
        self.batch(|| {
            self.publish_presence();
            self.publish_pane_presence();
            self.publish_comments();
            self.publish_reactions();
            self.publish_proposals();
            self.publish_control_grants();
        });

        let chat = chat_id.to_string();
        let weak_p = Rc::downgrade(self);
        let ended_p = weak_p.clone();
        let chat_p = chat.clone();
        let chat_pe = chat.clone();
        let presence_watch = rpc.watch_ending(
            "WatchChatPresence",
            json!({ "chatId": chat_id }),
            move |item| {
                let Some(me) = weak_p.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                me.handle_presence_frame(&chat_p, &item, engine::get().active_org().as_deref());
            },
            move |why| {
                let Some(me) = ended_p.upgrade() else { return };
                if me.epoch.get() != epoch || me.active_chat.borrow().as_deref() != Some(chat_pe.as_str()) {
                    return;
                }
                *me.presence_watch.borrow_mut() = None;
                if setup_incomplete(&why) && me.active_retries.get() < MAX_SETUP_RETRIES {
                    me.schedule_active_retry(&chat_pe, epoch);
                    return;
                }
                let next_state = end_state(&why);
                me.presence.borrow_mut().clear();
                *me.presence_error.borrow_mut() = matches!(next_state, "failed" | "disconnected")
                    .then(|| why.clone())
                    .filter(|s| !s.is_empty());
                *me.presence_state.borrow_mut() = next_state;
                me.publish_presence();
            },
        );

        let weak_c = Rc::downgrade(self);
        let ended_c = weak_c.clone();
        let chat_c = chat.clone();
        let chat_ce = chat.clone();
        let comments_watch = rpc.watch_ending(
            "WatchChatComments",
            json!({ "chatId": chat_id }),
            move |item| {
                let Some(me) = weak_c.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                me.handle_comments_frame(&chat_c, &item, engine::get().active_org().as_deref());
            },
            move |why| {
                let Some(me) = ended_c.upgrade() else { return };
                if me.epoch.get() != epoch || me.active_chat.borrow().as_deref() != Some(chat_ce.as_str()) {
                    return;
                }
                *me.comments_watch.borrow_mut() = None;
                if setup_incomplete(&why) && me.active_retries.get() < MAX_SETUP_RETRIES {
                    me.schedule_active_retry(&chat_ce, epoch);
                    return;
                }
                let next_state = end_state(&why);
                if next_state == "idle" {
                    me.comments.borrow_mut().clear();
                }
                *me.comments_error.borrow_mut() = matches!(next_state, "failed" | "disconnected")
                    .then(|| why.clone())
                    .filter(|s| !s.is_empty());
                *me.comments_state.borrow_mut() = next_state;
                me.publish_comments();
            },
        );

        let weak_r = Rc::downgrade(self);
        let ended_r = weak_r.clone();
        let chat_r = chat.clone();
        let chat_re = chat.clone();
        let reactions_watch = rpc.watch_ending(
            "WatchChatReactions",
            json!({ "chatId": chat_id }),
            move |item| {
                let Some(me) = weak_r.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                me.handle_reactions_frame(&chat_r, &item, engine::get().active_org().as_deref());
            },
            move |why| {
                let Some(me) = ended_r.upgrade() else { return };
                if me.epoch.get() != epoch || me.active_chat.borrow().as_deref() != Some(chat_re.as_str()) {
                    return;
                }
                *me.reactions_watch.borrow_mut() = None;
                if setup_incomplete(&why) && me.active_retries.get() < MAX_SETUP_RETRIES {
                    me.schedule_active_retry(&chat_re, epoch);
                    return;
                }
                let next_state = end_state(&why);
                if next_state == "idle" {
                    me.reactions.borrow_mut().clear();
                }
                *me.reactions_error.borrow_mut() = matches!(next_state, "failed" | "disconnected")
                    .then(|| why.clone())
                    .filter(|s| !s.is_empty());
                *me.reactions_state.borrow_mut() = next_state;
                me.publish_reactions();
            },
        );

        let weak_pr = Rc::downgrade(self);
        let ended_pr = weak_pr.clone();
        let chat_pr = chat.clone();
        let chat_pre = chat.clone();
        let proposals_watch = rpc.watch_ending(
            "WatchChatProposals",
            json!({ "chatId": chat_id }),
            move |item| {
                let Some(me) = weak_pr.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                me.handle_proposals_frame(&chat_pr, &item, engine::get().active_org().as_deref());
            },
            move |why| {
                let Some(me) = ended_pr.upgrade() else { return };
                if me.epoch.get() != epoch
                    || me.active_chat.borrow().as_deref() != Some(chat_pre.as_str())
                {
                    return;
                }
                *me.proposals_watch.borrow_mut() = None;
                if setup_incomplete(&why) && me.active_retries.get() < MAX_SETUP_RETRIES {
                    me.schedule_active_retry(&chat_pre, epoch);
                    return;
                }
                let next_state = end_state(&why);
                if next_state == "idle" {
                    me.proposals.borrow_mut().clear();
                    me.proposals_room_head_seq.set(0);
                }
                *me.proposals_error.borrow_mut() = matches!(next_state, "failed" | "disconnected")
                    .then(|| why.clone())
                    .filter(|s| !s.is_empty());
                *me.proposals_state.borrow_mut() = next_state;
                me.publish_proposals();
            },
        );

        let weak_cg = Rc::downgrade(self);
        let ended_cg = weak_cg.clone();
        let chat_cg = chat.clone();
        let chat_cge = chat.clone();
        let control_grants_watch = rpc.watch_ending(
            "WatchChatControlGrants",
            json!({ "chatId": chat_id }),
            move |item| {
                let Some(me) = weak_cg.upgrade() else { return };
                if me.epoch.get() != epoch {
                    return;
                }
                me.handle_control_grants_frame(
                    &chat_cg,
                    &item,
                    engine::get().active_org().as_deref(),
                );
            },
            move |why| {
                let Some(me) = ended_cg.upgrade() else { return };
                if me.epoch.get() != epoch
                    || me.active_chat.borrow().as_deref() != Some(chat_cge.as_str())
                {
                    return;
                }
                *me.control_grants_watch.borrow_mut() = None;
                if setup_incomplete(&why) && me.active_retries.get() < MAX_SETUP_RETRIES {
                    me.schedule_active_retry(&chat_cge, epoch);
                    return;
                }
                let next_state = end_state(&why);
                if next_state == "idle" {
                    me.control_grants.borrow_mut().clear();
                    *me.control_grants_active.borrow_mut() = None;
                    me.control_grants_supports.set(false);
                }
                *me.control_grants_error.borrow_mut() = matches!(next_state, "failed" | "disconnected")
                    .then(|| why.clone())
                    .filter(|s| !s.is_empty());
                *me.control_grants_state.borrow_mut() = next_state;
                me.publish_control_grants();
            },
        );

        *self.presence_watch.borrow_mut() = Some(presence_watch);
        *self.comments_watch.borrow_mut() = Some(comments_watch);
        *self.reactions_watch.borrow_mut() = Some(reactions_watch);
        *self.proposals_watch.borrow_mut() = Some(proposals_watch);
        *self.control_grants_watch.borrow_mut() = Some(control_grants_watch);
    }

    fn retry_shares(self: &Rc<Self>) {
        *self.shares_watch.borrow_mut() = None;
        self.shares_retries.set(0);
        *self.shares_error.borrow_mut() = None;
        if let Some(rpc) = engine::get().current().filter(|r| !r.is_closed()) {
            self.watch_shares(&rpc, self.epoch.get());
            if self.inbox_watch.borrow().is_none() {
                self.watch_inbox(&rpc, self.epoch.get());
            }
        } else {
            *self.shares_state.borrow_mut() = if engine::get().unreachable() {
                "disconnected"
            } else {
                "loading"
            };
            self.publish_shares();
        }
    }

    fn retry_active(self: &Rc<Self>) {
        *self.presence_watch.borrow_mut() = None;
        *self.comments_watch.borrow_mut() = None;
        *self.reactions_watch.borrow_mut() = None;
        *self.proposals_watch.borrow_mut() = None;
        *self.control_grants_watch.borrow_mut() = None;
        *self.watching_chat.borrow_mut() = None;
        self.active_retries.set(0);
        *self.presence_error.borrow_mut() = None;
        *self.comments_error.borrow_mut() = None;
        *self.reactions_error.borrow_mut() = None;
        *self.proposals_error.borrow_mut() = None;
        *self.control_grants_error.borrow_mut() = None;
        let active = self.active_chat.borrow().clone();
        if let Some(chat_id) = active {
            if let Some(rpc) = engine::get().current().filter(|r| !r.is_closed()) {
                self.watch_active(&rpc, &chat_id, self.epoch.get());
            } else {
                let state = if engine::get().unreachable() {
                    "disconnected"
                } else {
                    "loading"
                };
                *self.presence_state.borrow_mut() = state;
                *self.comments_state.borrow_mut() = state;
                *self.reactions_state.borrow_mut() = state;
                *self.proposals_state.borrow_mut() = state;
                *self.control_grants_state.borrow_mut() = state;
                self.batch(|| {
                    self.publish_presence();
                    self.publish_comments();
                    self.publish_reactions();
                    self.publish_proposals();
                    self.publish_control_grants();
                });
            }
        } else {
            *self.presence_state.borrow_mut() = "idle";
            *self.comments_state.borrow_mut() = "idle";
            *self.reactions_state.borrow_mut() = "idle";
            *self.proposals_state.borrow_mut() = "idle";
            *self.control_grants_state.borrow_mut() = "idle";
            self.batch(|| {
                self.publish_presence();
                self.publish_comments();
                self.publish_reactions();
                self.publish_proposals();
                self.publish_control_grants();
            });
        }
    }

    fn schedule_active_retry(self: &Rc<Self>, chat_id: &str, epoch: u64) {
        self.active_retries.set(self.active_retries.get() + 1);
        let retry = Rc::downgrade(self);
        let target = chat_id.to_string();
        engine::get().spawn(async move {
            set_up().await;
            let Some(me) = retry.upgrade() else { return };
            if me.epoch.get() != epoch || me.active_chat.borrow().as_deref() != Some(target.as_str()) {
                return;
            }
            if me.watching_chat.borrow().as_deref() == Some(target.as_str())
                && me.presence_watch.borrow().is_some()
                && me.comments_watch.borrow().is_some()
                && me.reactions_watch.borrow().is_some()
                && me.proposals_watch.borrow().is_some()
                && me.control_grants_watch.borrow().is_some()
            {
                return;
            }
            if let Some(rpc) = engine::get().current() {
                me.watch_active(&rpc, &target, epoch);
            }
        });
    }

    fn set_active_chat(self: &Rc<Self>, chat_id: Option<&str>) {
        let next = chat_id.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        if *self.active_chat.borrow() == next {
            if let Some(id) = next.as_deref() {
                if self.presence_watch.borrow().is_none()
                    && self.comments_watch.borrow().is_none()
                    && self.reactions_watch.borrow().is_none()
                    && self.proposals_watch.borrow().is_none()
                    && self.control_grants_watch.borrow().is_none()
                {
                    if let Some(rpc) = engine::get().current() {
                        self.watch_active(&rpc, id, self.epoch.get());
                    }
                }
            }
            return;
        }
        *self.active_chat.borrow_mut() = next.clone();
        self.active_retries.set(0);
        self.batch(|| {
            self.clear_active_watches();
            if let Some(id) = next {
                if let Some(rpc) = engine::get().current() {
                    self.watch_active(&rpc, &id, self.epoch.get());
                }
            }
        });
    }
}

pub(crate) fn share_for(chat_id: &str) -> Option<ShareSummary> {
    MULTIPLAYER.with(|m| m.shares.borrow().get(chat_id).cloned())
}

#[cfg(test)]
pub(crate) fn set_share_for_test(share: ShareSummary) {
    MULTIPLAYER.with(|m| {
        m.removed_share_reasons.borrow_mut().remove(&share.chat_id);
        m.share_versions.borrow_mut().insert(
            share.chat_id.clone(),
            ShareVersionState {
                max_acl_version: share.acl_version,
                removed: false,
                last_non_owner: share.role != "owner",
            },
        );
        m.shares.borrow_mut().insert(share.chat_id.clone(), share);
    });
}

#[cfg(test)]
pub(crate) fn remove_share_for_test(chat_id: &str) {
    MULTIPLAYER.with(|m| {
        m.shares.borrow_mut().remove(chat_id);
        m.share_versions.borrow_mut().remove(chat_id);
        m.removed_share_reasons.borrow_mut().remove(chat_id);
    });
}

#[cfg(test)]
pub(crate) fn remove_share_with_reason_for_test(
    chat_id: &str,
    acl_version: Option<i64>,
    reason: Option<&str>,
    child_ids: &[String],
) {
    MULTIPLAYER.with(|m| {
        m.remove_share(chat_id, acl_version, reason, child_ids);
    });
}

#[cfg(test)]
pub(crate) fn active_chat_for_test() -> Option<String> {
    MULTIPLAYER.with(|m| m.active_chat.borrow().clone())
}

#[cfg(test)]
pub(crate) fn set_presence_state_for_test(state: &'static str) {
    MULTIPLAYER.with(|m| {
        *m.presence_state.borrow_mut() = state;
    });
}

#[cfg(test)]
pub(crate) fn presence_state_for_test() -> &'static str {
    MULTIPLAYER.with(|m| *m.presence_state.borrow())
}

pub(crate) fn removed_reason(chat_id: &str) -> Option<String> {
    MULTIPLAYER.with(|m| {
        if m.shares.borrow().contains_key(chat_id) {
            return None;
        }
        m.removed_share_reasons.borrow().get(chat_id).cloned()
    })
}

pub(crate) fn was_removed_non_owner_share(chat_id: &str) -> bool {
    MULTIPLAYER.with(|m| {
        if m.shares.borrow().contains_key(chat_id) {
            return false;
        }
        m.share_versions
            .borrow()
            .get(chat_id)
            .is_some_and(|v| v.removed && v.last_non_owner)
    })
}

pub(crate) fn active_control_grant_scope(chat_id: &str) -> Option<String> {
    MULTIPLAYER.with(|m| m.active_control_grant_scope(chat_id))
}

pub(crate) fn has_active_control_grant(chat_id: &str) -> bool {
    active_control_grant_scope(chat_id).is_some()
}

pub(crate) fn on_chat_open(chat_id: Option<&str>) {
    MULTIPLAYER.with(|m| m.set_active_chat(chat_id));
}

pub(crate) fn clear_for_sign_out() {
    MULTIPLAYER.with(|m| m.clear_for_sign_out());
}

fn chat_id_arg(args: &Value) -> Result<String, String> {
    str_field(args, "chat_id", "chatId")
        .or_else(|| {
            let direct = text(args);
            let trimmed = direct.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .ok_or_else(|| "invalid".to_string())
}

fn build_update_share_params(args: &Value, cached: Option<&ShareSummary>) -> Result<Json, String> {
    let chat_id = chat_id_arg(args)?;
    let org_role = str_field(args, "org_role", "orgRole")
        .or_else(|| cached.map(|s| s.org_role.clone()))
        .unwrap_or_else(default_org_role);
    let mut map = serde_json::Map::new();
    map.insert("chatId".into(), Json::String(chat_id));
    map.insert("orgRole".into(), Json::String(org_role));

    let opt_strings = [
        ("root_chat_id", "rootChatId", cached.and_then(|s| s.root_chat_id.clone())),
        ("host_device_id", "hostDeviceId", cached.and_then(|s| s.host_device_id.clone())),
        ("host_kind", "hostKind", cached.map(|s| s.host_kind.clone())),
        ("space_id", "spaceId", cached.and_then(|s| s.space_id.clone())),
        ("repo_id", "repoId", cached.and_then(|s| s.repo_id.clone())),
        ("github_repo", "githubRepo", cached.and_then(|s| s.github_repo.clone())),
        ("branch", "branch", cached.and_then(|s| s.branch.clone())),
        ("title", "title", cached.and_then(|s| s.title.clone())),
    ];
    for (snake, camel, fallback) in opt_strings {
        if let Some(val) = str_field(args, snake, camel).or(fallback) {
            map.insert(camel.into(), Json::String(val));
        }
    }

    if let Some(raw_reason) = args
        .field("owner_driven_reason")
        .or_else(|| args.field("ownerDrivenReason"))
    {
        match raw_reason {
            Value::Str(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    map.insert("ownerDrivenReason".into(), Json::Null);
                } else {
                    map.insert("ownerDrivenReason".into(), Json::String(trimmed.to_string()));
                }
            }
            Value::Bool(false) | Value::Nil => {
                map.insert("ownerDrivenReason".into(), Json::Null);
            }
            _ => {}
        }
    }

    let opt_bools = [
        ("confirm_local_driver", "confirmLocalDriver", None),
        ("local_terminal_opt_in", "localTerminalOptIn", cached.map(|s| s.local_terminal_opt_in)),
        ("local_write_opt_in", "localWriteOptIn", cached.map(|s| s.local_write_opt_in)),
        ("owner_only_approvals", "ownerOnlyApprovals", cached.map(|s| s.owner_only_approvals)),
    ];
    for (snake, camel, fallback) in opt_bools {
        if let Some(val) = bool_field(args, snake, camel).or(fallback) {
            map.insert(camel.into(), Json::Bool(val));
        }
    }

    if let Some(Value::List(items)) = args.field("members") {
        let mut members = Vec::new();
        for item in items.iter() {
            if let Some(uid) = str_field(item, "user_id", "userId") {
                let role = str_field(item, "role", "role").unwrap_or_else(default_role);
                members.push(json!({ "userId": uid, "role": role }));
            }
        }
        map.insert("members".into(), Json::Array(members));
    }

    Ok(Json::Object(map))
}

fn build_fork_chat_params(args: &Value) -> Result<Json, String> {
    let source_chat_id = str_field(args, "source_chat_id", "sourceChatId")
        .or_else(|| str_field(args, "chat_id", "chatId"))
        .ok_or_else(|| "invalid".to_string())?;
    let at_message_id = str_field(args, "at_message_id", "atMessageId");
    let title = str_field(args, "title", "title");
    let target_val = args.field("target").ok_or_else(|| "invalid".to_string())?;
    let target_kind = str_field(target_val, "kind", "kind").ok_or_else(|| "invalid".to_string())?;
    let target_json = match target_kind.as_str() {
        "local_space" | "localSpace" => {
            let space_id = str_field(target_val, "space_id", "spaceId").ok_or_else(|| "invalid".to_string())?;
            let branch = str_field(target_val, "branch", "branch");
            let create_worktree = bool_field(target_val, "create_worktree", "createWorktree").unwrap_or(false);
            json!({
                "kind": "localSpace",
                "spaceId": space_id,
                "branch": branch,
                "createWorktree": create_worktree,
            })
        }
        "cloud" => {
            let repo_url = str_field(target_val, "repo_url", "repoUrl");
            let branch = str_field(target_val, "branch", "branch");
            let scope = str_field(target_val, "scope", "scope");
            let mut obj = json!({
                "kind": "cloud",
                "repoUrl": repo_url,
                "branch": branch,
            });
            if let Some(s) = scope.filter(|s| matches!(s.as_str(), "personal" | "org")) {
                obj["scope"] = Json::from(s);
            }
            obj
        }
        _ => return Err("invalid".to_string()),
    };
    Ok(json!({
        "sourceChatId": source_chat_id,
        "atMessageId": at_message_id,
        "target": target_json,
        "title": title,
    }))
}

fn fork_result_value(answer: &Json) -> Result<Value, String> {
    let chat_id = answer
        .get("chatId")
        .or_else(|| answer.get("chat_id"))
        .and_then(Json::as_str)
        .or_else(|| answer.get("chat").and_then(|c| c.get("id")).and_then(Json::as_str))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "invalid".to_string())?;
    let chat = answer.get("chat").map_or(Value::Nil, json_scalar);
    let forked_from = answer
        .get("forkedFrom")
        .or_else(|| answer.get("forked_from"))
        .map_or(Value::Nil, json_scalar);
    let copied_messages = answer
        .get("copiedMessages")
        .or_else(|| answer.get("copied_messages"))
        .and_then(Json::as_u64)
        .unwrap_or(0) as f64;
    Ok(Value::record([
        ("chat_id", Value::from(chat_id)),
        ("chat", chat),
        ("forked_from", forked_from),
        ("copied_messages", Value::Num(copied_messages)),
    ]))
}

pub fn install(cx: &mut WindowContext, host: &ScriptHost) {
    let mp = MULTIPLAYER.with(Rc::clone);

    let window_id = mp.next_window.get() + 1;
    mp.next_window.set(window_id);

    let shares_shared = host.shared("multiplayer.shares", mp.shares_value());
    let inbox_shared = host.shared("multiplayer.inbox", mp.inbox_value());
    let visits_shared = host.shared("multiplayer.visits", mp.visits_value());
    let presence_shared = host.shared("multiplayer.presence", mp.presence_value());
    let pane_presence_shared = host.shared("multiplayer.pane_presence", mp.pane_presence_value());
    let comments_shared = host.shared("multiplayer.comments", mp.comments_value());
    let reactions_shared = host.shared("multiplayer.reactions", mp.reactions_value());
    let proposals_shared = host.shared("multiplayer.proposals", mp.proposals_value());
    let control_grants_shared = host.shared("multiplayer.control_grants", mp.control_grants_value());
    mp.shares_shared.borrow_mut().push((window_id, shares_shared));
    mp.inbox_shared.borrow_mut().push((window_id, inbox_shared));
    mp.visits_shared.borrow_mut().push((window_id, visits_shared));
    mp.presence_shared.borrow_mut().push((window_id, presence_shared));
    mp.pane_presence_shared.borrow_mut().push((window_id, pane_presence_shared));
    mp.comments_shared.borrow_mut().push((window_id, comments_shared));
    mp.reactions_shared.borrow_mut().push((window_id, reactions_shared));
    mp.proposals_shared.borrow_mut().push((window_id, proposals_shared));
    mp.control_grants_shared.borrow_mut().push((window_id, control_grants_shared));
    mp.runtimes.borrow_mut().push((window_id, cx.ui.runtime.clone()));

    let cleanup = mp.clone();
    cx.on_closed(move || {
        cleanup.shares_shared.borrow_mut().retain(|(id, _)| *id != window_id);
        cleanup.inbox_shared.borrow_mut().retain(|(id, _)| *id != window_id);
        cleanup.visits_shared.borrow_mut().retain(|(id, _)| *id != window_id);
        cleanup.presence_shared.borrow_mut().retain(|(id, _)| *id != window_id);
        cleanup.pane_presence_shared.borrow_mut().retain(|(id, _)| *id != window_id);
        cleanup.comments_shared.borrow_mut().retain(|(id, _)| *id != window_id);
        cleanup.reactions_shared.borrow_mut().retain(|(id, _)| *id != window_id);
        cleanup.proposals_shared.borrow_mut().retain(|(id, _)| *id != window_id);
        cleanup.control_grants_shared.borrow_mut().retain(|(id, _)| *id != window_id);
        cleanup.runtimes.borrow_mut().retain(|(id, _)| *id != window_id);
    });

    if !mp.installed.replace(true) {
        let weak = Rc::downgrade(&mp);
        engine::get().on_connect(move |rpc| {
            let Some(me) = weak.upgrade() else { return };
            if rpc.is_closed() {
                me.clear_on_unreachable();
                return;
            }
            let epoch = me.reset_for_connection();
            me.watch_shares(rpc, epoch);
            me.watch_inbox(rpc, epoch);
            let active = me.active_chat.borrow().clone();
            if let Some(chat_id) = active {
                me.watch_active(rpc, &chat_id, epoch);
            }
            me.rewatch_pane_presence(rpc, epoch);
        });

        let weak = Rc::downgrade(&mp);
        engine::get().on_unreachable(move || {
            if let Some(me) = weak.upgrade() {
                me.clear_on_unreachable();
            }
        });
    }

    let m = mp.clone();
    host.async_action("multiplayer.get_share", move |args| {
        let m = m.clone();
        let chat_id = chat_id_arg(&args);
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            let chat_id = chat_id?;
            let answer = engine::get().call("GetChatShare", json!({ "chatId": chat_id })).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_share_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.update_share", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.update_share");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        let cached = str_field(&args, "chat_id", "chatId").and_then(|id| {
            m.shares
                .borrow()
                .get(&id)
                .filter(|s| req_org.as_deref().is_none_or(|o| s.org_id.is_empty() || s.org_id == o))
                .cloned()
        });
        let params = build_update_share_params(&args, cached.as_ref());
        async move {
            allowed?;
            let params = params?;
            let answer = engine::get().call("UpdateChatShare", params).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_share_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.unshare", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.unshare");
        let chat_id = chat_id_arg(&args);
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let chat_id = chat_id?;
            let answer = engine::get()
                .call("DeleteChatShare", json!({ "chatId": chat_id }))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            let acl_version = answer
                .get("aclVersion")
                .or_else(|| answer.get("acl_version"))
                .and_then(Json::as_i64);
            m.remove_share(&chat_id, acl_version, Some("unshared"), &[]);
            Ok(Value::record([("ok", Value::Bool(true))]))
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.add_member", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.add_member");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let user_id = str_field(&args, "user_id", "userId");
        let role = str_field(&args, "role", "role").unwrap_or_else(default_role);
        let confirmed = bool_field(&args, "confirm_local_driver", "confirmLocalDriver").unwrap_or(false);
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(user_id)) = (chat_id, user_id) else {
                return Err("invalid".to_string());
            };
            let answer = engine::get()
                .call("AddChatShareMember", json!({ "chatId": chat_id, "userId": user_id, "role": role, "confirmLocalDriver": confirmed }))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_share_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.remove_member", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.remove_member");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let user_id = str_field(&args, "user_id", "userId");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(user_id)) = (chat_id, user_id) else {
                return Err("invalid".to_string());
            };
            let answer = engine::get()
                .call("RemoveChatShareMember", json!({ "chatId": chat_id, "userId": user_id }))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_share_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    let m_pane = mp.clone();
    host.action("multiplayer.watch_pane_presence", move |args| {
        let chat_ids = string_list_field(&args, "chat_ids", "chatIds").unwrap_or_default();
        m_pane.set_pane_presence_chats(chat_ids);
    });

    host.async_action("multiplayer.set_presence", move |args| {
        let allowed = crate::plugins::preview::refuse("multiplayer.set_presence");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let state = str_field(&args, "state", "state");
        let viewport = args.field("viewport").and_then(viewport_to_json);
        let pointer = args.field("pointer").and_then(pointer_to_json);
        let open_door = bool_field(&args, "open_door", "openDoor");
        let typing_draft = args
            .field("typing_draft")
            .or_else(|| args.field("typingDraft"))
            .and_then(|v| match v {
                Value::Bool(false) | Value::Nil => Some(Json::Null),
                Value::Str(s) => Some(Json::String(s.to_string())),
                _ => None,
            });
        async move {
            allowed?;
            let (Some(chat_id), Some(state)) = (chat_id, state) else {
                return Err("invalid".to_string());
            };
            let mut params = serde_json::Map::new();
            params.insert("chatId".into(), Json::String(chat_id));
            params.insert("state".into(), Json::String(state));
            if let Some(vp) = viewport {
                params.insert("viewport".into(), vp);
            }
            if let Some(ptr) = pointer {
                params.insert("pointer".into(), ptr);
            }
            if let Some(door) = open_door {
                params.insert("openDoor".into(), Json::Bool(door));
            }
            if let Some(draft) = typing_draft {
                params.insert("typingDraft".into(), draft);
            }
            engine::get()
                .call("SetChatPresence", Json::Object(params))
                .await
                .map_err(|e| map_rpc_error(&e))?;
            Ok(Value::record([("ok", Value::Bool(true))]))
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.post_comment", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.post_comment");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let body = str_field(&args, "body", "body");
        let reply_to = str_field(&args, "reply_to_message_id", "replyToMessageId");
        let mentions = string_list_field(&args, "mentions", "mentions");
        let anchor = args.field("anchor").and_then(anchor_to_json);
        let request_review = bool_field(&args, "request_review", "requestReview").unwrap_or(false);
        let reviewers = string_list_field(&args, "reviewers", "reviewers");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(body)) = (chat_id, body) else {
                return Err("invalid".to_string());
            };
            let mut params = serde_json::Map::new();
            params.insert("chatId".into(), Json::String(chat_id));
            params.insert("body".into(), Json::String(body));
            if let Some(reply_to) = reply_to {
                params.insert("replyToMessageId".into(), Json::String(reply_to));
            }
            if let Some(mentions) = mentions {
                params.insert("mentions".into(), Json::Array(mentions.into_iter().map(Json::String).collect()));
            }
            if let Some(anchor) = anchor {
                params.insert("anchor".into(), anchor);
            }
            if request_review {
                params.insert("requestReview".into(), Json::Bool(true));
            }
            if let Some(reviewers) = reviewers {
                params.insert("reviewers".into(), Json::Array(reviewers.into_iter().map(Json::String).collect()));
            }
            let answer = engine::get().call("PostChatComment", Json::Object(params)).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_comment_answer(&answer, req_epoch, &req_org, current_org.as_deref(), false)
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.resolve_comment", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.resolve_comment");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let comment_id = str_field(&args, "comment_id", "commentId");
        let resolved = bool_field(&args, "resolved", "resolved");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(comment_id), Some(resolved)) = (chat_id, comment_id, resolved) else {
                return Err("invalid".to_string());
            };
            let answer = engine::get()
                .call(
                    "ResolveChatComment",
                    json!({ "chatId": chat_id, "commentId": comment_id, "resolved": resolved }),
                )
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_comment_answer(&answer, req_epoch, &req_org, current_org.as_deref(), false)
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.link_comment_review", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.link_comment_review");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let comment_id = str_field(&args, "comment_id", "commentId");
        let request_message_id = str_field(&args, "request_message_id", "requestMessageId");
        let result_message_id = str_field(&args, "result_message_id", "resultMessageId");
        let expected_request_message_id =
            str_field(&args, "expected_request_message_id", "expectedRequestMessageId");
        let previous_request_message_id = raw_str_field(
            &args,
            "previous_request_message_id",
            "previousRequestMessageId",
        );
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(comment_id)) = (chat_id, comment_id) else {
                return Err("invalid".to_string());
            };
            if request_message_id.is_none() && result_message_id.is_none() {
                return Err("invalid".to_string());
            }
            let mut params = serde_json::Map::new();
            params.insert("chatId".into(), Json::String(chat_id));
            params.insert("commentId".into(), Json::String(comment_id));
            if let Some(req_id) = request_message_id {
                params.insert("requestMessageId".into(), Json::String(req_id));
            }
            if let Some(res_id) = result_message_id {
                params.insert("resultMessageId".into(), Json::String(res_id));
            }
            if let Some(expected_req_id) = expected_request_message_id {
                params.insert(
                    "expectedRequestMessageId".into(),
                    Json::String(expected_req_id),
                );
            }
            if let Some(prev_req_id) = previous_request_message_id {
                params.insert(
                    "previousRequestMessageId".into(),
                    Json::String(prev_req_id),
                );
            }
            let answer = engine::get()
                .call("LinkChatCommentReview", Json::Object(params))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_comment_answer(&answer, req_epoch, &req_org, current_org.as_deref(), false)
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.add_reaction", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.add_reaction");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let message_id = str_field(&args, "message_id", "messageId");
        let emoji = str_field(&args, "emoji", "emoji");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(message_id), Some(emoji)) = (chat_id, message_id, emoji) else {
                return Err("invalid".to_string());
            };
            let answer = engine::get()
                .call(
                    "AddChatReaction",
                    json!({ "chatId": chat_id, "messageId": message_id, "emoji": emoji }),
                )
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_reaction_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.remove_reaction", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.remove_reaction");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let message_id = str_field(&args, "message_id", "messageId");
        let emoji = str_field(&args, "emoji", "emoji");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(message_id), Some(emoji)) = (chat_id, message_id, emoji) else {
                return Err("invalid".to_string());
            };
            let answer = engine::get()
                .call(
                    "RemoveChatReaction",
                    json!({ "chatId": chat_id, "messageId": message_id, "emoji": emoji }),
                )
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_reaction_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.list_proposals", move |args| {
        let m = m.clone();
        let chat_id = str_field(&args, "chat_id", "chatId");
        let after_seq = num_field(&args, "after_seq", "afterSeq").map(|n| n.max(0.0) as u64);
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            let Some(chat_id) = chat_id else {
                return Err("invalid".to_string());
            };
            let mut params = json!({ "chatId": chat_id });
            if let Some(after) = after_seq {
                params["afterSeq"] = json!(after);
            }
            let answer = engine::get().call("ListChatProposals", params).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            let room_head = answer
                .get("currentRoomHeadSeq")
                .or_else(|| answer.get("current_room_head_seq"))
                .and_then(Json::as_u64)
                .unwrap_or(0);
            let parsed: Vec<ChatProposal> = answer
                .get("proposals")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| serde_json::from_value::<ChatProposal>(v.clone()).ok())
                .filter(|p| !p.id.is_empty())
                .collect();
            let list_val: Vec<Value> = parsed.iter().map(proposal_value).collect();
            if m.active_chat.borrow().as_deref() == Some(chat_id.as_str()) {
                m.apply_proposals_list(&chat_id, parsed, room_head);
            }
            Ok(Value::record([
                ("ok", Value::Bool(true)),
                ("proposals", Value::List(list_val.into())),
                ("current_room_head_seq", Value::from(room_head as f64)),
            ]))
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.create_proposal", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.create_proposal");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let id = str_field(&args, "id", "id");
        let client_request_id = str_field(&args, "client_request_id", "clientRequestId");
        let title = str_field(&args, "title", "title");
        let rationale = str_field(&args, "rationale", "rationale");
        let test_evidence = str_field(&args, "test_evidence", "testEvidence");
        let base_message_id = str_field(&args, "base_message_id", "baseMessageId");
        let base_head_seq = num_field(&args, "base_head_seq", "baseHeadSeq").map(|n| n.max(0.0) as u64);
        let base_branch = str_field(&args, "base_branch", "baseBranch");
        let changes = args.field("changes").and_then(proposal_changes_to_json);
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(title), Some(rationale), Some(changes)) =
                (chat_id, title, rationale, changes)
            else {
                return Err("invalid_proposal".to_string());
            };
            if changes.is_empty() {
                return Err("invalid_proposal".to_string());
            }
            let mut params = json!({
                "chatId": chat_id,
                "title": title,
                "rationale": rationale,
                "changes": changes,
            });
            if let Some(id) = id {
                params["id"] = Json::String(id);
            }
            if let Some(req_id) = client_request_id {
                params["clientRequestId"] = Json::String(req_id);
            }
            if let Some(ev) = test_evidence {
                params["testEvidence"] = Json::String(ev);
            }
            if let Some(mid) = base_message_id {
                params["baseMessageId"] = Json::String(mid);
            }
            if let Some(seq) = base_head_seq {
                params["baseHeadSeq"] = json!(seq);
            }
            if let Some(branch) = base_branch {
                params["baseBranch"] = Json::String(branch);
            }
            let answer = engine::get().call("CreateChatProposal", params).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_proposal_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.update_proposal", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.update_proposal");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let proposal_id = str_field(&args, "proposal_id", "proposalId");
        let action = str_field(&args, "action", "action");
        let expected_rev_seq =
            num_field(&args, "expected_rev_seq", "expectedRevSeq").map(|n| n.max(0.0) as u64);
        let acknowledge_stale = bool_field(&args, "acknowledge_stale", "acknowledgeStale");
        let acknowledged_room_head_seq =
            num_field(&args, "acknowledged_room_head_seq", "acknowledgedRoomHeadSeq")
                .map(|n| n.max(0.0) as u64);
        let acknowledged_conflict_files = args
            .field("acknowledged_conflict_files")
            .or_else(|| args.field("acknowledgedConflictFiles"))
            .map(|v| {
                v.list()
                    .into_iter()
                    .map(text)
                    .filter(|s| !s.trim().is_empty())
                    .collect::<Vec<String>>()
            });
        let acknowledged_conflict_proposal_ids = args
            .field("acknowledged_conflict_proposal_ids")
            .or_else(|| args.field("acknowledgedConflictProposalIds"))
            .map(|v| {
                v.list()
                    .into_iter()
                    .map(text)
                    .filter(|s| !s.trim().is_empty())
                    .collect::<Vec<String>>()
            });
        let decision_note = str_field(&args, "decision_note", "decisionNote");
        let applied_request_message_id =
            str_field(&args, "applied_request_message_id", "appliedRequestMessageId");
        let applied_result_message_id =
            str_field(&args, "applied_result_message_id", "appliedResultMessageId");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(proposal_id), Some(action)) = (chat_id, proposal_id, action) else {
                return Err("invalid".to_string());
            };
            let mut params = json!({
                "chatId": chat_id,
                "proposalId": proposal_id,
                "action": action,
            });
            if let Some(rev) = expected_rev_seq {
                params["expectedRevSeq"] = json!(rev);
            }
            if let Some(ack) = acknowledge_stale {
                params["acknowledgeStale"] = Json::Bool(ack);
            }
            if let Some(head) = acknowledged_room_head_seq {
                params["acknowledgedRoomHeadSeq"] = json!(head);
            }
            if let Some(files) = acknowledged_conflict_files {
                params["acknowledgedConflictFiles"] = json!(files);
            }
            if let Some(pids) = acknowledged_conflict_proposal_ids {
                params["acknowledgedConflictProposalIds"] = json!(pids);
            }
            if let Some(note) = decision_note {
                params["decisionNote"] = Json::String(note);
            }
            if let Some(req_id) = applied_request_message_id {
                params["appliedRequestMessageId"] = Json::String(req_id);
            }
            if let Some(res_id) = applied_result_message_id {
                params["appliedResultMessageId"] = Json::String(res_id);
            }
            let answer = engine::get().call("UpdateChatProposal", params).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_proposal_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.list_control_grants", move |args| {
        let m = m.clone();
        let chat_id = str_field(&args, "chat_id", "chatId");
        let after_seq = num_field(&args, "after_seq", "afterSeq").map(|n| n.max(0.0) as u64);
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            let Some(chat_id) = chat_id else {
                return Err("invalid".to_string());
            };
            let mut params = json!({ "chatId": chat_id });
            if let Some(after) = after_seq {
                params["afterSeq"] = json!(after);
            }
            let answer = engine::get().call("ListChatControlGrants", params).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            let supports = answer
                .get("supportsControlGrants")
                .or_else(|| answer.get("supports_control_grants"))
                .and_then(Json::as_bool)
                .unwrap_or(false);
            let active_grant = answer
                .get("activeGrant")
                .or_else(|| answer.get("active_grant"))
                .filter(|v| v.is_object())
                .and_then(|v| serde_json::from_value::<ChatControlGrant>(v.clone()).ok())
                .filter(|g| !g.id.is_empty());
            let parsed: Vec<ChatControlGrant> = answer
                .get("grants")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| serde_json::from_value::<ChatControlGrant>(v.clone()).ok())
                .filter(|g| !g.id.is_empty())
                .collect();
            let list_val: Vec<Value> = parsed.iter().map(control_grant_value).collect();
            let active_val = active_grant
                .as_ref()
                .map(control_grant_value)
                .unwrap_or(Value::Nil);
            if m.active_chat.borrow().as_deref() == Some(chat_id.as_str()) {
                m.apply_control_grants_list(&chat_id, parsed, active_grant, supports);
            }
            Ok(Value::record([
                ("ok", Value::Bool(true)),
                ("grants", Value::List(list_val.into())),
                ("active_grant", active_val),
                ("supports_control_grants", Value::Bool(supports)),
            ]))
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.request_control", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.request_control");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let scope = str_field(&args, "scope", "scope");
        let reason = str_field(&args, "reason", "reason");
        let client_request_id = str_field(&args, "client_request_id", "clientRequestId");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(scope)) = (chat_id, scope) else {
                return Err("invalid".to_string());
            };
            let mut params = json!({
                "chatId": chat_id,
                "scope": scope,
            });
            if let Some(reason) = reason {
                params["reason"] = Json::String(reason);
            }
            if let Some(req_id) = client_request_id {
                params["clientRequestId"] = Json::String(req_id);
            }
            let answer = engine::get().call("RequestChatControl", params).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_control_grant_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.update_control_grant", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.update_control_grant");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let grant_id = str_field(&args, "grant_id", "grantId");
        let action = str_field(&args, "action", "action");
        let expected_rev_seq =
            num_field(&args, "expected_rev_seq", "expectedRevSeq").map(|n| n.max(0.0) as u64);
        let decision_note = str_field(&args, "decision_note", "decisionNote");
        let confirm_local_driver =
            bool_field(&args, "confirm_local_driver", "confirmLocalDriver");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(grant_id), Some(action)) = (chat_id, grant_id, action) else {
                return Err("invalid".to_string());
            };
            let mut params = json!({
                "chatId": chat_id,
                "grantId": grant_id,
                "action": action,
            });
            if let Some(rev) = expected_rev_seq {
                params["expectedRevSeq"] = json!(rev);
            }
            if let Some(note) = decision_note {
                params["decisionNote"] = Json::String(note);
            }
            if let Some(confirm) = confirm_local_driver {
                params["confirmLocalDriver"] = Json::Bool(confirm);
            }
            let answer = engine::get().call("UpdateChatControlGrant", params).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_control_grant_answer(&answer, req_epoch, &req_org, current_org.as_deref())
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.edit_comment", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.edit_comment");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let comment_id = str_field(&args, "comment_id", "commentId");
        let body = str_field(&args, "body", "body");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(comment_id), Some(body)) = (chat_id, comment_id, body) else {
                return Err("invalid".to_string());
            };
            let answer = engine::get()
                .call("EditChatComment", json!({ "chatId": chat_id, "commentId": comment_id, "body": body }))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_comment_answer(&answer, req_epoch, &req_org, current_org.as_deref(), false)
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.delete_comment", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.delete_comment");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let comment_id = str_field(&args, "comment_id", "commentId");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(comment_id)) = (chat_id, comment_id) else {
                return Err("invalid".to_string());
            };
            let answer = engine::get()
                .call("DeleteChatComment", json!({ "chatId": chat_id, "commentId": comment_id }))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            m.apply_comment_answer(&answer, req_epoch, &req_org, current_org.as_deref(), true)
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.fork_chat", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.fork_chat");
        let params = build_fork_chat_params(&args);
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let params = params?;
            let answer = engine::get().call("ForkChat", params).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_fork_error(&e))?;
            fork_result_value(&answer)
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.request_comment_review", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.request_comment_review");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let comment_id = str_field(&args, "comment_id", "commentId");
        let reviewers = string_list_field(&args, "reviewers", "reviewers");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let (Some(chat_id), Some(comment_id)) = (chat_id, comment_id) else {
                return Err("invalid".to_string());
            };
            let mut params = serde_json::Map::new();
            params.insert("chatId".into(), Json::String(chat_id));
            params.insert("commentId".into(), Json::String(comment_id));
            if let Some(reviewers) = reviewers {
                params.insert(
                    "reviewers".into(),
                    Json::Array(reviewers.into_iter().map(Json::String).collect()),
                );
            }
            let answer = engine::get()
                .call("RequestChatCommentReview", Json::Object(params))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            let notified = answer
                .get("notified")
                .and_then(Json::as_u64)
                .unwrap_or(0) as f64;
            Ok(Value::record([
                ("ok", Value::Bool(true)),
                ("notified", Value::from(notified)),
            ]))
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.list_notifications", move |args| {
        let m = m.clone();
        let limit = num_field(&args, "limit", "limit").map(|n| n.clamp(1.0, 100.0) as u32);
        let before_created_at =
            num_field(&args, "before_created_at", "beforeCreatedAt").map(|n| n as i64);
        let before_id = str_field(&args, "before_id", "beforeId");
        let unread_only = bool_field(&args, "unread_only", "unreadOnly").unwrap_or(false);
        let kind = str_field(&args, "kind", "kind");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            let mut params = serde_json::Map::new();
            if let Some(limit) = limit {
                params.insert("limit".into(), json!(limit));
            }
            if let Some(ts) = before_created_at {
                params.insert("beforeCreatedAt".into(), json!(ts));
            }
            if let Some(id) = before_id {
                params.insert("beforeId".into(), Json::String(id));
            }
            if unread_only {
                params.insert("unreadOnly".into(), Json::Bool(true));
            }
            if let Some(kind) = kind {
                params.insert("kind".into(), Json::String(kind));
            }
            let answer = engine::get()
                .call("ListOrgNotifications", Json::Object(params))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            let mut page: InboxPage =
                serde_json::from_value(answer).map_err(|_| "invalid".to_string())?;
            if let Some(org) = current_org.as_deref() {
                page.notifications
                    .retain(|n| n.payload_org_id().is_none_or(|porg| porg == org));
            }
            m.inbox_unread_count.set(page.unread_count);
            m.publish_inbox();
            Ok(inbox_page_value(&page))
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.mark_notification_read", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.mark_notification_read");
        let id = str_field(&args, "id", "id");
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let Some(id) = id else {
                return Err("invalid".to_string());
            };
            let answer = engine::get()
                .call("MarkOrgNotificationRead", json!({ "id": id }))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            let read_at = answer.get("readAt").or_else(|| answer.get("read_at")).cloned();
            let unread_count = answer
                .get("unreadCount")
                .or_else(|| answer.get("unread_count"))
                .and_then(Json::as_u64);
            m.apply_notifications_read(
                &[id.clone()],
                false,
                None,
                None,
                None,
                read_at.clone(),
                unread_count,
            );
            Ok(Value::record([
                ("ok", Value::Bool(true)),
                ("id", Value::from(id.as_str())),
                ("read_at", read_at.as_ref().map_or(Value::Nil, json_scalar)),
                (
                    "unread_count",
                    unread_count.map_or(Value::Nil, |c| Value::from(c as f64)),
                ),
            ]))
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.mark_all_notifications_read", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.mark_all_notifications_read");
        let chat_id = str_field(&args, "chat_id", "chatId");
        let kind = str_field(&args, "kind", "kind");
        let up_to_created_at =
            num_field(&args, "up_to_created_at", "upToCreatedAt").map(|n| n as i64);
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let mut params = serde_json::Map::new();
            if let Some(ref cid) = chat_id {
                params.insert("chatId".into(), Json::String(cid.clone()));
            }
            if let Some(ref k) = kind {
                params.insert("kind".into(), Json::String(k.clone()));
            }
            if let Some(ts) = up_to_created_at {
                params.insert("upToCreatedAt".into(), json!(ts));
            }
            let answer = engine::get()
                .call("MarkAllOrgNotificationsRead", Json::Object(params))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            let read_at = answer.get("readAt").or_else(|| answer.get("read_at")).cloned();
            let unread_count = answer
                .get("unreadCount")
                .or_else(|| answer.get("unread_count"))
                .and_then(Json::as_u64);
            let marked_count = answer
                .get("markedCount")
                .or_else(|| answer.get("marked_count"))
                .and_then(Json::as_u64)
                .unwrap_or(0) as f64;
            m.apply_notifications_read(
                &[],
                chat_id.is_none() && kind.is_none() && up_to_created_at.is_none(),
                chat_id.as_deref(),
                kind.as_deref(),
                up_to_created_at,
                read_at.clone(),
                unread_count,
            );
            Ok(Value::record([
                ("ok", Value::Bool(true)),
                ("marked_count", Value::from(marked_count)),
                ("read_at", read_at.as_ref().map_or(Value::Nil, json_scalar)),
                (
                    "unread_count",
                    unread_count.map_or(Value::Nil, |c| Value::from(c as f64)),
                ),
            ]))
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.list_visits", move |_| {
        let m = m.clone();
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            let answer = engine::get().call("ListChatVisits", json!({})).await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            let visits: Vec<ChatVisitItem> = extract_array(&answer, &["visits", "items"])
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| serde_json::from_value::<ChatVisitItem>(v.clone()).ok())
                        .filter(|v| !v.chat_id.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let values: Vec<Value> = visits.iter().map(visit_value).collect();
            for visit in visits {
                let mut existing_visits = m.inbox_visits.borrow_mut();
                if let Some(existing) = existing_visits.iter_mut().find(|v| v.chat_id == visit.chat_id) {
                    merge_chat_visit(existing, visit);
                } else {
                    existing_visits.push(visit);
                }
            }
            m.publish_visits();
            Ok(Value::record([("visits", Value::List(values.into()))]))
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.record_visit", move |args| {
        let m = m.clone();
        let allowed = crate::plugins::preview::refuse("multiplayer.record_visit");
        let chat_id = chat_id_arg(&args);
        let visited_at = num_field(&args, "visited_at", "visitedAt").map(|n| n as i64);
        let last_message_id = str_field(&args, "last_message_id", "lastMessageId");
        let last_comment_seq = num_field(&args, "last_comment_seq", "lastCommentSeq")
            .map(|n| n.max(0.0) as u64)
            .unwrap_or(0);
        let last_reaction_seq = num_field(&args, "last_reaction_seq", "lastReactionSeq")
            .map(|n| n.max(0.0) as u64)
            .unwrap_or(0);
        let req_epoch = m.epoch.get();
        let req_org = engine::get().active_org();
        async move {
            allowed?;
            let chat_id = chat_id?;
            let mut params = serde_json::Map::new();
            params.insert("chatId".into(), Json::String(chat_id));
            if let Some(ts) = visited_at {
                params.insert("visitedAt".into(), json!(ts));
            }
            if let Some(mid) = last_message_id {
                params.insert("lastMessageId".into(), Json::String(mid));
            }
            params.insert("lastCommentSeq".into(), json!(last_comment_seq));
            params.insert("lastReactionSeq".into(), json!(last_reaction_seq));
            let answer = engine::get()
                .call("RecordChatVisit", Json::Object(params))
                .await;
            let current_org = engine::get().active_org();
            m.check_scope(req_epoch, &req_org, current_org.as_deref(), None)?;
            let answer = answer.map_err(|e| map_rpc_error(&e))?;
            let candidate = answer.get("visit").unwrap_or(&answer);
            let visit: ChatVisitItem =
                serde_json::from_value(candidate.clone()).map_err(|_| "invalid".to_string())?;
            let value = visit_value(&visit);
            m.upsert_visit(visit);
            Ok(Value::record([("visit", value)]))
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.retry_inbox", move |_| {
        let m = m.clone();
        async move {
            m.retry_inbox();
            Ok(Value::record([("ok", Value::Bool(true))]))
        }
    });

    let m = mp.clone();
    host.async_action("multiplayer.retry_shares", move |_| {
        let m = m.clone();
        async move {
            m.retry_shares();
            Ok(Value::record([("ok", Value::Bool(true))]))
        }
    });

    let m = mp;
    host.async_action("multiplayer.retry_active", move |_| {
        let m = m.clone();
        async move {
            m.retry_active();
            Ok(Value::record([("ok", Value::Bool(true))]))
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_summary_parses_defaults_and_serializes_value() {
        let raw = json!({
            "chatId": "c_shared_1",
            "orgId": "org_1",
            "ownerUserId": "user_ada",
            "hostDeviceId": "dev_1",
            "hostKind": "org_cloud",
            "title": "Auth refactor",
            "orgRole": "viewer",
            "localTerminalOptIn": false,
            "localWriteOptIn": true,
            "ownerOnlyApprovals": true,
            "frozen": false,
            "aclVersion": 3,
            "updatedAt": "2026-04-01T12:00:00Z",
            "role": "driver",
            "members": [
                { "userId": "user_grace", "role": "driver", "invitedBy": "user_ada", "createdAt": 1743508800 }
            ]
        });
        let parsed: ShareSummary = serde_json::from_value(raw).expect("valid ShareSummary");
        assert_eq!(parsed.chat_id, "c_shared_1");
        assert_eq!(parsed.host_kind, "org_cloud");
        assert_eq!(parsed.org_role, "viewer");
        assert_eq!(parsed.role, "driver");
        assert_eq!(parsed.acl_version, 3);
        assert_eq!(parsed.members.len(), 1);
        assert_eq!(parsed.members[0].user_id, "user_grace");

        let val = share_value(&parsed);
        assert_eq!(val.field("chat_id").map(text).as_deref(), Some("c_shared_1"));
        assert_eq!(val.field("host_kind").map(text).as_deref(), Some("org_cloud"));
        assert_eq!(val.field("role").map(text).as_deref(), Some("driver"));
        assert_eq!(val.field("frozen"), Some(&Value::Bool(false)));
    }

    #[test]
    fn extract_array_accepts_direct_array_or_wrapped_object() {
        let direct = json!([{"chatId": "c1"}]);
        assert_eq!(extract_array(&direct, &["shares", "items"]).map(Vec::len), Some(1));

        let wrapped = json!({ "shares": [{"chatId": "c1"}, {"chatId": "c2"}] });
        assert_eq!(extract_array(&wrapped, &["shares", "items"]).map(Vec::len), Some(2));
    }

    #[test]
    fn update_share_params_preserves_cached_fields_and_requires_org_role() {
        let cached = ShareSummary {
            chat_id: "c_local_1".into(),
            root_chat_id: None,
            org_id: "org_1".into(),
            owner_user_id: "user_ada".into(),
            host_device_id: Some("mac-1".into()),
            host_kind: "local".into(),
            space_id: Some("sp_1".into()),
            repo_id: None,
            github_repo: None,
            branch: Some("main".into()),
            title: Some("Local session".into()),
            org_role: "viewer".into(),
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: Json::Null,
            role: "owner".into(),
            members: Vec::new(),
            supports_control_grants: true,
            owner_driven_reason: None,
        };
        let args = Value::record([
            ("chat_id", Value::from("c_local_1")),
            ("local_write_opt_in", Value::Bool(true)),
        ]);
        let params = build_update_share_params(&args, Some(&cached)).expect("params");
        assert_eq!(params["chatId"], "c_local_1");
        assert_eq!(params["orgRole"], "viewer");
        assert_eq!(params["hostKind"], "local");
        assert_eq!(params["localWriteOptIn"], true);
        assert_eq!(params["ownerOnlyApprovals"], true);
        assert!(params.get("members").is_none());
    }

    #[test]
    fn epoch_reset_clears_cached_shares_and_active_state() {
        let mp = Rc::new(Multiplayer::default());
        let share: ShareSummary = serde_json::from_value(json!({
            "chatId": "c_org_1",
            "orgId": "org_1",
            "ownerUserId": "user_ada",
            "hostKind": "org_cloud",
            "orgRole": "driver",
            "role": "driver"
        }))
        .unwrap();
        mp.upsert_share(share);
        assert_eq!(mp.shares.borrow().get("c_org_1").map(|s| s.role.as_str()), Some("driver"));

        let epoch1 = mp.reset_for_connection();
        assert_eq!(epoch1, 1);
        assert!(mp.shares.borrow().is_empty());
        assert_eq!(*mp.shares_state.borrow(), "loading");

        mp.clear_on_unreachable();
        assert_eq!(mp.epoch.get(), 2);
        assert_eq!(*mp.shares_state.borrow(), "disconnected");
    }

    #[test]
    fn envelope_state_transitions_preserve_cached_data_on_disconnected_and_clear_on_reset() {
        let mp = Rc::new(Multiplayer::default());
        *mp.active_chat.borrow_mut() = Some("c_org_1".into());

        // Loading envelope transitions cleanly
        mp.handle_shares_frame(
            &json!({ "state": "loading", "orgId": "org_1", "shares": [] }),
            Some("org_1"),
        );
        assert_eq!(*mp.shares_state.borrow(), "loading");
        assert_eq!(mp.org_id.borrow().as_deref(), Some("org_1"));
        assert_eq!(mp.shares_value().field("org_id").map(text).as_deref(), Some("org_1"));

        // Ready envelope populates shares & comments
        mp.handle_shares_frame(
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "shares": [{
                    "chatId": "c_org_1",
                    "orgId": "org_1",
                    "ownerUserId": "user_ada",
                    "hostKind": "org_cloud",
                    "orgRole": "driver",
                    "role": "driver"
                }]
            }),
            Some("org_1"),
        );
        assert_eq!(*mp.shares_state.borrow(), "ready");
        assert_eq!(mp.shares.borrow().len(), 1);

        mp.handle_comments_frame(
            "c_org_1",
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "chatId": "c_org_1",
                "comments": [{ "seq": 1, "id": "n1", "chatId": "c_org_1", "authorUserId": "user_ada", "body": "Hello" }]
            }),
            Some("org_1"),
        );
        assert_eq!(*mp.comments_state.borrow(), "ready");
        assert_eq!(mp.comments.borrow().len(), 1);

        mp.handle_presence_frame(
            "c_org_1",
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "chatId": "c_org_1",
                "presence": [{ "userId": "user_grace", "state": "viewing" }]
            }),
            Some("org_1"),
        );
        assert_eq!(*mp.presence_state.borrow(), "ready");
        assert_eq!(mp.presence.borrow().len(), 1);

        // Ready -> disconnected preserves cached shares & comments, clears presence, records error
        mp.handle_shares_frame(
            &json!({ "state": "disconnected", "orgId": "org_1", "shares": [], "error": "edge stream closed" }),
            Some("org_1"),
        );
        assert_eq!(*mp.shares_state.borrow(), "disconnected");
        assert_eq!(mp.shares.borrow().len(), 1, "cached shares preserved on disconnect");
        assert_eq!(mp.shares_value().field("error").map(text).as_deref(), Some("edge stream closed"));

        mp.handle_comments_frame(
            "c_org_1",
            &json!({ "state": "disconnected", "orgId": "org_1", "chatId": "c_org_1", "comments": [], "error": "transport offline" }),
            Some("org_1"),
        );
        assert_eq!(*mp.comments_state.borrow(), "disconnected");
        assert_eq!(mp.comments.borrow().len(), 1, "cached comments preserved on disconnect");
        assert_eq!(mp.comments_value().field("error").map(text).as_deref(), Some("transport offline"));

        // Legacy "offline" alias normalizes to "disconnected" and clears stale presence
        mp.handle_presence_frame(
            "c_org_1",
            &json!({ "state": "offline", "orgId": "org_1", "chatId": "c_org_1" }),
            Some("org_1"),
        );
        assert_eq!(*mp.presence_state.borrow(), "disconnected");
        assert!(mp.presence.borrow().is_empty());

        // Failed state carries error
        mp.handle_comments_frame(
            "c_org_1",
            &json!({ "state": "failed", "orgId": "org_1", "chatId": "c_org_1", "error": "upstream 500" }),
            Some("org_1"),
        );
        assert_eq!(*mp.comments_state.borrow(), "failed");
        assert_eq!(mp.comments_value().field("error").map(text).as_deref(), Some("upstream 500"));

        // Bare arrays remain compatible
        mp.handle_shares_frame(
            &json!([{
                "chatId": "c_bare",
                "orgId": "org_1",
                "ownerUserId": "user_ada"
            }]),
            Some("org_1"),
        );
        assert_eq!(*mp.shares_state.borrow(), "ready");
        assert!(mp.shares.borrow().contains_key("c_bare"));

        // reset_for_connection clears cached shares & comments for new org/reconnect
        mp.reset_for_connection_with_org(Some("org_2".into()));
        assert_eq!(mp.org_id.borrow().as_deref(), Some("org_2"));
        assert!(mp.shares.borrow().is_empty());
        assert!(mp.comments.borrow().is_empty());
        assert_eq!(*mp.shares_state.borrow(), "loading");

        // end_state mappings
        assert_eq!(end_state("unknown method WatchSharedChats"), "unavailable");
        assert_eq!(end_state("chat not_found"), "idle");
        assert_eq!(end_state("session unshared"), "idle");
        assert_eq!(end_state("closed"), "disconnected");
        assert_eq!(end_state("offline"), "disconnected");
        assert_eq!(end_state("internal server error"), "failed");
    }

    #[test]
    fn cross_org_and_cross_chat_envelopes_and_payloads_are_filtered() {
        let mp = Rc::new(Multiplayer::default());
        mp.reset_for_connection_with_org(Some("org_1".into()));
        *mp.active_chat.borrow_mut() = Some("c_1".into());

        // Cross-org share envelope is dropped completely
        mp.handle_shares_frame(
            &json!({
                "state": "ready",
                "orgId": "org_2",
                "shares": [{ "chatId": "c_other", "orgId": "org_2", "ownerUserId": "user_bob" }]
            }),
            Some("org_1"),
        );
        assert!(mp.shares.borrow().is_empty());
        assert_eq!(*mp.shares_state.borrow(), "loading");

        // Same-org envelope drops any embedded cross-org share items
        mp.handle_shares_frame(
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "shares": [
                    { "chatId": "c_1", "orgId": "org_1", "ownerUserId": "user_ada" },
                    { "chatId": "c_leak", "orgId": "org_2", "ownerUserId": "user_bob" }
                ]
            }),
            Some("org_1"),
        );
        assert_eq!(mp.shares.borrow().len(), 1);
        assert!(mp.shares.borrow().contains_key("c_1"));
        assert!(!mp.shares.borrow().contains_key("c_leak"));

        // Cross-org and cross-chat presence/comment frames are dropped
        mp.handle_presence_frame(
            "c_1",
            &json!({
                "state": "ready",
                "orgId": "org_2",
                "chatId": "c_1",
                "presence": [{ "userId": "user_bob", "state": "viewing" }]
            }),
            Some("org_1"),
        );
        mp.handle_presence_frame(
            "c_1",
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "chatId": "c_other",
                "presence": [{ "userId": "user_bob", "state": "viewing" }]
            }),
            Some("org_1"),
        );
        assert!(mp.presence.borrow().is_empty());

        mp.handle_comments_frame(
            "c_1",
            &json!({
                "state": "ready",
                "orgId": "org_2",
                "chatId": "c_1",
                "comments": [{ "seq": 1, "id": "bad_org", "chatId": "c_1", "authorUserId": "user_bob", "body": "leak" }]
            }),
            Some("org_1"),
        );
        mp.handle_comments_frame(
            "c_1",
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "chatId": "c_other",
                "comments": [{ "seq": 1, "id": "bad_chat", "chatId": "c_other", "authorUserId": "user_bob", "body": "leak" }]
            }),
            Some("org_1"),
        );
        assert!(mp.comments.borrow().is_empty());
    }

    #[test]
    fn stale_epoch_and_cross_org_async_actions_reject_without_mutating_state() {
        let mp = Rc::new(Multiplayer::default());
        let epoch0 = mp.reset_for_connection_with_org(Some("org_1".into()));
        *mp.active_chat.borrow_mut() = Some("c_1".into());
        let req_org = Some("org_1".to_string());

        // Cross-org share response rejected without mutating shares
        let cross_org_share = json!({
            "share": { "chatId": "c_other", "orgId": "org_2", "ownerUserId": "user_bob" }
        });
        assert_eq!(
            mp.apply_share_answer(&cross_org_share, epoch0, &req_org, Some("org_1")),
            Err("stale".to_string())
        );
        assert!(mp.shares.borrow().is_empty());

        // Valid share mutates state
        let valid_share = json!({
            "share": { "chatId": "c_1", "orgId": "org_1", "ownerUserId": "user_ada" }
        });
        assert!(mp.apply_share_answer(&valid_share, epoch0, &req_org, Some("org_1")).is_ok());
        assert_eq!(mp.shares.borrow().len(), 1);

        // Epoch bump during in-flight action rejects share and comment mutations
        let _epoch1 = mp.reset_for_connection_with_org(Some("org_1".into()));
        assert_eq!(
            mp.apply_share_answer(&valid_share, epoch0, &req_org, Some("org_1")),
            Err("stale".to_string())
        );
        assert!(mp.shares.borrow().is_empty(), "stale action must not mutate shares");

        let comment_answer = json!({
            "comment": { "seq": 1, "id": "n1", "chatId": "c_1", "authorUserId": "user_ada", "body": "Note" }
        });
        assert_eq!(
            mp.apply_comment_answer(&comment_answer, epoch0, &req_org, Some("org_1"), false),
            Err("stale".to_string())
        );
        assert!(mp.comments.borrow().is_empty(), "stale action must not mutate comments");

        // Org change without epoch bump also rejects
        let cur_epoch = mp.epoch.get();
        assert_eq!(
            mp.check_scope(cur_epoch, &req_org, Some("org_2"), None),
            Err("stale".to_string())
        );
    }

    #[test]
    fn upsert_comment_orders_by_seq_for_active_chat() {
        let mp = Rc::new(Multiplayer::default());
        *mp.active_chat.borrow_mut() = Some("c_1".into());
        mp.upsert_comment(ChatComment {
            seq: 2,
            rev_seq: None,
            id: "n2".into(),
            chat_id: "c_1".into(),
            author_user_id: "user_grace".into(),
            body: "Second".into(),
            reply_to_message_id: None,
            mentions: vec!["user_ada".into()],
            created_at: Json::String("2026-04-01T12:01:00Z".into()),
            edited_at: Json::Null,
            deleted_at: Json::Null,
            ..Default::default()
        });
        mp.upsert_comment(ChatComment {
            seq: 1,
            rev_seq: None,
            id: "n1".into(),
            chat_id: "c_1".into(),
            author_user_id: "user_ada".into(),
            body: "First".into(),
            reply_to_message_id: None,
            mentions: vec![],
            created_at: Json::String("2026-04-01T12:00:00Z".into()),
            edited_at: Json::Null,
            deleted_at: Json::Null,
            ..Default::default()
        });
        let comments = mp.comments.borrow();
        assert_eq!(comments.len(), 2);
        assert_eq!(comments[0].id, "n1");
        assert_eq!(comments[1].id, "n2");
    }

    #[test]
    fn delayed_comment_snapshots_cannot_resurrect_deleted_or_edited_notes_or_force_ready_state() {
        let mp = Rc::new(Multiplayer::default());
        mp.reset_for_connection_with_org(Some("org_1".into()));
        *mp.active_chat.borrow_mut() = Some("c_1".into());
        *mp.comments_state.borrow_mut() = "loading";

        let base = ChatComment {
            seq: 1,
            rev_seq: None,
            id: "n1".into(),
            chat_id: "c_1".into(),
            author_user_id: "user_ada".into(),
            body: "Initial".into(),
            reply_to_message_id: None,
            mentions: vec![],
            created_at: json!(1_760_000_000),
            edited_at: Json::Null,
            deleted_at: Json::Null,
            ..Default::default()
        };
        mp.upsert_comment(base.clone());
        assert_eq!(*mp.comments_state.borrow(), "loading", "upsert_comment must preserve loading state");

        *mp.comments_state.borrow_mut() = "failed";
        *mp.comments_error.borrow_mut() = Some("upstream error".into());
        let edited = ChatComment {
            rev_seq: Some(3),
            body: "Edited".into(),
            edited_at: json!(1_760_000_010),
            ..base.clone()
        };
        mp.upsert_comment(edited.clone());
        assert_eq!(*mp.comments_state.borrow(), "failed", "upsert_comment must preserve failed state");
        assert_eq!(mp.comments_error.borrow().as_deref(), Some("upstream error"));
        assert_eq!(mp.comments.borrow()[0].body, "Edited");

        // Delayed lower-watermark live upsert and snapshot cannot roll back edited note
        mp.upsert_comment(base.clone());
        assert_eq!(mp.comments.borrow()[0].body, "Edited");
        mp.handle_comments_frame(
            "c_1",
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "chatId": "c_1",
                "comments": [
                    { "seq": 1, "id": "n1", "chatId": "c_1", "authorUserId": "user_ada", "body": "Initial" },
                    { "seq": 2, "revSeq": 2, "id": "n2", "chatId": "c_1", "authorUserId": "user_grace", "body": "Second" }
                ]
            }),
            Some("org_1"),
        );
        assert_eq!(*mp.comments_state.borrow(), "ready");
        assert_eq!(mp.comments.borrow().len(), 2);
        assert_eq!(mp.comments.borrow()[0].body, "Edited");

        // Delete n1 at revSeq=5; delayed snapshot at revSeq=3 or equal-watermark live cannot resurrect it
        let deleted = ChatComment {
            rev_seq: Some(5),
            deleted_at: json!(1_760_000_020),
            ..edited.clone()
        };
        mp.upsert_comment(deleted.clone());
        mp.apply_comments_list(
            "c_1",
            vec![
                edited,
                ChatComment {
                    rev_seq: Some(5),
                    deleted_at: Json::Null,
                    ..deleted.clone()
                },
            ],
        );
        assert!(mp.comments.borrow()[0].is_deleted());

        // Delayed snapshot missing a newly posted comment preserves it
        let local_new = ChatComment {
            seq: 3,
            rev_seq: Some(6),
            id: "n3".into(),
            chat_id: "c_1".into(),
            author_user_id: "user_ada".into(),
            body: "Fresh note".into(),
            reply_to_message_id: None,
            mentions: vec![],
            created_at: json!(1_760_000_030),
            edited_at: Json::Null,
            deleted_at: Json::Null,
            ..Default::default()
        };
        mp.upsert_comment(local_new);
        mp.apply_comments_list("c_1", vec![deleted]);
        let comments = mp.comments.borrow();
        let ids: Vec<&str> = comments.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["n1", "n2", "n3"]);
    }

    #[test]
    fn first_share_host_kind_for_normal_desktop_chat_rows() {
        use zgx_script::{ScriptHost, testing::TestApp};

        let src = include_str!("../ui/screens/chat/share_controls.luau");
        let start = src
            .find("local function current_chat_meta")
            .expect("current_chat_meta start");
        let end = src[start..]
            .find("\nlocal function error_message")
            .expect("current_chat_meta end");
        let fn_src = &src[start..start + end];

        let script = format!(
            r#"
local sessions = {{
    now = {{
        peek = function()
            return {{
                chats = {{
                    {{ id = "c_local", device = "laptop-1", title = "Local chat" }},
                    {{ id = "c_personal", device = "cloud-1", title = "Personal cloud chat" }},
                    {{ id = "c_org", device = "org-cloud-1", title = "Org cloud chat" }},
                }},
            }}
        end,
    }},
}}
local chat_store = {{
    session = {{
        peek = function() return nil end,
    }},
}}
local multiplayer = {{}}
local M = {{}}
{fn_src}
local local_meta = current_chat_meta("c_local")
local personal_meta = current_chat_meta("c_personal")
local org_meta = current_chat_meta("c_org")
ui.state("probe_out", {{
    local_hk = local_meta and local_meta.host_kind or "",
    personal_hk = personal_meta and personal_meta.host_kind or "",
    org_hk = org_meta and org_meta.host_kind or "",
}})
return ui.text {{ "ok" }}
"#
        );

        let app = TestApp::new(|runtime| ScriptHost::inline(runtime, "host_kind_probe", &script));
        assert_eq!(app.error(), None);
        let probe = app
            .host
            .states()
            .into_iter()
            .find(|(name, _)| name == "probe_out" || name.ends_with("::probe_out"))
            .map(|(_, val)| val)
            .expect("probe_out state");
        assert_eq!(probe.field("local_hk").map(text).as_deref(), Some("local"));
        assert_eq!(probe.field("personal_hk").map(text).as_deref(), Some("personal_cloud"));
        assert_eq!(probe.field("org_hk").map(text).as_deref(), Some("org_cloud"));

        // Verify first-share params without host_kind let crates/engine infer authoritative host_kind
        let first_share_args = Value::record([
            ("chat_id", Value::from("c_org")),
            ("org_role", Value::from("none")),
            ("host_device_id", Value::from("org-cloud-1")),
            ("title", Value::from("Org cloud chat")),
        ]);
        let params = build_update_share_params(&first_share_args, None).expect("first share params");
        assert!(params.get("hostKind").is_none(), "first share must omit client-guessed hostKind");
        assert_eq!(params["hostDeviceId"], "org-cloud-1");
    }

    #[test]
    fn multi_pane_presence_is_isolated_per_view_instance() {
        use zgx_script::{ScriptHost, testing::TestApp};

        let src = include_str!("../ui/screens/chat/share_controls.luau");
        let view_pos = src.find("function M.View()").expect("M.View");
        assert!(!src[..view_pos].contains("active_presence"));
        assert!(!src[..view_pos].contains("prev_presence_state"));

        let start = src
            .find("-- Per-view presence tracker")
            .expect("presence_tracker start");
        let end = src[start..]
            .find("\n\tlocal prev_view_scope")
            .expect("presence_tracker end");
        let presence_src = &src[start..start + end];

        let script = format!(
            r#"
local presence_calls = ui.state("presence_calls", {{}})
local show_p1 = ui.state("show_p1", true)
local show_p2 = ui.state("show_p2", true)
local auth = {{
    signed_in = ui.state("signed_in", true),
}}
local function auth_org_get() return "org_1" end
local function auth_org_peek() return "org_1" end
local multiplayer = {{
    presence_state = ui.state("presence_state", "ready"),
    share_for = function(id) return {{ chat_id = id }} end,
    peek_share_for = function(id) return {{ chat_id = id }} end,
    set_presence = function(chat_id, state)
        presence_calls:push(chat_id .. ":" .. state)
    end,
}}
local function make_pane(target_chat)
    local chat_id = ui.state("chat_" .. target_chat, target_chat)
    {presence_src}
    return ui.text {{ target_chat }}
end
ui.command {{ id = "close_p1", title = "close p1", run = function() show_p1:set(false) end }}
ui.command {{ id = "close_p2", title = "close p2", run = function() show_p2:set(false) end }}
return ui.row {{
    ui.show(show_p1, function() return make_pane("c1") end),
    ui.show(show_p2, function() return make_pane("c2") end),
}}
"#
        );

        let app = TestApp::new(|runtime| ScriptHost::inline(runtime, "multi_pane_presence", &script));
        app.frames(5);
        assert_eq!(app.error(), None);

        let read_calls = |app: &TestApp| -> Vec<String> {
            app.host
                .states()
                .into_iter()
                .find(|(name, _)| name == "presence_calls" || name.ends_with("::presence_calls"))
                .map(|(_, val)| val.list().iter().map(text).collect())
                .unwrap_or_default()
        };

        assert_eq!(read_calls(&app), vec!["c1:viewing", "c2:viewing"]);

        assert!(app.host.run_command("close_p1"));
        app.frames(5);
        assert_eq!(read_calls(&app), vec!["c1:viewing", "c2:viewing", "c1:left"]);

        assert!(app.host.run_command("close_p2"));
        app.frames(5);
        assert_eq!(
            read_calls(&app),
            vec!["c1:viewing", "c2:viewing", "c1:left", "c2:left"]
        );
    }

    #[test]
    fn delayed_share_snapshots_cannot_roll_back_freeze_or_resurrect_removed_share() {
        let mp = Rc::new(Multiplayer::default());
        mp.reset_for_connection_with_org(Some("org_1".into()));

        let make_share = |chat_id: &str, acl_version: i64, frozen: bool| -> ShareSummary {
            serde_json::from_value(json!({
                "chatId": chat_id,
                "orgId": "org_1",
                "ownerUserId": "user_ada",
                "hostKind": "local",
                "orgRole": "viewer",
                "frozen": frozen,
                "aclVersion": acl_version,
                "role": "owner"
            }))
            .unwrap()
        };

        // Newer freeze at aclVersion=4 cannot be rolled back by stale upsert or delayed snapshot at v=2
        mp.upsert_share(make_share("c_1", 4, true));
        mp.upsert_share(make_share("c_1", 2, false));
        assert!(mp.shares.borrow()["c_1"].frozen);
        assert_eq!(mp.shares.borrow()["c_1"].acl_version, 4);

        mp.apply_shares_list(vec![make_share("c_1", 2, false)], Some("org_1"));
        assert!(mp.shares.borrow()["c_1"].frozen);
        assert_eq!(mp.shares.borrow()["c_1"].acl_version, 4);

        // Stale share_remove at aclVersion=3 (< 4) is ignored
        mp.handle_shares_frame(
            &json!({ "type": "share_remove", "orgId": "org_1", "chatId": "c_1", "aclVersion": 3 }),
            Some("org_1"),
        );
        assert!(mp.shares.borrow().contains_key("c_1"));

        // Authoritative share_removed at aclVersion=5 removes and tombstones c_1
        mp.handle_shares_frame(
            &json!({ "type": "share_removed", "orgId": "org_1", "chatId": "c_1", "aclVersion": 5 }),
            Some("org_1"),
        );
        assert!(!mp.shares.borrow().contains_key("c_1"));

        // Delayed upsert and snapshot at <= 5 cannot resurrect c_1
        mp.upsert_share(make_share("c_1", 5, false));
        mp.upsert_share(make_share("c_1", 4, true));
        mp.apply_shares_list(vec![make_share("c_1", 5, false)], Some("org_1"));
        assert!(!mp.shares.borrow().contains_key("c_1"));

        // Re-share at strictly higher aclVersion=6 succeeds
        mp.upsert_share(make_share("c_1", 6, false));
        assert_eq!(mp.shares.borrow().get("c_1").map(|s| s.acl_version), Some(6));

        // Org switch clears share version tombstones cleanly
        mp.reset_for_org_switch(Some("org_2".into()));
        let org2_share: ShareSummary = serde_json::from_value(json!({
            "chatId": "c_1",
            "orgId": "org_2",
            "ownerUserId": "user_ada",
            "hostKind": "local",
            "orgRole": "none",
            "aclVersion": 1,
            "role": "owner"
        }))
        .unwrap();
        mp.upsert_share(org2_share);
        assert_eq!(mp.shares.borrow().get("c_1").map(|s| s.acl_version), Some(1));
    }

    #[test]
    fn upsert_share_reorders_by_updated_at_and_never_regresses_same_acl_version() {
        let mp = Rc::new(Multiplayer::default());
        mp.reset_for_connection_with_org(Some("org_1".into()));

        let make_share = |chat_id: &str, acl_version: i64, updated_at: i64| -> ShareSummary {
            serde_json::from_value(json!({
                "chatId": chat_id,
                "orgId": "org_1",
                "ownerUserId": "user_ada",
                "hostKind": "local",
                "orgRole": "viewer",
                "frozen": false,
                "aclVersion": acl_version,
                "updatedAt": updated_at,
                "role": "owner"
            }))
            .unwrap()
        };

        mp.apply_shares_list(
            vec![make_share("c_old", 1, 1_000), make_share("c_new", 1, 2_000)],
            Some("org_1"),
        );
        assert_eq!(*mp.shares_order.borrow(), vec!["c_new", "c_old"]);

        // Activity touch bumps updated_at with the same aclVersion -> moves to top
        mp.upsert_share(make_share("c_old", 1, 3_000));
        assert_eq!(*mp.shares_order.borrow(), vec!["c_old", "c_new"]);
        assert_eq!(mp.shares.borrow()["c_old"].updated_at, json!(3_000));

        // Stale upsert or delayed snapshot at the same aclVersion cannot regress updated_at
        mp.upsert_share(make_share("c_old", 1, 1_500));
        assert_eq!(mp.shares.borrow()["c_old"].updated_at, json!(3_000));
        assert_eq!(*mp.shares_order.borrow(), vec!["c_old", "c_new"]);

        mp.apply_shares_list(
            vec![make_share("c_old", 1, 1_200), make_share("c_new", 1, 2_000)],
            Some("org_1"),
        );
        assert_eq!(mp.shares.borrow()["c_old"].updated_at, json!(3_000));
        assert_eq!(*mp.shares_order.borrow(), vec!["c_old", "c_new"]);
    }

    #[test]
    fn fork_chat_params_accepts_snake_and_camel_case_and_emits_rpc_contract() {
        let snake_local = Value::record([
            ("source_chat_id", Value::from("c_shared_1")),
            ("at_message_id", Value::from("m_42")),
            ("title", Value::from("Forked investigation")),
            (
                "target",
                Value::record([
                    ("kind", Value::from("local_space")),
                    ("space_id", Value::from("sp_atlas")),
                    ("branch", Value::from("feat/fork")),
                    ("create_worktree", Value::Bool(true)),
                ]),
            ),
        ]);
        let params = build_fork_chat_params(&snake_local).expect("snake local params");
        assert_eq!(
            params,
            json!({
                "sourceChatId": "c_shared_1",
                "atMessageId": "m_42",
                "target": {
                    "kind": "localSpace",
                    "spaceId": "sp_atlas",
                    "branch": "feat/fork",
                    "createWorktree": true,
                },
                "title": "Forked investigation",
            })
        );

        let camel_cloud = Value::record([
            ("sourceChatId", Value::from("c_shared_2")),
            (
                "target",
                Value::record([
                    ("kind", Value::from("cloud")),
                    ("repoUrl", Value::from("https://github.com/acme/repo")),
                    ("branch", Value::from("main")),
                ]),
            ),
        ]);
        let cloud_params = build_fork_chat_params(&camel_cloud).expect("camel cloud params");
        assert_eq!(
            cloud_params,
            json!({
                "sourceChatId": "c_shared_2",
                "atMessageId": null,
                "target": {
                    "kind": "cloud",
                    "repoUrl": "https://github.com/acme/repo",
                    "branch": "main",
                },
                "title": null,
            })
        );

        let camel_local = Value::record([
            ("sourceChatId", Value::from("c_shared_3")),
            (
                "target",
                Value::record([
                    ("kind", Value::from("localSpace")),
                    ("spaceId", Value::from("sp_borealis")),
                ]),
            ),
        ]);
        let camel_local_params = build_fork_chat_params(&camel_local).expect("camel local params");
        assert_eq!(
            camel_local_params,
            json!({
                "sourceChatId": "c_shared_3",
                "atMessageId": null,
                "target": {
                    "kind": "localSpace",
                    "spaceId": "sp_borealis",
                    "branch": null,
                    "createWorktree": false,
                },
                "title": null,
            })
        );

        let missing_space = Value::record([
            ("source_chat_id", Value::from("c_shared_1")),
            ("target", Value::record([("kind", Value::from("local_space"))])),
        ]);
        assert_eq!(build_fork_chat_params(&missing_space).unwrap_err(), "invalid");

        let bad_kind = Value::record([
            ("source_chat_id", Value::from("c_shared_1")),
            ("target", Value::record([("kind", Value::from("unknown"))])),
        ]);
        assert_eq!(build_fork_chat_params(&bad_kind).unwrap_err(), "invalid");
    }

    #[test]
    fn fork_chat_result_serializes_luau_record() {
        let answer = json!({
            "chatId": "c_fork_99",
            "chat": { "id": "c_fork_99", "title": "Auth fork", "spaceId": "sp_atlas" },
            "forkedFrom": {
                "sourceChatId": "c_shared_1",
                "atMessageId": "m_42",
                "forkedAtMs": 1760000000000_i64,
                "forkedByUserId": "user_ada"
            },
            "copiedMessages": 7
        });
        let val = fork_result_value(&answer).expect("valid ForkChatResult");
        assert_eq!(val.field("chat_id").map(text).as_deref(), Some("c_fork_99"));
        assert_eq!(val.field("copied_messages").and_then(Value::as_f64), Some(7.0));
        let chat = val.field("chat").expect("chat record");
        assert_eq!(chat.field("title").map(text).as_deref(), Some("Auth fork"));
        let origin = val.field("forked_from").expect("forked_from record");
        assert_eq!(origin.field("sourceChatId").map(text).as_deref(), Some("c_shared_1"));
        assert_eq!(origin.field("atMessageId").map(text).as_deref(), Some("m_42"));
    }

    #[test]
    fn fork_chat_cloud_scope_and_m4_errors_map_cleanly() {
        let params = build_fork_chat_params(&Value::record([
            ("source_chat_id", Value::from("sh_org_1")),
            ("target", Value::record([
                ("kind", Value::from("cloud")),
                ("repo_url", Value::from("https://github.com/acme/atlas")),
                ("branch", Value::from("main")),
                ("scope", Value::from("org")),
            ])),
        ]))
        .expect("valid scoped fork");
        assert_eq!(params["target"]["kind"], "cloud");
        assert_eq!(params["target"]["scope"], "org");

        assert_eq!(map_fork_error("member_spend_cap_exceeded: over monthly cap"), "member_spend_cap_exceeded");
        assert_eq!(map_fork_error("org_cloud_disabled"), "org_cloud_disabled");
        assert_eq!(map_fork_error("membership_revoked"), "membership_revoked");
    }

    #[test]
    fn m2_comment_anchors_review_and_reactions_round_trip() {
        let code_anchor = anchor_to_json(&Value::record([
            ("kind", Value::from("code")),
            ("file_path", Value::from("src/auth.rs")),
            ("start_line", Value::from(12.0)),
            ("end_line", Value::from(18.0)),
            ("revision", Value::from("rev-1")),
            ("excerpt", Value::from("fn verify()")),
        ]))
        .expect("code anchor json");
        assert_eq!(code_anchor["kind"], "code");
        assert_eq!(code_anchor["filePath"], "src/auth.rs");
        assert_eq!(code_anchor["startLine"], 12);
        assert_eq!(code_anchor["endLine"], 18);

        let comment = ChatComment {
            seq: 4,
            rev_seq: Some(6),
            id: "cmt_4".into(),
            chat_id: "c_1".into(),
            author_user_id: "u_viewer".into(),
            body: "Check null case".into(),
            reply_to_message_id: None,
            mentions: vec![],
            created_at: json!(1_760_000_000),
            edited_at: Json::Null,
            deleted_at: Json::Null,
            anchor: Some(code_anchor),
            resolved_at: json!(1_760_000_050),
            resolved_by_user_id: Some("u_owner".into()),
            reopened_at: json!(1_760_000_060),
            reopened_by_user_id: Some("u_driver".into()),
            reviewed_request_message_id: Some("m_req".into()),
            reviewed_result_message_id: Some("m_res".into()),
            reviewed_by_user_id: Some("u_driver".into()),
            reviewed_at: json!(1_760_000_020),
        };
        let cv = comment_value(&comment);
        let av = cv.field("anchor").expect("anchor value");
        assert_eq!(av.field("kind").map(text).as_deref(), Some("code"));
        assert_eq!(av.field("file_path").map(text).as_deref(), Some("src/auth.rs"));
        assert_eq!(cv.field("resolved_by_user_id").map(text).as_deref(), Some("u_owner"));
        assert_eq!(cv.field("reviewed_request_message_id").map(text).as_deref(), Some("m_req"));
        assert_eq!(cv.field("reviewed_result_message_id").map(text).as_deref(), Some("m_res"));

        // Reactions frame + monotonic merge + org switch cleanup.
        let mp = Rc::new(Multiplayer::default());
        mp.reset_for_connection_with_org(Some("org_1".into()));
        *mp.active_chat.borrow_mut() = Some("c_1".into());
        mp.handle_reactions_frame(
            "c_1",
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "chatId": "c_1",
                "reactions": [
                    { "seq": 1, "revSeq": 1, "chatId": "c_1", "messageId": "m_1", "userId": "u_1", "emoji": "👍", "createdAt": 100 }
                ]
            }),
            Some("org_1"),
        );
        assert_eq!(*mp.reactions_state.borrow(), "ready");
        assert_eq!(mp.reactions.borrow().len(), 1);

        // Remove at revSeq 2, then reject stale add at revSeq 1.
        mp.upsert_reaction(ChatReaction {
            seq: 1,
            rev_seq: Some(2),
            chat_id: "c_1".into(),
            message_id: "m_1".into(),
            user_id: "u_1".into(),
            emoji: "👍".into(),
            created_at: json!(100),
            removed_at: json!(200),
        });
        assert!(mp.reactions.borrow()[0].is_removed());
        assert_eq!(
            map_rpc_error("HTTP 409 Conflict: {\"error\":\"stale_review_request\"}"),
            "stale_review_request"
        );
        mp.upsert_reaction(ChatReaction {
            seq: 1,
            rev_seq: Some(1),
            chat_id: "c_1".into(),
            message_id: "m_1".into(),
            user_id: "u_1".into(),
            emoji: "👍".into(),
            created_at: json!(100),
            removed_at: Json::Null,
        });
        assert!(mp.reactions.borrow()[0].is_removed());
        assert_eq!(
            map_rpc_error("HTTP 409 Conflict: {\"error\":\"stale_review_request\"}"),
            "stale_review_request"
        );

        // Sign out clears reactions cleanly.
        mp.clear_for_sign_out();
        assert!(mp.reactions.borrow().is_empty());
        assert_eq!(*mp.reactions_state.borrow(), "idle");
    }

    #[test]
    fn m5_proposals_round_trip_monotonic_merge_and_error_mapping() {
        let mp = Rc::new(Multiplayer::default());
        mp.reset_for_connection_with_org(Some("org_1".into()));
        *mp.active_chat.borrow_mut() = Some("c_1".into());

        // Cross-org frame is dropped.
        mp.handle_proposals_frame(
            "c_1",
            &json!({
                "state": "ready",
                "orgId": "org_2",
                "chatId": "c_1",
                "currentRoomHeadSeq": 99,
                "proposals": [{ "seq": 1, "revSeq": 1, "id": "p_bad", "chatId": "c_1", "title": "Nope", "rationale": "x", "status": "open" }]
            }),
            Some("org_1"),
        );
        assert!(mp.proposals.borrow().is_empty());

        // Matching org frame populates proposals and room head seq.
        mp.handle_proposals_frame(
            "c_1",
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "chatId": "c_1",
                "currentRoomHeadSeq": 12,
                "proposals": [{
                    "seq": 1,
                    "revSeq": 2,
                    "id": "p_1",
                    "chatId": "c_1",
                    "authorUserId": "u_viewer",
                    "title": "Fix retry backoff",
                    "rationale": "Avoid burst",
                    "testEvidence": "cargo test: ok",
                    "baseMessageId": "m_2",
                    "baseHeadSeq": 10,
                    "baseBranch": "main",
                    "status": "accepted",
                    "changes": [{
                        "id": "chg-1",
                        "kind": "diff",
                        "filePath": "src/retry.rs",
                        "diffText": "+backoff()"
                    }]
                }]
            }),
            Some("org_1"),
        );
        assert_eq!(*mp.proposals_state.borrow(), "ready");
        assert_eq!(mp.proposals_room_head_seq.get(), 12);
        assert_eq!(mp.proposals.borrow().len(), 1);
        assert_eq!(mp.proposals.borrow()[0].status, "accepted");

        // Stale revSeq 1 snapshot cannot revert status or regress room head seq.
        mp.upsert_proposal(
            ChatProposal {
                seq: 1,
                rev_seq: Some(1),
                id: "p_1".into(),
                chat_id: "c_1".into(),
                status: "open".into(),
                ..ChatProposal::default()
            },
            10,
        );
        assert_eq!(mp.proposals.borrow()[0].status, "accepted");
        assert_eq!(mp.proposals_room_head_seq.get(), 12);

        // Structured proposal errors map cleanly.
        assert_eq!(map_rpc_error("HTTP 409 Conflict: {\"error\":\"stale_base\"}"), "stale_base");
        assert_eq!(map_rpc_error("HTTP 409 Conflict: {\"error\":\"proposal_conflict\"}"), "proposal_conflict");
        assert_eq!(map_rpc_error("HTTP 409 Conflict: {\"error\":\"stale_proposal\"}"), "stale_proposal");
        assert_eq!(map_rpc_error("HTTP 409 Conflict: {\"error\":\"stale_proposal_apply\"}"), "stale_proposal_apply");
        assert_eq!(map_rpc_error("HTTP 409 Conflict: {\"error\":\"proposal_declined\"}"), "proposal_declined");
        assert_eq!(map_rpc_error("HTTP 409 Conflict: {\"error\":\"proposal_request_conflict\"}"), "proposal_request_conflict");
        assert_eq!(map_rpc_error("HTTP 409 Conflict: {\"error\":\"already_applied\"}"), "already_applied");
        assert_eq!(map_rpc_error("HTTP 400 Bad Request: {\"error\":\"invalid_proposal\"}"), "invalid_proposal");
        assert_eq!(map_rpc_error("HTTP 413 Payload Too Large: {\"error\":\"too_large\"}"), "too_large");

        // Sign out clears proposals cleanly.
        mp.clear_for_sign_out();
        assert!(mp.proposals.borrow().is_empty());
        assert_eq!(mp.proposals_room_head_seq.get(), 0);
        assert_eq!(*mp.proposals_state.borrow(), "idle");
    }

    #[test]
    fn m3_inbox_visits_cross_org_filtering_monotonic_merge_and_revocation_purge() {
        let mp = Rc::new(Multiplayer::default());
        mp.reset_for_connection_with_org(Some("org_1".into()));

        // Cross-org inbox frame is ignored completely.
        mp.handle_inbox_frame(
            &json!({
                "state": "ready",
                "orgId": "org_2",
                "unreadCount": 9,
                "notifications": [{
                    "id": "n_other",
                    "recipientUserId": "u_me",
                    "actorUserId": "u_bob",
                    "kind": "mention",
                    "chatId": "c_other",
                    "payload": { "orgId": "org_2" },
                    "createdAt": 100
                }],
                "visits": [{
                    "chatId": "c_other",
                    "userId": "u_me",
                    "lastVisitedAt": 100
                }]
            }),
            Some("org_1"),
        );
        assert!(mp.inbox_notifications.borrow().is_empty());
        assert_eq!(mp.inbox_unread_count.get(), 0);
        assert!(mp.inbox_visits.borrow().is_empty());

        // Valid org_1 frame filters embedded cross-org payload items and publishes both inbox & visits.
        mp.handle_inbox_frame(
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "unreadCount": 2,
                "notifications": [
                    {
                        "id": "n_1",
                        "recipientUserId": "u_me",
                        "actorUserId": "u_ada",
                        "kind": "review_request",
                        "chatId": "c_1",
                        "payload": { "orgId": "org_1", "commentId": "cmt_1" },
                        "createdAt": 1000
                    },
                    {
                        "id": "n_2",
                        "recipientUserId": "u_me",
                        "actorUserId": "u_ada",
                        "kind": "pending_decision",
                        "chatId": "c_2",
                        "payload": { "orgId": "org_1", "decisionKind": "approval" },
                        "createdAt": 2000
                    },
                    {
                        "id": "n_leak",
                        "recipientUserId": "u_me",
                        "actorUserId": "u_bob",
                        "kind": "mention",
                        "chatId": "c_leak",
                        "payload": { "orgId": "org_2" },
                        "createdAt": 3000
                    }
                ],
                "visits": [{
                    "chatId": "c_1",
                    "userId": "u_me",
                    "lastVisitedAt": 1500,
                    "lastMessageId": "m_5",
                    "lastCommentSeq": 4,
                    "lastReactionSeq": 2,
                    "updatedAt": 1500
                }]
            }),
            Some("org_1"),
        );
        assert_eq!(*mp.inbox_state.borrow(), "ready");
        assert_eq!(mp.inbox_unread_count.get(), 2);
        assert_eq!(mp.inbox_notifications.borrow().len(), 2);
        assert_eq!(mp.inbox_notifications.borrow()[0].id, "n_2");
        assert_eq!(mp.inbox_visits.borrow().len(), 1);

        // Stale tie visit replay with lower watermarks does not overwrite last_message_id.
        mp.upsert_visit(ChatVisitItem {
            chat_id: "c_1".into(),
            user_id: "u_me".into(),
            last_visited_at: 1500,
            last_message_id: Some("m_old".into()),
            last_comment_seq: 1,
            last_reaction_seq: 1,
            updated_at: 1500,
        });
        assert_eq!(
            mp.inbox_visits.borrow()[0].last_message_id.as_deref(),
            Some("m_5")
        );

        // Mark n_1 read updates cached notification and authoritative unread_count.
        mp.apply_notifications_read(
            &["n_1".into()],
            false,
            None,
            None,
            None,
            Some(json!(2500)),
            Some(1),
        );
        assert_eq!(mp.inbox_unread_count.get(), 1);
        assert!(
            mp.inbox_notifications
                .borrow()
                .iter()
                .find(|n| n.id == "n_1")
                .unwrap()
                .is_read()
        );

        // Removing share c_2 purges its inbox notifications, records cleared_chat_id, and decrements unread_count.
        mp.remove_share("c_2", Some(2), Some("unshared"), &[]);
        assert_eq!(mp.inbox_unread_count.get(), 0);
        assert!(
            mp.inbox_notifications
                .borrow()
                .iter()
                .all(|n| n.chat_id.as_deref() != Some("c_2"))
        );
        let after_remove = mp.inbox_value();
        let last_sync = after_remove.field("last_sync").expect("last_sync present");
        assert_eq!(
            last_sync.field("cleared_chat_id"),
            Some(&Value::from("c_2"))
        );

        // Ready inbox frames forward syncSeq + lastSync (e.g., clearedIds from server clear).
        mp.handle_inbox_frame(
            &json!({
                "state": "ready",
                "orgId": "org_1",
                "notifications": [],
                "unreadCount": 0,
                "syncSeq": 42,
                "lastSync": { "unreadCount": 0, "clearedIds": ["dec_notif_1"] },
                "visits": []
            }),
            Some("org_1"),
        );
        let synced_val = mp.inbox_value();
        assert_eq!(synced_val.field("sync_seq"), Some(&Value::from(42.0)));
        assert_eq!(
            synced_val
                .field("last_sync")
                .and_then(|v| v.field("cleared_ids")),
            Some(&Value::List(vec![Value::from("dec_notif_1")].into()))
        );

        // Switching org clears inbox & visits immediately.
        mp.reset_for_org_switch(Some("org_2".into()));
        assert!(mp.inbox_notifications.borrow().is_empty());
        assert_eq!(mp.inbox_unread_count.get(), 0);
        assert!(mp.inbox_visits.borrow().is_empty());

        // Sign out resets to idle.
        mp.clear_for_sign_out();
        assert_eq!(*mp.inbox_state.borrow(), "idle");
    }

    #[test]
    fn m4_presence_viewport_and_pointer_serialization_and_expiry_filter() {
        let future_exp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64
            + 60_000;
        let past_exp = 1_000_i64;

        let active = PresenceMember {
            user_id: "u_grace".into(),
            device_id: Some("dev_laptop".into()),
            state: "viewing".into(),
            role: Some("owner".into()),
            updated_at: json!(1760000100000_i64),
            viewport: Some(json!({
                "kind": "preview",
                "previewId": "svc_web",
                "previewPath": "/billing",
                "revision": "started:1760000000",
                "seq": 3,
                "updatedAt": 1760000100000_i64
            })),
            pointer: Some(json!({
                "kind": "preview",
                "targetId": "svc_web",
                "subtarget": "/billing",
                "revision": "started:1760000000",
                "x": 0.4,
                "y": 0.5,
                "rect": { "x": 0.3, "y": 0.4, "w": 0.2, "h": 0.1 },
                "label": "Pay",
                "seq": 5,
                "expiresAt": future_exp
            })),
            open_door: Some(true),
            typing_draft: Some("Should ignore when viewing".into()),
        };
        let v = presence_value(&active);
        assert_eq!(v.field("open_door"), Some(&Value::Bool(true)));
        assert_eq!(v.field("typing_draft"), Some(&Value::Nil));

        let typing = PresenceMember {
            state: "typing".into(),
            typing_draft: Some("Checking retry key".into()),
            ..active.clone()
        };
        let v_typing = presence_value(&typing);
        assert_eq!(v_typing.field("typing_draft"), Some(&Value::from("Checking retry key")));
        let vp = v.field("viewport").expect("viewport present");
        assert_eq!(vp.field("kind"), Some(&Value::from("preview")));
        assert_eq!(vp.field("preview_id"), Some(&Value::from("svc_web")));
        assert_eq!(vp.field("preview_path"), Some(&Value::from("/billing")));
        let ptr = v.field("pointer").expect("active pointer present");
        assert_eq!(ptr.field("target_id"), Some(&Value::from("svc_web")));
        assert_eq!(ptr.field("label"), Some(&Value::from("Pay")));

        let expired = PresenceMember {
            pointer: Some(json!({
                "kind": "preview",
                "targetId": "svc_web",
                "x": 0.4,
                "y": 0.5,
                "seq": 5,
                "expiresAt": past_exp
            })),
            ..active.clone()
        };
        let v_exp = presence_value(&expired);
        assert_eq!(v_exp.field("pointer"), Some(&Value::Nil));

        let no_expiry = PresenceMember {
            pointer: Some(json!({
                "kind": "preview",
                "targetId": "svc_web",
                "x": 0.4,
                "y": 0.5,
                "seq": 6,
                "expiresAt": 0
            })),
            ..active
        };
        let v_no_exp = presence_value(&no_expiry);
        assert_eq!(v_no_exp.field("pointer"), Some(&Value::Nil));

        // Explicit false encodes JSON null for clearing viewport / pointer over SetChatPresence.
        assert_eq!(viewport_to_json(&Value::Bool(false)), Some(Json::Null));
        assert_eq!(pointer_to_json(&Value::Bool(false)), Some(Json::Null));
    }

    #[test]
    fn m4_pane_presence_tracks_up_to_six_panes_filters_org_and_purges_revoked_share() {
        let mp = Rc::new(Multiplayer::default());
        mp.reset_for_connection_with_org(Some("org_a".into()));

        // Cap at MAX_PANE_PRESENCE (6) and deduplicate.
        mp.set_pane_presence_chats(vec![
            "c1".into(),
            "c2".into(),
            "c1".into(),
            "c3".into(),
            "c4".into(),
            "c5".into(),
            "c6".into(),
            "c7".into(),
        ]);
        assert_eq!(mp.pane_presence_order.borrow().len(), MAX_PANE_PRESENCE);
        assert!(mp.pane_presence.borrow().contains_key("c1"));
        assert!(!mp.pane_presence.borrow().contains_key("c7"));

        // Matching org frame populates pane presence including openDoor.
        mp.handle_pane_presence_frame(
            "c2",
            &json!({
                "orgId": "org_a",
                "chatId": "c2",
                "state": "ready",
                "members": [{
                    "userId": "u_sam",
                    "deviceId": "dev_1",
                    "state": "viewing",
                    "role": "owner",
                    "updatedAt": 1760000100000_i64,
                    "openDoor": true
                }]
            }),
            Some("org_a"),
        );
        // Cross-org frame is ignored.
        mp.handle_pane_presence_frame(
            "c2",
            &json!({
                "orgId": "org_other",
                "chatId": "c2",
                "state": "ready",
                "members": [{
                    "userId": "u_intruder",
                    "deviceId": "dev_x",
                    "state": "viewing",
                    "role": "viewer",
                    "updatedAt": 1760000100001_i64
                }]
            }),
            Some("org_a"),
        );

        let snap = mp.pane_presence_value();
        let chats = snap.field("chats").expect("chats record");
        let c2 = chats.field("c2").expect("c2 slot");
        assert_eq!(c2.field("state"), Some(&Value::from("ready")));
        let members = match c2.field("members") {
            Some(Value::List(l)) => l.clone(),
            other => panic!("expected members list, got {other:?}"),
        };
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].field("user_id"), Some(&Value::from("u_sam")));
        assert_eq!(members[0].field("open_door"), Some(&Value::Bool(true)));

        // Switching active chat does NOT wipe pane_presence.
        mp.clear_active_watches();
        assert!(mp.pane_presence.borrow().contains_key("c2"));

        // Revoking share purges pane presence immediately.
        mp.remove_share("c2", Some(2), Some("unshared"), &[]);
        assert!(!mp.pane_presence.borrow().contains_key("c2"));
        assert!(!mp.pane_presence_order.borrow().iter().any(|id| id == "c2"));
    }

    #[test]
    fn control_grants_bridge_enforces_monotonic_merge_clock_expiry_and_error_mapping() {
        let mp = Rc::new(Multiplayer::default());
        mp.reset_for_connection_with_org(Some("org_1".into()));
        *mp.active_chat.borrow_mut() = Some("c_ctrl".into());

        // Legacy share without supportsControlGrants defaults false (fail-closed).
        let legacy: ShareSummary = serde_json::from_value(json!({
            "chatId": "c_ctrl",
            "orgId": "org_1",
            "ownerUserId": "u_owner",
            "hostKind": "local",
            "role": "viewer"
        }))
        .unwrap();
        assert!(!legacy.supports_control_grants);
        assert_eq!(
            share_value(&legacy).field("supports_control_grants"),
            Some(&Value::Bool(false))
        );
        mp.upsert_share(legacy);

        let now = current_epoch_ms();
        let active_frame = json!({
            "state": "ready",
            "orgId": "org_1",
            "chatId": "c_ctrl",
            "supportsControlGrants": true,
            "activeGrant": {
                "seq": 1,
                "revSeq": 2,
                "id": "cg_1",
                "chatId": "c_ctrl",
                "requesterUserId": "u_viewer",
                "scope": "one_turn",
                "status": "approved",
                "maxTurns": 1,
                "usedTurns": 0
            },
            "grants": [{
                "seq": 1,
                "revSeq": 2,
                "id": "cg_1",
                "chatId": "c_ctrl",
                "requesterUserId": "u_viewer",
                "scope": "one_turn",
                "status": "approved",
                "maxTurns": 1,
                "usedTurns": 0
            }]
        });
        // Even with frame activeGrant, legacy share with supportsControlGrants=false stays fail-closed.
        mp.handle_control_grants_frame("c_ctrl", &active_frame, Some("org_1"));
        assert_eq!(mp.active_control_grant_scope("c_ctrl"), None);

        // Upgrade share to supportsControlGrants=true -> active scope opens.
        let supported: ShareSummary = serde_json::from_value(json!({
            "chatId": "c_ctrl",
            "orgId": "org_1",
            "ownerUserId": "u_owner",
            "hostKind": "local",
            "role": "viewer",
            "aclVersion": 2,
            "supportsControlGrants": true
        }))
        .unwrap();
        mp.upsert_share(supported);
        mp.handle_control_grants_frame("c_ctrl", &active_frame, Some("org_1"));
        assert_eq!(
            mp.active_control_grant_scope("c_ctrl").as_deref(),
            Some("one_turn")
        );

        // Terminal revoke wins and stale approved frame at lower revSeq cannot roll it back.
        mp.upsert_control_grant(
            serde_json::from_value(json!({
                "seq": 1,
                "revSeq": 3,
                "id": "cg_1",
                "chatId": "c_ctrl",
                "requesterUserId": "u_viewer",
                "scope": "one_turn",
                "status": "revoked",
                "revokedByUserId": "u_owner"
            }))
            .unwrap(),
        );
        assert_eq!(mp.active_control_grant_scope("c_ctrl"), None);
        mp.upsert_control_grant(
            serde_json::from_value(json!({
                "seq": 1,
                "revSeq": 2,
                "id": "cg_1",
                "chatId": "c_ctrl",
                "requesterUserId": "u_viewer",
                "scope": "one_turn",
                "status": "approved"
            }))
            .unwrap(),
        );
        assert_eq!(mp.control_grants.borrow()[0].status, "revoked");

        // Clock-expired 15m grant is never active even before server sweeps.
        let expired_15m = json!({
            "state": "ready",
            "orgId": "org_1",
            "chatId": "c_ctrl",
            "supportsControlGrants": true,
            "activeGrant": {
                "seq": 2,
                "revSeq": 4,
                "id": "cg_2",
                "chatId": "c_ctrl",
                "requesterUserId": "u_viewer",
                "scope": "fifteen_minutes",
                "status": "approved",
                "expiresAt": now - 1_000
            },
            "grants": []
        });
        mp.handle_control_grants_frame("c_ctrl", &expired_15m, Some("org_1"));
        assert_eq!(mp.active_control_grant_scope("c_ctrl"), None);

        // Error mapping preserves all control grant error codes.
        for code in [
            "incompatible_host",
            "pending_request_exists",
            "control_grant_request_conflict",
            "stale_control_grant",
            "already_has_control",
            "turn_already_used",
            "grant_expired",
            "grant_revoked",
            "command_already_dispatched",
            "command_id_conflict",
            "local_driver_confirmation_required",
            "invalid_transition",
            "provider_tos_owner_only",
        ] {
            assert_eq!(map_rpc_error(&format!("RPC failed: {code}")), code);
        }
        assert_eq!(
            map_rpc_error("Google Antigravity Terms of Service do not allow sharing an individual Antigravity account across users."),
            "provider_tos_owner_only:antigravity_consumer_oauth"
        );
        assert_eq!(
            map_rpc_error("OpenAI Terms of Use do not allow sharing an individual ChatGPT/Codex account across users."),
            "provider_tos_owner_only:codex_consumer_oauth"
        );
        assert_eq!(
            map_rpc_error("Anthropic Consumer Terms do not allow sharing an individual Claude account across users."),
            "provider_tos_owner_only:claude_consumer_oauth"
        );
        assert_eq!(
            map_rpc_error(r#"HTTP 403 Forbidden: {"error":"provider_tos_owner_only","reason":"codex_consumer_oauth"}"#),
            "provider_tos_owner_only:codex_consumer_oauth"
        );
        assert_eq!(
            map_rpc_error(r#"HTTP 403 Forbidden: {"error":"provider_tos_owner_only","reason":"claude_consumer_oauth"}"#),
            "provider_tos_owner_only:claude_consumer_oauth"
        );
        assert_eq!(
            map_rpc_error("This agent's credential provenance cannot be verified as shareable across users. Keep teammates as Viewers (Team Notes and Fork & Propose remain available), or use a verified API key / enterprise auth / Org Cloud for shared driving."),
            "provider_tos_owner_only:unverified_provider_auth"
        );
        assert_eq!(
            map_rpc_error(r#"HTTP 403 Forbidden: {"error":"provider_tos_owner_only","reason":"unverified_provider_auth"}"#),
            "provider_tos_owner_only:unverified_provider_auth"
        );
        assert_eq!(
            map_rpc_error("RPC failed: provider_tos_owner_only:unverified_provider_auth"),
            "provider_tos_owner_only:unverified_provider_auth"
        );
        assert_eq!(
            map_rpc_error(r#"HTTP 403 Forbidden: {"error":"provider_tos_owner_only","reason":"future_provider_oauth"}"#),
            "provider_tos_owner_only"
        );
    }

    #[test]
    fn owner_driven_reason_round_trips_through_share_value_and_update_share_params() {
        for reason in [
            "antigravity_consumer_oauth",
            "codex_consumer_oauth",
            "claude_consumer_oauth",
            "unverified_provider_auth",
        ] {
            let raw = json!({
                "chatId": "c_oauth",
                "orgId": "org_1",
                "ownerUserId": "user_ada",
                "hostKind": "local",
                "orgRole": "viewer",
                "role": "owner",
                "ownerDrivenReason": reason
            });
            let parsed: ShareSummary = serde_json::from_value(raw).expect("valid ShareSummary");
            assert_eq!(parsed.owner_driven_reason.as_deref(), Some(reason));
            let val = share_value(&parsed);
            assert_eq!(val.field("owner_driven_reason").map(text).as_deref(), Some(reason));

            let omitted = build_update_share_params(
                &Value::record([("chat_id", Value::from("c_oauth")), ("org_role", Value::from("viewer"))]),
                Some(&parsed),
            )
            .expect("omitted params");
            assert!(omitted.get("ownerDrivenReason").is_none());

            let forwarded = build_update_share_params(
                &Value::record([
                    ("chat_id", Value::from("c_oauth")),
                    ("org_role", Value::from("viewer")),
                    ("owner_driven_reason", Value::from(reason)),
                ]),
                Some(&parsed),
            )
            .expect("forwarded params");
            assert_eq!(forwarded["ownerDrivenReason"], reason);

            let cleared = build_update_share_params(
                &Value::record([
                    ("chat_id", Value::from("c_oauth")),
                    ("org_role", Value::from("viewer")),
                    ("owner_driven_reason", Value::from("")),
                ]),
                Some(&parsed),
            )
            .expect("cleared params");
            assert_eq!(cleared["ownerDrivenReason"], Json::Null);
        }
    }

    #[test]
    fn removed_non_owner_share_stays_read_only_while_unshared_owner_stays_writable() {
        let mp = Rc::new(Multiplayer::default());
        mp.reset_for_connection_with_org(Some("org_1".into()));
        mp.upsert_share(ShareSummary {
            chat_id: "c_viewer".into(),
            root_chat_id: Some("c_viewer".into()),
            org_id: "org_1".into(),
            owner_user_id: "u_owner".into(),
            host_device_id: Some("dev_owner".into()),
            host_kind: "local".into(),
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: Some("Viewer share".into()),
            org_role: "none".into(),
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 2,
            updated_at: Json::from(100),
            role: "viewer".into(),
            members: vec![],
            supports_control_grants: true,
            owner_driven_reason: None,
        });
        mp.upsert_share(ShareSummary {
            chat_id: "c_owner".into(),
            root_chat_id: Some("c_owner".into()),
            org_id: "org_1".into(),
            owner_user_id: "u_me".into(),
            host_device_id: Some("dev_me".into()),
            host_kind: "local".into(),
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: Some("Owner share".into()),
            org_role: "none".into(),
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 2,
            updated_at: Json::from(100),
            role: "owner".into(),
            members: vec![],
            supports_control_grants: true,
            owner_driven_reason: None,
        });

        mp.remove_share("c_viewer", Some(3), Some("unshared"), &[]);
        mp.remove_share("c_owner", Some(3), Some("unshared"), &[]);
        assert!(mp
            .share_versions
            .borrow()
            .get("c_viewer")
            .is_some_and(|v| v.removed && v.last_non_owner));
        assert!(mp
            .share_versions
            .borrow()
            .get("c_owner")
            .is_some_and(|v| v.removed && !v.last_non_owner));
    }

    #[test]
    fn settings_store_ensure_members_refreshes_stale_and_unknown_members() {
        use zgx_script::{ScriptHost, testing::TestApp};

        let src = include_str!("../ui/screens/settings/store.luau");
        let start = src
            .find("function M.load_members()")
            .expect("load_members start");
        let end = src[start..]
            .find("\nfunction M.load_invitations()")
            .expect("load_members end");
        let fn_src = &src[start..start + end];

        let script = format!(
            r#"
local now = 1000
local orig_time = os.time
local os = setmetatable({{ time = function() return now end }}, {{ __index = os }})

local fetches = 0
local server_members = {{
    {{ id = "m1", user_id = "u_me", name = "Harrison" }},
}}
local M = {{
    org = ui.state("test_org", nil),
    members = ui.state("test_members", {{}}),
    status = ui.state("test_status", {{}}),
}}
local auth = {{
    signed_in = ui.state("test_signed_in", true),
    account = ui.state("test_account", {{ organization_id = "org_1" }}),
    user = ui.state("test_user", {{ id = "u_me" }}),
}}
local function org_id()
    return auth.account:peek().organization_id
end
local function set_status(k, v)
    M.status:set_key(k, v)
end
local seq = 0
local function ask(_)
    seq += 1
    local mine = seq
    return function() return seq == mine end
end
local host = {{
    call = function(name, oid)
        assert(name == "account.members" and oid == "org_1")
        fetches += 1
        local snap = table.clone(server_members)
        return {{
            after = function(_, ok)
                ok(snap)
            end,
        }}
    end,
}}
local MEMBERS_TTL_SECS = 60
local members_loaded_at = ui.state("test_members_loaded_at", 0)
local members_in_flight = false
{fn_src}

-- First ensure_members works even when M.org is nil (falls back to auth.account.organization_id).
M.ensure_members(30)
local after_first = fetches

-- Within TTL, a second call is skipped.
now = 1015
M.ensure_members(30)
local after_fresh = fetches

-- A brand-new teammate joins; ensure_member_known refreshes after the 10s cooldown.
table.insert(server_members, {{ id = "m2", user_id = "u_new", name = "Everyday Distance", username = "everydaydistance" }})
M.ensure_member_known("u_new")
local after_unknown = fetches
local count_after_unknown = #M.members:peek()

-- Past the 30s TTL, ensure_members(30) refreshes again.
now = 1050
M.ensure_members(30)
local after_stale = fetches

ui.state("probe_members", {{
    after_first = after_first,
    after_fresh = after_fresh,
    after_unknown = after_unknown,
    count_after_unknown = count_after_unknown,
    after_stale = after_stale,
}})
return ui.text {{ "ok" }}
"#
        );

        let app = TestApp::new(|runtime| ScriptHost::inline(runtime, "members_refresh_probe", &script));
        assert_eq!(app.error(), None);
        let probe = app
            .host
            .states()
            .into_iter()
            .find(|(name, _)| name == "probe_members" || name.ends_with("::probe_members"))
            .map(|(_, val)| val)
            .expect("probe_members state");
        assert_eq!(probe.field("after_first").and_then(Value::as_f64), Some(1.0));
        assert_eq!(probe.field("after_fresh").and_then(Value::as_f64), Some(1.0));
        assert_eq!(probe.field("after_unknown").and_then(Value::as_f64), Some(2.0));
        assert_eq!(probe.field("count_after_unknown").and_then(Value::as_f64), Some(2.0));
        assert_eq!(probe.field("after_stale").and_then(Value::as_f64), Some(3.0));
    }

    #[test]
    fn clear_active_watches_batches_reactive_flushes_and_publish_is_reentrant_safe() {
        use zgx_script::{ScriptHost, testing::TestApp};

        let app = TestApp::new(|runtime| ScriptHost::inline(runtime, "mp_batch", "return ui.text { \"ok\" }"));
        let mp = Rc::new(Multiplayer::default());

        let presence = app.host.shared("multiplayer.presence", mp.presence_value());
        let comments = app.host.shared("multiplayer.comments", mp.comments_value());
        let reactions = app.host.shared("multiplayer.reactions", mp.reactions_value());
        let proposals = app.host.shared("multiplayer.proposals", mp.proposals_value());
        let control_grants = app.host.shared("multiplayer.control_grants", mp.control_grants_value());

        mp.presence_shared.borrow_mut().push((1, presence.clone()));
        mp.comments_shared.borrow_mut().push((1, comments.clone()));
        mp.reactions_shared.borrow_mut().push((1, reactions.clone()));
        mp.proposals_shared.borrow_mut().push((1, proposals.clone()));
        mp.control_grants_shared.borrow_mut().push((1, control_grants.clone()));
        mp.runtimes.borrow_mut().push((1, app.ui.runtime.clone()));

        // Transition all 5 active signals to "ready" so clearing changes every one of them.
        *mp.active_chat.borrow_mut() = Some("c_batch".into());
        *mp.presence_state.borrow_mut() = "ready";
        *mp.comments_state.borrow_mut() = "ready";
        *mp.reactions_state.borrow_mut() = "ready";
        *mp.proposals_state.borrow_mut() = "ready";
        *mp.control_grants_state.borrow_mut() = "ready";
        mp.batch(|| {
            mp.publish_presence();
            mp.publish_comments();
            mp.publish_reactions();
            mp.publish_proposals();
            mp.publish_control_grants();
        });

        let flush_runs = Rc::new(Cell::new(0usize));
        let runs_cb = flush_runs.clone();
        let (p_sig, c_sig, r_sig, pr_sig, cg_sig) = (
            presence.signal(),
            comments.signal(),
            reactions.signal(),
            proposals.signal(),
            control_grants.signal(),
        );
        let mp_reenter = mp.clone();
        let _effect = app.ui.runtime.effect(move || {
            let _ = p_sig.get();
            let _ = c_sig.get();
            let _ = r_sig.get();
            let _ = pr_sig.get();
            let _ = cg_sig.get();
            // Simulate re-entrant mutation of shared slot table during reactive flush (e.g. window close).
            let _guard = mp_reenter.presence_shared.borrow_mut();
            runs_cb.set(runs_cb.get() + 1);
        });
        assert_eq!(flush_runs.get(), 1, "initial effect subscription run");

        flush_runs.set(0);
        mp.clear_active_watches();
        assert_eq!(
            flush_runs.get(),
            1,
            "clear_active_watches must flush all 5 signals in a single reactive batch"
        );
    }

    #[test]
    fn share_archived_field_roundtrips_and_blocks_active_control_grants() {
        let mp = Rc::new(Multiplayer::default());
        mp.reset_for_connection_with_org(Some("org_1".into()));

        let unarchived: ShareSummary = serde_json::from_value(json!({
            "chatId": "c_arch",
            "orgId": "org_1",
            "ownerUserId": "u_owner",
            "hostKind": "org_cloud",
            "role": "viewer",
            "aclVersion": 1,
            "supportsControlGrants": true
        }))
        .unwrap();
        assert!(!unarchived.archived, "archived defaults false");
        assert_eq!(share_value(&unarchived).field("archived"), Some(&Value::Bool(false)));

        let archived: ShareSummary = serde_json::from_value(json!({
            "chatId": "c_arch",
            "orgId": "org_1",
            "ownerUserId": "u_owner",
            "hostKind": "org_cloud",
            "role": "viewer",
            "archived": true,
            "aclVersion": 2,
            "supportsControlGrants": true
        }))
        .unwrap();
        assert!(archived.archived);
        assert_eq!(share_value(&archived).field("archived"), Some(&Value::Bool(true)));

        // Even with an approved active grant, archived share must block active_control_grant_scope.
        *mp.active_chat.borrow_mut() = Some("c_arch".into());
        *mp.control_grants_state.borrow_mut() = "ready";
        mp.control_grants_supports.set(true);
        *mp.control_grants_active.borrow_mut() = Some(ChatControlGrant {
            id: "cg_1".into(),
            chat_id: "c_arch".into(),
            requester_user_id: "u_guest".into(),
            scope: "session".into(),
            status: "approved".into(),
            expires_at: Json::Null,
            ..ChatControlGrant::default()
        });
        mp.upsert_share(unarchived);
        assert_eq!(mp.active_control_grant_scope("c_arch").as_deref(), Some("session"));
        mp.upsert_share(archived);
        assert_eq!(mp.active_control_grant_scope("c_arch"), None);
    }

    #[test]
    fn remove_share_tears_down_active_watches_purges_child_inbox_and_records_removed_reasons() {
        let mp = Rc::new(Multiplayer::default());
        mp.reset_for_connection_with_org(Some("org_1".into()));

        let make_viewer = |chat_id: &str, acl: i64| -> ShareSummary {
            serde_json::from_value(json!({
                "chatId": chat_id,
                "orgId": "org_1",
                "ownerUserId": "u_owner",
                "hostKind": "org_cloud",
                "role": "viewer",
                "aclVersion": acl
            }))
            .unwrap()
        };
        mp.upsert_share(make_viewer("c_parent", 2));
        mp.upsert_share(make_viewer("c_child", 2));

        // Seed pane presence, inbox notifications, and visits for both parent and child.
        mp.pane_presence.borrow_mut().insert("c_parent".into(), PanePresenceSlot::default());
        mp.pane_presence.borrow_mut().insert("c_child".into(), PanePresenceSlot::default());
        *mp.pane_presence_order.borrow_mut() = vec!["c_parent".into(), "c_child".into()];
        *mp.inbox_notifications.borrow_mut() = vec![
            OrgNotificationItem {
                id: "n_parent".into(),
                chat_id: Some("c_parent".into()),
                ..OrgNotificationItem::default()
            },
            OrgNotificationItem {
                id: "n_child".into(),
                chat_id: Some("c_child".into()),
                ..OrgNotificationItem::default()
            },
            OrgNotificationItem {
                id: "n_other".into(),
                chat_id: Some("c_other".into()),
                ..OrgNotificationItem::default()
            },
        ];
        mp.inbox_unread_count.set(3);
        *mp.inbox_visits.borrow_mut() = vec![
            ChatVisitItem { chat_id: "c_parent".into(), ..ChatVisitItem::default() },
            ChatVisitItem { chat_id: "c_child".into(), ..ChatVisitItem::default() },
            ChatVisitItem { chat_id: "c_other".into(), ..ChatVisitItem::default() },
        ];

        // Mark c_child as the active watched chat to verify child teardown on parent deletion.
        *mp.active_chat.borrow_mut() = Some("c_child".into());
        *mp.watching_chat.borrow_mut() = Some("c_child".into());
        *mp.presence_state.borrow_mut() = "ready";
        *mp.comments_state.borrow_mut() = "ready";
        *mp.reactions_state.borrow_mut() = "ready";
        *mp.proposals_state.borrow_mut() = "ready";
        *mp.control_grants_state.borrow_mut() = "ready";
        mp.comments.borrow_mut().push(ChatComment {
            id: "cm_1".into(),
            chat_id: "c_child".into(),
            body: "note".into(),
            ..ChatComment::default()
        });

        mp.handle_shares_frame(
            &json!({
                "type": "share_removed",
                "orgId": "org_1",
                "chatId": "c_parent",
                "aclVersion": 5,
                "reason": "chat_deleted",
                "childChatIds": ["c_child"]
            }),
            Some("org_1"),
        );

        assert!(!mp.shares.borrow().contains_key("c_parent"));
        assert!(!mp.shares.borrow().contains_key("c_child"));
        assert!(!mp.pane_presence.borrow().contains_key("c_parent"));
        assert!(!mp.pane_presence.borrow().contains_key("c_child"));

        // Active watches must be torn down cleanly.
        assert_eq!(*mp.watching_chat.borrow(), None);
        assert_eq!(*mp.presence_state.borrow(), "idle");
        assert_eq!(*mp.comments_state.borrow(), "idle");
        assert_eq!(*mp.reactions_state.borrow(), "idle");
        assert_eq!(*mp.proposals_state.borrow(), "idle");
        assert_eq!(*mp.control_grants_state.borrow(), "idle");
        assert!(mp.comments.borrow().is_empty());

        // Inbox notifications & visits for BOTH parent and child are purged, leaving c_other intact.
        assert_eq!(mp.inbox_unread_count.get(), 1);
        assert_eq!(mp.inbox_notifications.borrow().len(), 1);
        assert_eq!(mp.inbox_notifications.borrow()[0].chat_id.as_deref(), Some("c_other"));
        assert_eq!(mp.inbox_visits.borrow().len(), 1);
        assert_eq!(mp.inbox_visits.borrow()[0].chat_id, "c_other");

        // Removed reasons are recorded and published in shares_value().
        assert_eq!(
            mp.removed_share_reasons.borrow().get("c_parent").map(String::as_str),
            Some("chat_deleted")
        );
        assert_eq!(
            mp.removed_share_reasons.borrow().get("c_child").map(String::as_str),
            Some("chat_deleted")
        );
        let published = mp.shares_value();
        let reasons = published.field("removed_reasons").expect("removed_reasons field");
        assert_eq!(reasons.field("c_parent"), Some(&Value::from("chat_deleted")));
        assert_eq!(reasons.field("c_child"), Some(&Value::from("chat_deleted")));

        // Re-sharing at a strictly higher aclVersion clears the removed reason.
        mp.upsert_share(make_viewer("c_parent", 6));
        assert!(!mp.removed_share_reasons.borrow().contains_key("c_parent"));
    }

    #[test]
    fn part2_delete_and_archive_luau_regression_suites_pass() {
        let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
        for filter in [
            "multiplayer-control-grants:",
            "sidebar sharing:",
            "its menu opens it, restores it, or deletes it once asked",
            "Delete all names how many and their Cloud machines, and deletes those still archived",
            "Delete all's line for one session on Cloud",
            "Delete all says how many it couldn't delete",
            "the home says where the session runs: its device, project and branch, by name alone",
            "each row opens what it says: browser, file viewer, terminal, side chat, fork",
            "Back goes more than 100 places back, to where the window started",
            "a side chat's tab shows its project's tile, not the side chat's glyph",
            "a chat kept in two tabs stays in the first",
        ] {
            let report = zgx_script::test_runner::run(&ui, Some(filter), |outcome| {
                if let Some(failure) = &outcome.failure {
                    eprintln!("{}: {failure}", outcome.name);
                }
            })
            .expect("luau tests run");
            assert!(!report.outcomes.is_empty(), "no test matched {filter:?}");
            assert_eq!(report.failed(), 0, "{filter}: {report:?}");
        }
    }
}
