use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use cielon_doc::{MessagePart, SessionCommandPayload};
use cielon_proto::{SessionHostKind, SharedPeerGrant, WorkspaceTarget};
use cielon_rpc::{RpcError, is_liveness_probe, methods};

use super::EngineRpc;

fn denied(message: impl Into<String>) -> RpcError {
    RpcError::PermissionDenied(message.into())
}

fn ensure_safe_git_ref_param(params: &Value, key: &str) -> Result<(), RpcError> {
    let Some(value) = params.get(key) else {
        return Ok(());
    };
    if value.is_null() {
        return Ok(());
    }
    let Some(raw) = value.as_str() else {
        return Err(denied(format!("invalid {key}")));
    };
    crate::diff_sync::validate_git_ref_arg(raw).map_err(|_| denied(format!("invalid {key}")))?;
    Ok(())
}

fn contains_git_or_parent(raw: &str) -> bool {
    if raw.contains('\0') || raw.contains('\\') || raw.contains('?') || raw.chars().any(char::is_control) {
        return true;
    }
    Path::new(raw).components().any(|component| match component {
        Component::ParentDir => true,
        Component::Normal(part) => {
            let s = part.to_string_lossy();
            s.eq_ignore_ascii_case(".git")
        }
        _ => false,
    })
}

fn canonical_with_existing_ancestor(path: &Path) -> Result<PathBuf, RpcError> {
    if path.exists() || std::fs::symlink_metadata(path).is_ok() {
        return std::fs::canonicalize(path)
            .map_err(|_| denied("target path cannot be resolved inside shared workspace"));
    }
    let mut existing = path.to_path_buf();
    let mut tail = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name().map(|n| n.to_os_string()) else {
            return Err(denied("target path has no existing ancestor"));
        };
        tail.push(name);
        if !existing.pop() {
            return Err(denied("target path has no existing ancestor"));
        }
        if std::fs::symlink_metadata(&existing)
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return Err(denied("symlink ancestor escapes shared workspace"));
        }
    }
    let mut resolved = std::fs::canonicalize(&existing)
        .map_err(|_| denied("target path ancestor cannot be canonicalized"))?;
    for name in tail.into_iter().rev() {
        resolved.push(name);
    }
    Ok(resolved)
}

fn ensure_no_symlink_components_inside(root: &Path, full_path: &Path) -> Result<(), RpcError> {
    let Ok(rel) = full_path.strip_prefix(root) else {
        return Err(denied("path escaped shared workspace"));
    };
    let mut cur = root.to_path_buf();
    for component in rel.components() {
        let Component::Normal(name) = component else {
            return Err(denied("invalid path component in shared workspace"));
        };
        cur.push(name);
        if let Ok(meta) = std::fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            let target = std::fs::canonicalize(&cur)
                .map_err(|_| denied("symlink path cannot be resolved in shared workspace"))?;
            if !target.starts_with(root) {
                return Err(denied("symlink target escapes shared workspace"));
            }
        }
    }
    Ok(())
}

pub(crate) fn ensure_path_within_root(
    checkout_root: &Path,
    raw: &str,
    allow_absolute: bool,
) -> Result<PathBuf, RpcError> {
    if raw.is_empty() || contains_git_or_parent(raw) {
        return Err(denied("invalid or restricted workspace path"));
    }
    let raw_path = Path::new(raw);
    let candidate = if raw_path.is_absolute() {
        if !allow_absolute {
            return Err(denied("absolute paths are not permitted for shared peers"));
        }
        canonical_with_existing_ancestor(raw_path)?
    } else {
        let joined = checkout_root.join(raw_path);
        ensure_no_symlink_components_inside(checkout_root, &joined)?;
        canonical_with_existing_ancestor(&joined)?
    };
    if !candidate.starts_with(checkout_root) {
        return Err(denied("path escapes shared workspace root"));
    }
    if contains_git_or_parent(
        candidate
            .strip_prefix(checkout_root)
            .unwrap_or(&candidate)
            .to_string_lossy()
            .as_ref(),
    ) {
        return Err(denied(".git metadata is restricted in shared sessions"));
    }
    Ok(candidate)
}

fn canonical_dir_within_root(checkout_root: &Path, raw_dir: &str) -> Result<PathBuf, RpcError> {
    if contains_git_or_parent(raw_dir) {
        return Err(denied("restricted git or parent path"));
    }
    let candidate = Path::new(raw_dir);
    let canonical = std::fs::canonicalize(candidate)
        .map_err(|_| denied("directory does not exist inside shared workspace"))?;
    if !canonical.starts_with(checkout_root) {
        return Err(denied("directory escapes shared workspace root"));
    }
    Ok(canonical)
}

fn unescape_xml_attribute(raw: &str) -> String {
    raw.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#13;", "\r")
        .replace("&#10;", "\n")
        .replace("&amp;", "&")
}

fn appshot_image_refs_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(tag_start) = rest.find("<appshot") {
        let after_tag = &rest[tag_start + "<appshot".len()..];
        let Some(tag_end) = after_tag.find('>') else {
            break;
        };
        let attrs = &after_tag[..tag_end];
        if let Some(attr_pos) = attrs.find("image=\"") {
            let value_start = attr_pos + "image=\"".len();
            if let Some(rel_end) = attrs[value_start..].find('"') {
                let raw = &attrs[value_start..value_start + rel_end];
                if !raw.is_empty() {
                    out.push(unescape_xml_attribute(raw));
                }
            }
        }
        rest = &after_tag[tag_end + 1..];
    }
    out
}

impl EngineRpc {
    fn upload_ref_matches(&self, raw_ref: &str, canon_target: &Path) -> bool {
        let trimmed = raw_ref.trim();
        if trimmed.is_empty() {
            return false;
        }
        let resolved = self
            .uploads
            .localize(trimmed)
            .unwrap_or_else(|| trimmed.to_string());
        std::fs::canonicalize(&resolved).is_ok_and(|p| p == canon_target)
    }

    fn text_references_upload(&self, text: &str, canon_target: &Path) -> bool {
        crate::uploads::attachment_lines_in(text)
            .into_iter()
            .chain(crate::uploads::pending_refs_in(text))
            .chain(appshot_image_refs_in(text))
            .any(|path| self.upload_ref_matches(&path, canon_target))
    }

    fn visual_references_upload(&self, visual_path: &str, canon_target: &Path) -> bool {
        if self.upload_ref_matches(visual_path, canon_target) {
            return true;
        }
        let trimmed = visual_path.trim();
        if trimmed.is_empty() {
            return false;
        }
        let resolved = self
            .uploads
            .localize(trimmed)
            .unwrap_or_else(|| trimmed.to_string());
        let Ok(canon_visual) = std::fs::canonicalize(&resolved) else {
            return false;
        };
        let Some(visual_str) = canon_visual.to_str() else {
            return false;
        };
        let Some(stem) = visual_str.strip_suffix("-visual.luau") else {
            return false;
        };
        let manifest_path = PathBuf::from(format!("{stem}-assets.json"));
        if std::fs::canonicalize(&manifest_path).is_ok_and(|p| p == canon_target) {
            return true;
        }
        let Ok(bytes) = std::fs::read(&manifest_path) else {
            return false;
        };
        let Ok(names) = serde_json::from_slice::<Vec<String>>(&bytes) else {
            return false;
        };
        names.into_iter().any(|name| {
            !name.is_empty()
                && !name.contains('/')
                && !name.contains('\\')
                && !name.contains("..")
                && std::fs::canonicalize(format!("{stem}-asset-{name}"))
                    .is_ok_and(|p| p == canon_target)
        })
    }

    fn doc_references_upload(&self, doc: &cielon_doc::SessionDoc, canon_target: &Path) -> bool {
        if let Ok(entries) = doc.read_entries() {
            for entry in &entries {
                for part in &entry.parts {
                    let matched = match part {
                        MessagePart::Image { path, .. } => {
                            self.upload_ref_matches(path, canon_target)
                        }
                        MessagePart::Visual { path, .. } => {
                            self.visual_references_upload(path, canon_target)
                        }
                        MessagePart::Text { text, .. } => {
                            self.text_references_upload(text, canon_target)
                        }
                        MessagePart::Tool { preview_paths, .. } => preview_paths
                            .iter()
                            .any(|path| self.upload_ref_matches(path, canon_target)),
                        _ => false,
                    };
                    if matched {
                        return true;
                    }
                }
            }
        }
        if let Ok(commands) = doc.read_commands() {
            for cmd in &commands {
                let matched = match &cmd.payload {
                    SessionCommandPayload::Run { request, .. } => {
                        request
                            .attachments
                            .iter()
                            .any(|path| self.upload_ref_matches(path, canon_target))
                            || self.text_references_upload(&request.prompt, canon_target)
                    }
                    SessionCommandPayload::Steer { prompt, .. } => {
                        self.text_references_upload(prompt, canon_target)
                    }
                    SessionCommandPayload::PostMessage { text, .. } => {
                        self.text_references_upload(text, canon_target)
                    }
                    SessionCommandPayload::Interrupt {}
                    | SessionCommandPayload::RespondInput { .. } => false,
                };
                if matched {
                    return true;
                }
            }
        }
        if let Ok(queue) = doc.read_queue() {
            for item in &queue {
                if item
                    .attachments
                    .iter()
                    .any(|path| self.upload_ref_matches(path, canon_target))
                    || self.text_references_upload(&item.text, canon_target)
                {
                    return true;
                }
            }
        }
        false
    }

    fn is_upload_referenced_by_chat(
        &self,
        chat_id: &str,
        canon_target: &Path,
    ) -> Result<bool, RpcError> {
        let requested = chat_id.trim();
        let base_requested = requested
            .split_once("--sub--")
            .map_or(requested, |(base, _)| base);

        let mut candidates = Vec::new();
        if requested != base_requested
            && self
                .doc_host
                .store()
                .has_snapshot(requested)
                .unwrap_or(false)
        {
            candidates.push(requested);
        }
        candidates.push(base_requested);

        for candidate in candidates {
            let handle = self
                .doc_host
                .open_local(candidate)
                .map_err(|e| RpcError::Failed(e.to_string()))?;
            if self.doc_references_upload(handle.doc(), canon_target) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn ensure_uploads_or_checkout_path(
        &self,
        chat_id: &str,
        raw_path: &str,
        grant: &SharedPeerGrant,
        kind: &str,
    ) -> Result<(), RpcError> {
        if raw_path.is_empty() {
            return Err(denied(format!("restricted {kind} path")));
        }
        let localized = self.uploads.localize(raw_path);
        let candidate = match localized.as_deref() {
            Some(local) => local,
            None => {
                if contains_git_or_parent(raw_path) {
                    return Err(denied(format!("restricted {kind} path")));
                }
                raw_path
            }
        };
        let canon_path = std::fs::canonicalize(candidate)
            .map_err(|_| denied(format!("{kind} path is outside shared scope")))?;
        let in_uploads = std::fs::canonicalize(self.uploads.dir())
            .is_ok_and(|u| canon_path.starts_with(&u) && canon_path != u);
        if in_uploads || localized.is_some() {
            if !self.is_upload_referenced_by_chat(chat_id, &canon_path)? {
                return Err(denied(format!(
                    "{kind} is not referenced by shared chat '{chat_id}'"
                )));
            }
            return Ok(());
        }
        let checkout_root = self.shared_checkout_root(grant)?;
        if !canon_path.starts_with(&checkout_root) {
            return Err(denied(format!("{kind} path escapes shared workspace")));
        }
        if contains_git_or_parent(
            canon_path
                .strip_prefix(&checkout_root)
                .unwrap_or(&canon_path)
                .to_string_lossy()
                .as_ref(),
        ) {
            return Err(denied(format!(".git {kind} path is restricted")));
        }
        Ok(())
    }

    pub(crate) fn ensure_shared_chat_scope(
        &self,
        requested_chat_id: &str,
        grant: &SharedPeerGrant,
    ) -> Result<(), RpcError> {
        let requested = requested_chat_id.trim();
        if requested.is_empty() {
            return Err(denied("chatId is required for shared peer requests"));
        }
        let base_requested = requested
            .split_once("--sub--")
            .map_or(requested, |(base, _)| base);

        let local_device = self.doc_host.device_id();
        let grant_chat = self
            .workspace
            .chat(&grant.chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| denied("shared host chat not found"))?;
        if grant_chat.device_id != local_device {
            return Err(denied("shared chat is not hosted by this device"));
        }
        if grant_chat.archived {
            return Err(denied("shared chat is archived"));
        }

        if base_requested == grant.chat_id {
            return Ok(());
        }

        let mut cur = base_requested.to_string();
        let mut seen = HashSet::new();
        for _ in 0..12 {
            if !seen.insert(cur.clone()) {
                return Err(denied("cyclic chat hierarchy"));
            }
            let chat = self
                .workspace
                .chat(&cur)
                .map_err(|e| RpcError::Failed(e.to_string()))?
                .ok_or_else(|| denied("requested chat is outside shared session scope"))?;
            if chat.device_id != local_device {
                return Err(denied("requested chat is not hosted by this device"));
            }
            if chat.archived {
                return Err(denied("shared chat is archived"));
            }
            if chat.id == grant.chat_id {
                return Ok(());
            }
            if grant.chat_id == grant.root_chat_id
                && self
                    .org_sync
                    .share_for(&chat.id)
                    .is_some_and(|s| s.root_chat_id == grant.root_chat_id)
            {
                return Ok(());
            }
            match chat.parent_chat_id {
                Some(parent) => cur = parent,
                None => break,
            }
        }
        Err(denied(format!(
            "chat '{requested_chat_id}' is outside shared session scope"
        )))
    }

    pub(crate) fn shared_checkout_root(&self, grant: &SharedPeerGrant) -> Result<PathBuf, RpcError> {
        let host_chat = self
            .workspace
            .chat(&grant.chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| denied("shared chat not found on host"))?;
        if host_chat.device_id != self.doc_host.device_id() {
            return Err(denied("shared chat is not hosted by this device"));
        }
        if host_chat.archived {
            return Err(denied("shared chat is archived"));
        }
        let raw_cwd = host_chat
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty() && *c != "~")
            .ok_or_else(|| denied("shared chat has no checkout folder"))?;
        let canonical = std::fs::canonicalize(raw_cwd)
            .map_err(|_| denied("shared checkout folder is unavailable"))?;
        if !canonical.is_dir() || canonical == Path::new("/") {
            return Err(denied("invalid shared checkout root"));
        }
        if let Ok(home) = super::session_home_dir()
            && let Ok(canon_home) = std::fs::canonicalize(home)
            && canonical == canon_home
        {
            return Err(denied("home folder cannot be exposed as a shared checkout root"));
        }
        Ok(canonical)
    }

    async fn validate_shared_workspace_target(
        &self,
        params: &Value,
        grant: &SharedPeerGrant,
        checkout_root: &Path,
    ) -> Result<(), RpcError> {
        let target: WorkspaceTarget = serde_json::from_value(params.clone())
            .map_err(|_| RpcError::BadParams("invalid workspace target".into()))?;
        if let Some(chat_id) = target.chat_id.as_deref() {
            self.ensure_shared_chat_scope(chat_id, grant)?;
        }
        if let Some(space_id) = target.space_id.as_deref() {
            if grant.space_id.as_deref() != Some(space_id) {
                return Err(denied("spaceId is outside shared session scope"));
            }
        }
        if let Some(checkout_path) = target.checkout_path.as_deref() {
            canonical_dir_within_root(checkout_root, checkout_path)?;
        }
        let resolved = self
            .workspace_files
            .resolve_target(&target)
            .await
            .map_err(RpcError::from)?;
        let resolved_canon = std::fs::canonicalize(&resolved.root).unwrap_or(resolved.root);
        if !resolved_canon.starts_with(checkout_root) {
            return Err(denied("workspace target resolved outside shared checkout root"));
        }
        Ok(())
    }

    pub(crate) async fn shared_peer_gate(
        &self,
        method: &str,
        mut params: Value,
        grant: &SharedPeerGrant,
    ) -> Result<Value, RpcError> {
        if let Some(target_device) = params.get("targetDeviceId") {
            match target_device {
                Value::Null => {}
                Value::String(t) if t.is_empty() || t == self.doc_host.device_id() => {}
                _ => {
                    return Err(denied(
                        "shared peers cannot forward RPCs to other devices",
                    ));
                }
            }
        }

        if method == methods::ENGINE_READY
            || (method == methods::LIST_HARNESSES && is_liveness_probe(method, &params))
        {
            return Ok(params);
        }

        if !grant.role.can_drive() {
            return Err(denied("read-only shared viewer cannot call host RPCs"));
        }

        // Local Drivers submit messages through ChatRoom, never the device RPC channel.
        // Check the actual host as well as the grant, including on resumed connections.
        if !cielon_proto::is_cloud_device(self.doc_host.device_id(), "")
            || !matches!(
                grant.host_kind,
                SessionHostKind::PersonalCloud | SessionHostKind::OrgCloud
            )
        {
            return Err(denied("local sharing does not grant device access"));
        }

        if self.workspace.chat_deleted(&grant.chat_id) {
            return Err(denied("shared chat was deleted"));
        }
        let grant_chat = self
            .workspace
            .chat(&grant.chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| denied("shared host chat not found"))?;
        if grant_chat.archived {
            return Err(denied("shared chat is archived"));
        }

        match method {
            methods::WATCH_DOC_MESSAGES
            | methods::WATCH_QUEUE
            | methods::WATCH_WAITING_MESSAGES
            | methods::READ_TOOL_OUTPUT
            | methods::TAKE_PROJECT_ACTION_SETUP
            | methods::WATCH_PREVIEWS => {
                let chat_id = params
                    .get("chatId")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied(format!("{method} requires chatId in shared session")))?;
                self.ensure_shared_chat_scope(chat_id, grant)?;
                Ok(params)
            }

            // Retrying arbitrary attempts could reissue another participant's
            // work under the host device. Only the submitting device retries.
            methods::RETRY_DELIVERY => Err(denied("Only the submitting device can retry delivery")),
            methods::QUEUE_COMMAND
            | methods::QUEUE_MESSAGE
            | methods::RELAY_COMMAND
            | methods::UPDATE_QUEUED_MESSAGE
            | methods::BEGIN_QUEUED_MESSAGE_EDIT
            | methods::RENEW_QUEUED_MESSAGE_EDIT
            | methods::FINISH_QUEUED_MESSAGE_EDIT
            | methods::MOVE_QUEUED_MESSAGE
            | methods::REMOVE_QUEUED_MESSAGE
            | methods::SEND_QUEUED_MESSAGE_NOW
            | methods::STEER_QUEUED_MESSAGE_NOW => {
                let chat_id = params["chatId"]
                    .as_str()
                    .ok_or_else(|| denied("A shared command requires a chatId"))?;
                self.ensure_shared_chat_scope(chat_id, grant)?;
                let share = self
                    .org_sync
                    .share_for(chat_id)
                    .ok_or_else(|| denied("Shared access has ended"))?;
                if share.org_id != grant.org_id
                    || share.root_chat_id != grant.root_chat_id
                    || share.host_device_id != self.doc_host.device_id()
                    || share.host_kind != grant.host_kind
                    || grant.user_id.trim().is_empty()
                    || share.frozen
                    || share.archived
                {
                    return Err(denied("The shared command grant is no longer valid"));
                }
                let owner = grant.user_id == share.owner_user_id;
                let kind = match method {
                    methods::QUEUE_COMMAND => params["command"]["kind"].as_str(),
                    methods::RELAY_COMMAND => params["entry"]["payload"]["kind"].as_str(),
                    methods::QUEUE_MESSAGE | methods::SEND_QUEUED_MESSAGE_NOW => Some("run"),
                    methods::STEER_QUEUED_MESSAGE_NOW => Some("steer"),
                    _ => None,
                };
                if !owner
                    && kind == Some("respondInput")
                    && (grant.owner_only_approvals || share.owner_only_approvals)
                {
                    return Err(denied("Only the session owner can answer approval prompts"));
                }
                if !owner && matches!(kind, Some("run" | "steer")) {
                    let harness = (kind == Some("steer"))
                        .then(|| self.sessions.live_harness(chat_id))
                        .flatten()
                        .unwrap_or_else(|| self.doc_host.harness_for(chat_id));
                    if self
                        .doc_host
                        .owner_driven_reason_for_chat(chat_id, share.host_kind, harness)
                        .await
                        .is_some()
                    {
                        return Err(denied(
                            crate::doc_host::provider_shared_driver_tos_rejection(harness),
                        ));
                    }
                }
                if !matches!(
                    method,
                    methods::QUEUE_COMMAND | methods::QUEUE_MESSAGE | methods::RELAY_COMMAND
                ) {
                    let id = params["id"]
                        .as_str()
                        .ok_or_else(|| denied("Missing queue row id"))?;
                    let handle = self
                        .doc_host
                        .open(chat_id)
                        .map_err(super::engine_rpc_error)?;
                    let author = handle.doc().queued_meta(id).and_then(|(uid, _)| uid);
                    if !owner && author.as_deref() != Some(&grant.user_id) {
                        return Err(denied(
                            "Drivers can only change or send their own queued messages",
                        ));
                    }
                }
                if params["transfers"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
                {
                    return Err(denied(
                        "Shared peers must upload attachments before queueing",
                    ));
                }
                if method == methods::QUEUE_MESSAGE {
                    params["config"] = Value::Null;
                    params["proposalApply"] = Value::Null;
                    params["messageId"] = Value::Null;
                }
                Ok(params)
            }

            methods::UPLOAD_CHUNK | methods::UPLOAD_COMMIT => {
                let target_chat = match params.get("chatId") {
                    None | Some(Value::Null) => grant.chat_id.as_str(),
                    Some(Value::String(chat_id)) => {
                        self.ensure_shared_chat_scope(chat_id, grant)?;
                        chat_id.as_str()
                    }
                    Some(_) => return Err(denied("chatId must be a string")),
                };
                let share = self
                    .org_sync
                    .share_for(target_chat)
                    .or_else(|| self.org_sync.share_for(&grant.root_chat_id))
                    .ok_or_else(|| denied("Shared access has ended"))?;
                if share.org_id != grant.org_id
                    || share.root_chat_id != grant.root_chat_id
                    || share.host_device_id != self.doc_host.device_id()
                    || share.host_kind != grant.host_kind
                    || grant.user_id.trim().is_empty()
                    || share.frozen
                    || share.archived
                {
                    return Err(denied("The shared upload grant is no longer valid"));
                }
                let upload_id = params
                    .get("uploadId")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| denied(format!("{method} requires uploadId")))?;
                let owner = crate::uploads::PeerUploadOwner {
                    org_id: grant.org_id.clone(),
                    chat_id: grant.root_chat_id.clone(),
                    user_id: grant.user_id.clone(),
                };
                if method == methods::UPLOAD_CHUNK {
                    let data = params
                        .get("data")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| denied("UploadChunk requires data"))?;
                    let seq = params.get("seq").and_then(|v| v.as_u64());
                    self.uploads
                        .validate_peer_chunk(&owner, upload_id, data.len(), seq)
                        .map_err(super::engine_rpc_error)?;
                } else {
                    let file_name = params
                        .get("fileName")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| denied("UploadCommit requires fileName"))?;
                    self.uploads
                        .validate_peer_commit(&owner, upload_id, file_name)
                        .map_err(super::engine_rpc_error)?;
                }
                Ok(params)
            }

            methods::FETCH_TOOL_BLOB => {
                let blob_ref = params
                    .get("blobRef")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied("FetchToolBlob requires blobRef"))?;
                let (chat_id, _) = blob_ref
                    .split_once('/')
                    .ok_or_else(|| denied("invalid tool blob ref"))?;
                self.ensure_shared_chat_scope(chat_id, grant)?;
                Ok(params)
            }

            methods::READ_CHAT_IMAGE_CHUNK => {
                let chat_id = params
                    .get("chatId")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied("ReadChatImageChunk requires chatId"))?;
                self.ensure_shared_chat_scope(chat_id, grant)?;
                if let Some(raw_path) = params.get("path").and_then(|v| v.as_str()) {
                    self.ensure_uploads_or_checkout_path(chat_id, raw_path, grant, "image")?;
                }
                Ok(params)
            }

            methods::READ_ATTACHMENT_CHUNK => {
                let chat_id = params
                    .get("chatId")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied("ReadAttachmentChunk requires chatId in shared session"))?;
                self.ensure_shared_chat_scope(chat_id, grant)?;
                let raw_path = params
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied("ReadAttachmentChunk requires path"))?;
                self.ensure_uploads_or_checkout_path(chat_id, raw_path, grant, "attachment")?;
                Ok(params)
            }

            methods::LIST_SKILLS | methods::LIST_COMMANDS => {
                let chat_id = params
                    .get("chatId")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied(format!("{method} requires chatId in shared session")))?;
                self.ensure_shared_chat_scope(chat_id, grant)?;
                if let Some(space_id) = params.get("spaceId").and_then(|v| v.as_str())
                    && grant.space_id.as_deref() != Some(space_id)
                {
                    return Err(denied("spaceId outside shared session"));
                }
                if let Some(path) = params.get("path").and_then(|v| v.as_str()) {
                    let checkout_root = self.shared_checkout_root(grant)?;
                    canonical_dir_within_root(&checkout_root, path)?;
                }
                if let Some(obj) = params.as_object_mut() {
                    obj.remove("spaceId");
                    obj.remove("path");
                }
                Ok(params)
            }

            methods::LIST_WORKSPACE_DIRECTORY => {
                let checkout_root = self.shared_checkout_root(grant)?;
                self.validate_shared_workspace_target(&params, grant, &checkout_root)
                    .await?;
                let dir = params
                    .get("directory")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !dir.is_empty() {
                    ensure_path_within_root(&checkout_root, dir, false)?;
                }
                Ok(params)
            }

            methods::SEARCH_WORKSPACE_FILES
            | methods::SEARCH_WORKSPACE_CONTENT
            | methods::WARM_WORKSPACE_SEARCH
            | methods::WATCH_WORKSPACE_FILES => {
                let checkout_root = self.shared_checkout_root(grant)?;
                self.validate_shared_workspace_target(&params, grant, &checkout_root)
                    .await?;
                Ok(params)
            }

            methods::READ_WORKSPACE_FILE | methods::READ_WORKSPACE_IMAGE => {
                let checkout_root = self.shared_checkout_root(grant)?;
                self.validate_shared_workspace_target(&params, grant, &checkout_root)
                    .await?;
                let raw_path = params
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied(format!("{method} requires path")))?;
                ensure_path_within_root(&checkout_root, raw_path, true)?;
                Ok(params)
            }

            methods::SEARCH_FILES => {
                let checkout_root = self.shared_checkout_root(grant)?;
                if let Some(chat_id) = params.get("chatId").and_then(|v| v.as_str()) {
                    self.ensure_shared_chat_scope(chat_id, grant)?;
                }
                if let Some(space_id) = params.get("spaceId").and_then(|v| v.as_str())
                    && grant.space_id.as_deref() != Some(space_id)
                {
                    return Err(denied("spaceId is outside shared session scope"));
                }
                if let Some(path) = params.get("path").and_then(|v| v.as_str()) {
                    canonical_dir_within_root(&checkout_root, path)?;
                }
                if let Some(obj) = params.as_object_mut() {
                    if !obj.get("chatId").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty())
                        && !obj.get("spaceId").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty())
                    {
                        obj.insert("chatId".into(), json!(grant.chat_id));
                    }
                    if obj.get("path").is_none() && obj.get("spaceId").is_some() {
                        obj.insert("path".into(), json!(checkout_root.to_string_lossy()));
                    }
                }
                Ok(params)
            }

            methods::WATCH_CHECKOUT_DIFFS => {
                let _checkout_root = self.shared_checkout_root(grant)?;
                let chat_id = params
                    .get("chatId")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied("WatchCheckoutDiffs requires chatId in shared session"))?;
                self.ensure_shared_chat_scope(chat_id, grant)?;
                Ok(params)
            }

            methods::WATCH_WORKSPACE_GIT_STATUS => {
                let checkout_root = self.shared_checkout_root(grant)?;
                self.validate_shared_workspace_target(&params, grant, &checkout_root)
                    .await?;
                Ok(params)
            }

            methods::GET_CHECKOUT_DIFF
            | methods::LIST_GIT_HISTORY
            | methods::SEARCH_GIT_HISTORY
            | methods::RESOLVE_GIT_AVATARS => {
                let checkout_root = self.shared_checkout_root(grant)?;
                if let Some(chat_id) = params.get("chatId").and_then(|v| v.as_str()) {
                    self.ensure_shared_chat_scope(chat_id, grant)?;
                }
                let cwd = params
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied(format!("{method} requires cwd")))?;
                canonical_dir_within_root(&checkout_root, cwd)?;
                ensure_safe_git_ref_param(&params, "commitSha")?;
                ensure_safe_git_ref_param(&params, "baseRef")?;
                Ok(params)
            }

            methods::GET_CHECKOUT_FILE_DIFF_TEXT => {
                let checkout_root = self.shared_checkout_root(grant)?;
                if let Some(chat_id) = params.get("chatId").and_then(|v| v.as_str()) {
                    self.ensure_shared_chat_scope(chat_id, grant)?;
                }
                let cwd = params
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied("GetCheckoutFileDiffText requires cwd"))?;
                canonical_dir_within_root(&checkout_root, cwd)?;
                ensure_safe_git_ref_param(&params, "commitSha")?;
                ensure_safe_git_ref_param(&params, "baseRef")?;
                if let Some(path) = params.get("path").and_then(|v| v.as_str()) {
                    if contains_git_or_parent(path) {
                        return Err(denied(".git path is restricted"));
                    }
                    ensure_path_within_root(&checkout_root, path, false)?;
                }
                Ok(params)
            }

            methods::LIST_BRANCHES | methods::LIST_REFS => {
                let checkout_root = self.shared_checkout_root(grant)?;
                let repo_path = params
                    .get("repoPath")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied(format!("{method} requires repoPath")))?;
                canonical_dir_within_root(&checkout_root, repo_path)?;
                Ok(params)
            }

            methods::WRITE_WORKSPACE_FILE
            | methods::CREATE_WORKSPACE_ENTRY
            | methods::DELETE_WORKSPACE_ENTRY => {
                if !grant.allow_file_write {
                    return Err(denied("file writes are disabled for this shared session"));
                }
                let checkout_root = self.shared_checkout_root(grant)?;
                self.validate_shared_workspace_target(&params, grant, &checkout_root)
                    .await?;
                let raw_path = params
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied(format!("{method} requires path")))?;
                ensure_path_within_root(&checkout_root, raw_path, false)?;
                Ok(params)
            }

            methods::MOVE_WORKSPACE_ENTRY => {
                if !grant.allow_file_write {
                    return Err(denied("file writes are disabled for this shared session"));
                }
                let checkout_root = self.shared_checkout_root(grant)?;
                self.validate_shared_workspace_target(&params, grant, &checkout_root)
                    .await?;
                let src = params
                    .get("sourcePath")
                    .or_else(|| params.get("from"))
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied("MoveWorkspaceEntry requires sourcePath"))?;
                let dst = params
                    .get("destinationPath")
                    .or_else(|| params.get("to"))
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied("MoveWorkspaceEntry requires destinationPath"))?;
                ensure_path_within_root(&checkout_root, src, false)?;
                ensure_path_within_root(&checkout_root, dst, false)?;
                Ok(params)
            }

            methods::DISCARD_WORKING_TREE => {
                if !grant.allow_file_write {
                    return Err(denied("file writes are disabled for this shared session"));
                }
                let _checkout_root = self.shared_checkout_root(grant)?;
                let chat_id = params
                    .get("chatId")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied("DiscardWorkingTree requires chatId"))?;
                self.ensure_shared_chat_scope(chat_id, grant)?;
                Ok(params)
            }

            methods::OPEN_TERMINAL => {
                if !grant.allow_terminal {
                    return Err(denied("terminal access is disabled for this shared session"));
                }
                let checkout_root = self.shared_checkout_root(grant)?;
                let chat_id = params
                    .get("chatId")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied("OpenTerminal requires chatId"))?;
                self.ensure_shared_chat_scope(chat_id, grant)?;
                match params.get("cwd").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    Some(cwd) => {
                        canonical_dir_within_root(&checkout_root, cwd)?;
                    }
                    None => {
                        if let Some(obj) = params.as_object_mut() {
                            obj.insert("cwd".into(), json!(checkout_root.to_string_lossy()));
                        }
                    }
                }
                Ok(params)
            }

            methods::SUBSCRIBE_TERMINAL
            | methods::WRITE_TERMINAL
            | methods::RESIZE_TERMINAL
            | methods::CLOSE_TERMINAL
            | methods::TERMINAL_STATUS => {
                if !grant.allow_terminal {
                    return Err(denied("terminal access is disabled for this shared session"));
                }
                let terminal_id = params
                    .get("terminalId")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied(format!("{method} requires terminalId")))?;
                let term_chat = self
                    .terminals
                    .chats()
                    .get(terminal_id)
                    .cloned()
                    .ok_or_else(|| denied("terminal does not belong to shared session"))?;
                self.ensure_shared_chat_scope(&term_chat, grant)?;
                Ok(params)
            }

            methods::RUN_COMMAND => {
                if !grant.allow_terminal {
                    return Err(denied("terminal access is disabled for this shared session"));
                }
                let checkout_root = self.shared_checkout_root(grant)?;
                match params.get("chatId").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    Some(chat_id) => self.ensure_shared_chat_scope(chat_id, grant)?,
                    None => {
                        if let Some(obj) = params.as_object_mut() {
                            obj.insert("chatId".into(), json!(grant.chat_id));
                        }
                    }
                }
                match params.get("cwd").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    Some(cwd) => {
                        canonical_dir_within_root(&checkout_root, cwd)?;
                    }
                    None => {
                        if let Some(obj) = params.as_object_mut() {
                            obj.insert("cwd".into(), json!(checkout_root.to_string_lossy()));
                        }
                    }
                }
                Ok(params)
            }

            methods::READ_COMMAND_OUTPUT | methods::STOP_COMMAND => {
                if !grant.allow_terminal {
                    return Err(denied("terminal access is disabled for this shared session"));
                }
                let id = params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied(format!("{method} requires id")))?;
                let cmd_chat = self
                    .commands
                    .chat_of(id)
                    .ok_or_else(|| denied("command does not belong to shared session"))?;
                self.ensure_shared_chat_scope(&cmd_chat, grant)?;
                Ok(params)
            }

            methods::LIST_BACKGROUND_COMMANDS | methods::WATCH_BACKGROUND_COMMANDS => {
                if !grant.allow_terminal {
                    return Err(denied("terminal access is disabled for this shared session"));
                }
                let chat_id = params
                    .get("chatId")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied(format!("{method} requires chatId")))?;
                self.ensure_shared_chat_scope(chat_id, grant)?;
                Ok(params)
            }

            _ => Err(denied(format!(
                "{method} is not permitted for shared session peers"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use cielon_proto::{ShareRole, SharedPeerGrant};

    #[tokio::test]
    async fn shared_peer_gate_denies_org_cloud_vault_billing_and_local_file_access() {
        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("repo");
        std::fs::create_dir_all(checkout.join(".git")).unwrap();
        std::fs::write(checkout.join(".git/config"), "[core]\n").unwrap();
        std::fs::write(checkout.join(".gitignore"), ".env\n").unwrap();
        std::fs::write(checkout.join(".env"), "SECRET=1\n").unwrap();
        std::fs::write(checkout.join("main.rs"), "fn main() {}\n").unwrap();

        std::fs::create_dir_all(dir.path().join("engine")).unwrap();
        std::fs::write(dir.path().join("engine/device-id"), "org-cloud-test").unwrap();
        let registry = Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble(
            &dir.path().join("engine"),
            registry,
            cielon_proto::HarnessId::Mock,
            None,
        )
        .unwrap();
        let dev_id = core.device_id.clone();
        core.workspace
            .create_space(
                "sp-1",
                &dev_id,
                checkout.to_str().unwrap(),
                Some("Repo".into()),
                true,
            )
            .unwrap();
        core.workspace
            .create_chat(
                "chat-shared",
                Some("sp-1"),
                Some(&dev_id),
                None,
                Some(checkout.to_string_lossy().into_owned()),
            )
            .unwrap();
        let rpc = core.rpc_service();

        let grant_for = |role: ShareRole, host_kind: SessionHostKind| SharedPeerGrant {
            user_id: "u-peer".into(),
            org_id: "org-1".into(),
            chat_id: "chat-shared".into(),
            root_chat_id: "chat-shared".into(),
            space_id: Some("sp-1".into()),
            role,
            host_kind,
            allow_file_write: false,
            allow_terminal: false,
            owner_only_approvals: true,
            control_grant_id: None,
            expires_at: None,
            host_device_id: None,
        };

        let local_driver = grant_for(ShareRole::Driver, SessionHostKind::Local);
        for (method, params) in [
            (methods::ORG_CLOUD_MEMBER_USAGE, json!({})),
            (
                methods::ORG_CLOUD_SET_MEMBER_CAP,
                json!({ "userId": "u-1", "monthlyCreditCap": 1000 }),
            ),
            (methods::ORG_VAULT_ENROLL_DEVICE, json!({})),
            (methods::CLOUD_STATUS, json!({ "scope": "org" })),
            (methods::CLOUD_ENABLE, json!({ "scope": "org" })),
            (methods::CLOUD_DELETE, json!({ "scope": "org" })),
            (methods::BILLING_STATUS, json!({ "scope": "org" })),
            (
                methods::BILLING_CHECKOUT,
                json!({ "scope": "org", "kind": "credits", "packs": 1 }),
            ),
            (methods::BILLING_PORTAL, json!({ "scope": "org" })),
            (methods::VAULT_STATUS, json!({ "scope": "org" })),
            (
                methods::VAULT_PUT_API_KEY,
                json!({ "scope": "org", "provider": "anthropic-key", "key": "sk-1" }),
            ),
            (methods::LIST_GITHUB_REPOS, json!({ "scope": "org" })),
            (
                methods::LIST_CLOUD_BRANCHES,
                json!({ "scope": "org", "repo": "acme/app" }),
            ),
            (methods::ORG_SIGNING_KEYS_LIST, json!({})),
            (methods::ORG_SIGNING_KEY_ADD, json!({ "label": "k" })),
            (methods::ORG_SIGNING_KEY_REVOKE, json!({ "key": "k" })),
            (methods::ORG_CATALOG_LIST, json!({})),
            (
                methods::ORG_CATALOG_PUBLISH,
                json!({ "kind": "plugin", "id": "p" }),
            ),
            (
                methods::ORG_CATALOG_UPDATE,
                json!({ "kind": "plugin", "id": "p", "version": "1.0.0" }),
            ),
            (
                methods::ORG_CATALOG_DELETE,
                json!({ "kind": "plugin", "id": "p", "version": "1.0.0" }),
            ),
            (
                methods::ORG_CATALOG_INSTALL,
                json!({ "kind": "plugin", "id": "p", "version": "1.0.0" }),
            ),
            (methods::GET_ORG_POLICIES, json!({})),
        ] {
            let err = rpc
                .shared_peer_gate(method, params, &local_driver)
                .await
                .unwrap_err();
            assert!(
                matches!(err, RpcError::PermissionDenied(_)),
                "{method} must be PermissionDenied for shared peer driver"
            );
        }

        // Even stale local grants cannot list files or read them.
        assert!(matches!(
            rpc.shared_peer_gate(
                methods::READ_WORKSPACE_FILE,
                json!({ "chatId": "chat-shared", "path": ".env" }),
                &local_driver,
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        let listed = rpc
            .shared_peer_gate(
                methods::LIST_WORKSPACE_DIRECTORY,
                json!({ "chatId": "chat-shared", "includeIgnored": true }),
                &local_driver,
            )
            .await
            .unwrap_err();
        assert!(matches!(listed, RpcError::PermissionDenied(_)));

        let org_cloud_driver = grant_for(ShareRole::Driver, SessionHostKind::OrgCloud);
        assert!(
            rpc.shared_peer_gate(
                methods::READ_WORKSPACE_FILE,
                json!({ "chatId": "chat-shared", "path": ".env" }),
                &org_cloud_driver,
            )
            .await
            .is_ok()
        );
        assert!(matches!(
            rpc.shared_peer_gate(
                methods::READ_WORKSPACE_FILE,
                json!({ "chatId": "chat-shared", "path": ".git/config" }),
                &org_cloud_driver,
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));

        let org_viewer = grant_for(ShareRole::Viewer, SessionHostKind::OrgCloud);
        assert!(matches!(
            rpc.shared_peer_gate(
                methods::READ_WORKSPACE_FILE,
                json!({ "chatId": "chat-shared", "path": "main.rs" }),
                &org_viewer,
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));

        core.shutdown().await;
    }

    #[tokio::test]
    async fn shared_peer_read_attachment_chunk_blocks_unshared_chat_uploads() {
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD as BASE64;
        use cielon_rpc::{Caller, RpcReply, RpcService as _, with_caller};

        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("repo");
        let private_dir = dir.path().join("private");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::create_dir_all(&private_dir).unwrap();

        let png = BASE64
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")
            .unwrap();
        let checkout_img = checkout.join("pic.png");
        std::fs::write(&checkout_img, &png).unwrap();
        let outside_img = private_dir.join("outside.png");
        std::fs::write(&outside_img, &png).unwrap();

        std::fs::create_dir_all(dir.path().join("engine")).unwrap();
        std::fs::write(dir.path().join("engine/device-id"), "org-cloud-test").unwrap();
        let registry = Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble(
            &dir.path().join("engine"),
            registry,
            cielon_proto::HarnessId::Mock,
            None,
        )
        .unwrap();
        let dev_id = core.device_id.clone();

        core.workspace
            .create_space(
                "sp-1",
                &dev_id,
                checkout.to_str().unwrap(),
                Some("Repo".into()),
                true,
            )
            .unwrap();
        core.workspace
            .create_chat(
                "chat-shared",
                Some("sp-1"),
                Some(&dev_id),
                None,
                Some(checkout.to_string_lossy().into_owned()),
            )
            .unwrap();
        core.workspace
            .create_chat(
                "chat-private",
                None,
                Some(&dev_id),
                None,
                Some(private_dir.to_string_lossy().into_owned()),
            )
            .unwrap();

        // Commit an upload referenced by chat-private and one referenced by chat-shared.
        core.uploads
            .append("priv0001", &BASE64.encode(b"private-secret"), Some(0))
            .unwrap();
        let private_upload = core.uploads.commit("priv0001", "secret.txt").unwrap();

        core.uploads
            .append("shar0001", &BASE64.encode(&png), Some(0))
            .unwrap();
        let shared_upload = core.uploads.commit("shar0001", "shared.png").unwrap();

        core.uploads
            .store_visual_assets("v:shared", &[("tex.png".into(), png.clone())])
            .unwrap();
        let visual_script = core
            .uploads
            .store_visual("v:shared", "return ui.text 'ok'")
            .unwrap();
        let visual_stem = visual_script.strip_suffix("-visual.luau").unwrap();
        let visual_asset = format!("{visual_stem}-asset-tex.png");

        let private_doc = core.doc_host.open_local("chat-private").unwrap();
        private_doc
            .write_user_message(
                "m-priv",
                &format!(
                    "secret\n\nAttached images (local files — open them to view):\n- {private_upload}"
                ),
                1,
            )
            .unwrap();

        let shared_doc = core.doc_host.open_local("chat-shared").unwrap();
        shared_doc
            .write_user_message(
                "m-shared",
                &format!(
                    "look\n\nAttached images (local files — open them to view):\n- {shared_upload}"
                ),
                1,
            )
            .unwrap();
        shared_doc
            .doc()
            .push_message(&cielon_doc::SessionMessageEntry {
                id: "m-visual".into(),
                role: cielon_doc::MessageRole::Assistant,
                parts: vec![MessagePart::Visual {
                    id: "v:shared".into(),
                    path: visual_script.clone(),
                    title: "Chart".into(),
                }],
                created_at: 2,
                device_id: dev_id.clone(),
                status: Some(cielon_doc::MessageStatus::Complete),
                continuation_of: None,
                duration_ms: None,
                author_user_id: None,
                author_name: None,
                human_only: false,
            })
            .unwrap();

        let rpc = core.rpc_service();
        let grant = SharedPeerGrant {
            user_id: "u-peer".into(),
            org_id: "org-1".into(),
            chat_id: "chat-shared".into(),
            root_chat_id: "chat-shared".into(),
            space_id: Some("sp-1".into()),
            role: ShareRole::Driver,
            host_kind: SessionHostKind::OrgCloud,
            allow_file_write: false,
            allow_terminal: false,
            owner_only_approvals: true,
            control_grant_id: None,
            expires_at: None,
            host_device_id: None,
        };
        let call = |params: Value| {
            let rpc = rpc.clone();
            let caller = Caller::Peer {
                device: Some("dev-peer".into()),
                grant: Some(grant.clone()),
            };
            with_caller(caller, async move {
                rpc.handle(methods::READ_ATTACHMENT_CHUNK, params).await
            })
        };

        // Missing chatId -> denied.
        assert!(matches!(
            call(json!({ "path": shared_upload, "offset": 0 })).await,
            Err(RpcError::PermissionDenied(_))
        ));

        // Private chatId -> denied.
        assert!(matches!(
            call(json!({ "chatId": "chat-private", "path": private_upload, "offset": 0 })).await,
            Err(RpcError::PermissionDenied(_))
        ));

        // Shared chatId requesting an upload belonging to an unshared private chat -> denied!
        assert!(matches!(
            call(json!({ "chatId": "chat-shared", "path": private_upload, "offset": 0 })).await,
            Err(RpcError::PermissionDenied(_))
        ));
        assert!(matches!(
            call(json!({
                "chatId": "chat-shared",
                "path": crate::uploads::pending_ref("priv0001", "secret.txt"),
                "offset": 0
            }))
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        assert!(matches!(
            call(json!({ "chatId": "chat-shared", "path": outside_img, "offset": 0 })).await,
            Err(RpcError::PermissionDenied(_))
        ));

        // Shared chatId requesting its own referenced upload, visual + sidecar asset, or checkout image -> allowed!
        let RpcReply::Value(shared_chunk) = call(json!({
            "chatId": "chat-shared",
            "path": shared_upload,
            "offset": 0
        }))
        .await
        .expect("shared chat's own upload must be readable") else {
            panic!("expected Value reply");
        };
        assert_eq!(
            BASE64.decode(shared_chunk["data"].as_str().unwrap()).unwrap(),
            png
        );

        assert!(
            call(json!({
                "chatId": "chat-shared",
                "path": visual_script,
                "offset": 0
            }))
            .await
            .is_ok()
        );
        assert!(
            call(json!({
                "chatId": "chat-shared",
                "path": visual_asset,
                "offset": 0
            }))
            .await
            .is_ok()
        );
        assert!(
            call(json!({
                "chatId": "chat-shared",
                "path": checkout_img,
                "offset": 0
            }))
            .await
            .is_ok()
        );

        core.shutdown().await;
    }

    #[tokio::test]
    async fn shared_peer_gate_rejects_requests_when_shared_chat_is_archived() {
        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("repo");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::write(checkout.join("main.rs"), "fn main() {}\n").unwrap();

        std::fs::create_dir_all(dir.path().join("engine")).unwrap();
        std::fs::write(dir.path().join("engine/device-id"), "org-cloud-archived-test").unwrap();
        let registry = Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble(
            &dir.path().join("engine"),
            registry,
            cielon_proto::HarnessId::Mock,
            None,
        )
        .unwrap();
        let dev_id = core.device_id.clone();
        core.workspace
            .create_space(
                "sp-1",
                &dev_id,
                checkout.to_str().unwrap(),
                Some("Repo".into()),
                true,
            )
            .unwrap();
        core.workspace
            .create_chat(
                "chat-shared",
                Some("sp-1"),
                Some(&dev_id),
                None,
                Some(checkout.to_string_lossy().into_owned()),
            )
            .unwrap();
        let rpc = core.rpc_service();
        let grant = SharedPeerGrant {
            user_id: "u-peer".into(),
            org_id: "org-1".into(),
            chat_id: "chat-shared".into(),
            root_chat_id: "chat-shared".into(),
            space_id: Some("sp-1".into()),
            role: ShareRole::Driver,
            host_kind: SessionHostKind::OrgCloud,
            allow_file_write: true,
            allow_terminal: true,
            owner_only_approvals: false,
            control_grant_id: None,
            expires_at: None,
            host_device_id: None,
        };

        // Sanity check: allowed before archiving.
        assert!(
            rpc.shared_peer_gate(
                methods::READ_WORKSPACE_FILE,
                json!({ "chatId": "chat-shared", "path": "main.rs" }),
                &grant,
            )
            .await
            .is_ok()
        );

        // Fleet mention / specialist dispatch RPCs are owner-only and denied to shared peers.
        for (method, params) in [
            (
                methods::ROUTE_TO_NAVIGATOR,
                json!({ "fromChatId": "chat-shared", "text": "ping" }),
            ),
            (
                methods::DISPATCH_FLEET_ROLE,
                json!({ "parentChatId": "chat-shared", "role": "reviewer", "prompt": "audit" }),
            ),
        ] {
            let err = rpc
                .shared_peer_gate(method, params, &grant)
                .await
                .unwrap_err();
            assert!(
                matches!(err, RpcError::PermissionDenied(_)),
                "{method} must be PermissionDenied for shared peer, got {err:?}"
            );
        }

        // Archive the host chat: driver, terminal, write, and preview requests must be denied.
        core.workspace.set_chat_archived("chat-shared", true).unwrap();
        for (method, params) in [
            (
                methods::QUEUE_COMMAND,
                json!({ "chatId": "chat-shared", "command": { "kind": "interrupt" } }),
            ),
            (
                methods::OPEN_TERMINAL,
                json!({ "chatId": "chat-shared" }),
            ),
            (
                methods::WRITE_WORKSPACE_FILE,
                json!({ "chatId": "chat-shared", "path": "main.rs", "content": "x" }),
            ),
            (
                methods::WATCH_PREVIEWS,
                json!({ "chatId": "chat-shared" }),
            ),
            (
                methods::READ_WORKSPACE_FILE,
                json!({ "chatId": "chat-shared", "path": "main.rs" }),
            ),
        ] {
            let err = rpc
                .shared_peer_gate(method, params, &grant)
                .await
                .unwrap_err();
            assert!(
                matches!(&err, RpcError::PermissionDenied(msg) if msg.contains("archived")),
                "{method} must fail with archived PermissionDenied, got {err:?}"
            );
        }

        core.shutdown().await;
    }

    #[tokio::test]
    async fn shared_peer_uploads_enforce_share_binding_ownership_and_no_overwrite() {
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD as BASE64;
        use cielon_rpc::{Caller, RpcReply, RpcService as _, with_caller};

        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("repo");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::create_dir_all(dir.path().join("engine")).unwrap();
        std::fs::write(dir.path().join("engine/device-id"), "org-cloud-upload-test").unwrap();

        let registry = Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble(
            &dir.path().join("engine"),
            registry,
            cielon_proto::HarnessId::Mock,
            None,
        )
        .unwrap();
        let dev_id = core.device_id.clone();
        core.workspace
            .create_space("sp-1", &dev_id, checkout.to_str().unwrap(), Some("Repo".into()), true)
            .unwrap();
        core.workspace
            .create_chat("chat-shared", Some("sp-1"), Some(&dev_id), None, Some(checkout.to_string_lossy().into_owned()))
            .unwrap();
        core.workspace
            .create_chat("chat-private", None, Some(&dev_id), None, None)
            .unwrap();

        let share = |frozen: bool| cielon_proto::ShareSummary {
            chat_id: "chat-shared".into(),
            root_chat_id: "chat-shared".into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: dev_id.clone(),
            host_kind: SessionHostKind::OrgCloud,
            space_id: Some("sp-1".into()),
            role: ShareRole::Owner,
            frozen,
            ..Default::default()
        };
        core.org_sync.seed_shares_for_test(vec![share(false)]);

        // Host already committed a private upload.
        core.uploads
            .append("host0001-orig", &BASE64.encode(b"host-secret"), Some(0))
            .unwrap();
        let host_path = core.uploads.commit("host0001-orig", "doc.png").unwrap();
        // Host has an in-progress staged upload.
        core.uploads
            .append("host0002-wip", &BASE64.encode(b"part0"), Some(0))
            .unwrap();

        let rpc = core.rpc_service();
        let make_grant = |user_id: &str| SharedPeerGrant {
            user_id: user_id.into(),
            org_id: "org-1".into(),
            chat_id: "chat-shared".into(),
            root_chat_id: "chat-shared".into(),
            space_id: Some("sp-1".into()),
            role: ShareRole::Driver,
            host_kind: SessionHostKind::OrgCloud,
            allow_file_write: false,
            allow_terminal: false,
            owner_only_approvals: true,
            control_grant_id: None,
            expires_at: None,
            host_device_id: None,
        };
        let as_peer = |user_id: &str, method: &'static str, params: Value| {
            let rpc = rpc.clone();
            let caller = Caller::Peer {
                device: Some("peer-dev".into()),
                grant: Some(make_grant(user_id)),
            };
            with_caller(caller, async move { rpc.handle(method, params).await })
        };

        // 1. Out-of-scope chatId is rejected.
        assert!(matches!(
            as_peer(
                "u-alice",
                methods::UPLOAD_CHUNK,
                json!({ "chatId": "chat-private", "uploadId": "up-bad-1", "seq": 0, "data": BASE64.encode(b"hi") })
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));

        // 2. Peer cannot append to or commit a host-staged upload.
        assert!(matches!(
            as_peer(
                "u-alice",
                methods::UPLOAD_CHUNK,
                json!({ "uploadId": "host0002-wip", "seq": 1, "data": BASE64.encode(b"evil") })
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        assert!(matches!(
            as_peer(
                "u-alice",
                methods::UPLOAD_COMMIT,
                json!({ "uploadId": "host0002-wip", "fileName": "wip.png" })
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));

        // 3. Peer cannot overwrite an existing host upload via 8-char prefix collision.
        as_peer(
            "u-alice",
            methods::UPLOAD_CHUNK,
            json!({ "uploadId": "host0001-evil", "seq": 0, "data": BASE64.encode(b"pwned") }),
        )
        .await
        .unwrap();
        assert!(matches!(
            as_peer(
                "u-alice",
                methods::UPLOAD_COMMIT,
                json!({ "uploadId": "host0001-evil", "fileName": "doc.png" })
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        assert_eq!(std::fs::read(&host_path).unwrap(), b"host-secret");

        // 4. Alice stages an upload; Bob cannot append or commit Alice's upload; Alice can commit it.
        as_peer(
            "u-alice",
            methods::UPLOAD_CHUNK,
            json!({ "uploadId": "peer0001-alice", "seq": 0, "data": BASE64.encode(b"alice-ok") }),
        )
        .await
        .unwrap();
        assert!(matches!(
            as_peer(
                "u-bob",
                methods::UPLOAD_COMMIT,
                json!({ "uploadId": "peer0001-alice", "fileName": "ok.png" })
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        let RpcReply::Value(reply) = as_peer(
            "u-alice",
            methods::UPLOAD_COMMIT,
            json!({ "uploadId": "peer0001-alice", "fileName": "ok.png" }),
        )
        .await
        .unwrap() else {
            panic!("expected value");
        };
        assert_eq!(std::fs::read(reply["path"].as_str().unwrap()).unwrap(), b"alice-ok");

        // 5. Frozen share blocks uploads.
        core.org_sync.seed_shares_for_test(vec![share(true)]);
        assert!(matches!(
            as_peer(
                "u-alice",
                methods::UPLOAD_CHUNK,
                json!({ "uploadId": "peer0002-frozen", "seq": 0, "data": BASE64.encode(b"no") })
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));

        core.shutdown().await;
    }

    #[tokio::test]
    async fn shared_peer_gate_rejects_git_option_injection_in_commit_sha_and_base_ref() {
        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("repo");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::write(checkout.join("main.rs"), "fn main() {}\n").unwrap();
        std::fs::create_dir_all(dir.path().join("engine")).unwrap();
        std::fs::write(dir.path().join("engine/device-id"), "org-cloud-git-gate-test").unwrap();

        let registry = Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble(
            &dir.path().join("engine"),
            registry,
            cielon_proto::HarnessId::Mock,
            None,
        )
        .unwrap();
        let dev_id = core.device_id.clone();
        core.workspace
            .create_space(
                "sp-1",
                &dev_id,
                checkout.to_str().unwrap(),
                Some("Repo".into()),
                true,
            )
            .unwrap();
        core.workspace
            .create_chat(
                "chat-shared",
                Some("sp-1"),
                Some(&dev_id),
                None,
                Some(checkout.to_string_lossy().into_owned()),
            )
            .unwrap();

        let rpc = core.rpc_service();
        let grant = SharedPeerGrant {
            user_id: "u-peer".into(),
            org_id: "org-1".into(),
            chat_id: "chat-shared".into(),
            root_chat_id: "chat-shared".into(),
            space_id: Some("sp-1".into()),
            role: ShareRole::Driver,
            host_kind: SessionHostKind::OrgCloud,
            allow_file_write: false,
            allow_terminal: false,
            owner_only_approvals: true,
            control_grant_id: None,
            expires_at: None,
            host_device_id: None,
        };
        let target_file = dir.path().join("should-not-exist.txt");
        let output_flag = format!("--output={}", target_file.display());
        let cwd = checkout.to_string_lossy().to_string();

        for (method, params) in [
            (
                methods::GET_CHECKOUT_DIFF,
                json!({ "chatId": "chat-shared", "cwd": cwd, "mode": "commit", "commitSha": output_flag }),
            ),
            (
                methods::GET_CHECKOUT_DIFF,
                json!({ "chatId": "chat-shared", "cwd": cwd, "mode": "commit", "commitSha": "--ext-diff" }),
            ),
            (
                methods::GET_CHECKOUT_DIFF,
                json!({ "chatId": "chat-shared", "cwd": cwd, "mode": "branch", "baseRef": "--all" }),
            ),
            (
                methods::GET_CHECKOUT_DIFF,
                json!({ "chatId": "chat-shared", "cwd": cwd, "mode": "branch", "baseRef": "main\n--all" }),
            ),
            (
                methods::GET_CHECKOUT_FILE_DIFF_TEXT,
                json!({ "chatId": "chat-shared", "cwd": cwd, "path": "main.rs", "mode": "commit", "commitSha": output_flag }),
            ),
            (
                methods::GET_CHECKOUT_FILE_DIFF_TEXT,
                json!({ "chatId": "chat-shared", "cwd": cwd, "path": "main.rs", "mode": "commit", "commitSha": "--ext-diff" }),
            ),
            (
                methods::GET_CHECKOUT_FILE_DIFF_TEXT,
                json!({ "chatId": "chat-shared", "cwd": cwd, "path": "main.rs", "mode": "branch", "baseRef": "--all" }),
            ),
        ] {
            let err = rpc
                .shared_peer_gate(method, params, &grant)
                .await
                .unwrap_err();
            assert!(
                matches!(err, RpcError::PermissionDenied(_)),
                "{method} must deny option injection, got {err:?}"
            );
            assert!(!target_file.exists());
        }

        // Valid commitSha and baseRef pass the gate.
        assert!(
            rpc.shared_peer_gate(
                methods::GET_CHECKOUT_DIFF,
                json!({ "chatId": "chat-shared", "cwd": cwd, "mode": "commit", "commitSha": "deadbeef" }),
                &grant,
            )
            .await
            .is_ok()
        );
        assert!(
            rpc.shared_peer_gate(
                methods::GET_CHECKOUT_FILE_DIFF_TEXT,
                json!({ "chatId": "chat-shared", "cwd": cwd, "path": "main.rs", "mode": "branch", "baseRef": "origin/main" }),
                &grant,
            )
            .await
            .is_ok()
        );

        core.shutdown().await;
    }
}
