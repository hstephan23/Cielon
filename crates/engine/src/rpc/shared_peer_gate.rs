use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use ignore::Match;
use ignore::gitignore::GitignoreBuilder;
use serde_json::{Value, json};
use zeron_proto::{SessionHostKind, SharedPeerGrant, WorkspaceTarget};
use zeron_rpc::{RpcError, is_liveness_probe, methods};

use super::EngineRpc;

fn denied(message: impl Into<String>) -> RpcError {
    RpcError::PermissionDenied(message.into())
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

fn build_dir_gitignore(root: &Path, dir: &Path) -> Option<ignore::gitignore::Gitignore> {
    let gitignore_path = dir.join(".gitignore");
    if !gitignore_path.is_file() {
        return None;
    }
    let _ = root;
    let mut builder = GitignoreBuilder::new(dir);
    let _ = builder.add(&gitignore_path);
    builder.build().ok()
}

pub(crate) fn is_path_gitignored(checkout_root: &Path, full_path: &Path) -> bool {
    let Ok(rel) = full_path.strip_prefix(checkout_root) else {
        return true;
    };
    let is_dir = std::fs::metadata(full_path).is_ok_and(|m| m.is_dir());
    let mut dirs = vec![checkout_root.to_path_buf()];
    let mut cur = checkout_root.to_path_buf();
    if let Some(parent) = rel.parent() {
        for component in parent.components() {
            if let Component::Normal(part) = component {
                cur.push(part);
                dirs.push(cur.clone());
            }
        }
    }

    let mut ignored = false;
    for dir in &dirs {
        if let Some(matcher) = build_dir_gitignore(checkout_root, dir) {
            match matcher.matched_path_or_any_parents(full_path, is_dir) {
                Match::Ignore(_) => ignored = true,
                Match::Whitelist(_) => ignored = false,
                Match::None => {}
            }
        }
        if dir == checkout_root {
            let exclude = checkout_root.join(".git").join("info").join("exclude");
            if exclude.is_file() {
                let mut builder = GitignoreBuilder::new(checkout_root);
                let _ = builder.add(&exclude);
                if let Ok(matcher) = builder.build() {
                    match matcher.matched_path_or_any_parents(full_path, is_dir) {
                        Match::Ignore(_) => ignored = true,
                        Match::Whitelist(_) => ignored = false,
                        Match::None => {}
                    }
                }
            }
        }
    }
    ignored
}

pub(crate) fn ensure_path_within_root(
    checkout_root: &Path,
    raw: &str,
    check_gitignore: bool,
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
    if check_gitignore && is_path_gitignored(checkout_root, &candidate) {
        return Err(denied("path is gitignored in shared local session"));
    }
    if !raw_path.is_absolute() && check_gitignore {
        let lexical = checkout_root.join(raw_path);
        if is_path_gitignored(checkout_root, &lexical) {
            return Err(denied("path is gitignored in shared local session"));
        }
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

impl EngineRpc {
    fn ensure_uploads_or_checkout_path(
        &self,
        raw_path: &str,
        grant: &SharedPeerGrant,
        check_gitignore: bool,
        kind: &str,
    ) -> Result<(), RpcError> {
        if raw_path.is_empty() || contains_git_or_parent(raw_path) {
            return Err(denied(format!("restricted {kind} path")));
        }
        let canon_path = std::fs::canonicalize(raw_path)
            .map_err(|_| denied(format!("{kind} path is outside shared scope")))?;
        let in_uploads = std::fs::canonicalize(self.uploads.dir())
            .is_ok_and(|u| canon_path.starts_with(&u) && canon_path != u);
        if in_uploads {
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
        if check_gitignore && is_path_gitignored(&checkout_root, &canon_path) {
            return Err(denied(format!(
                "{kind} path is gitignored in local shared session"
            )));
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

        let check_gitignore = grant.host_kind == SessionHostKind::Local;

        match method {
            methods::WATCH_DOC_MESSAGES
            | methods::WATCH_QUEUE
            | methods::WATCH_WAITING_MESSAGES
            | methods::QUEUE_MESSAGE
            | methods::UPDATE_QUEUED_MESSAGE
            | methods::BEGIN_QUEUED_MESSAGE_EDIT
            | methods::RENEW_QUEUED_MESSAGE_EDIT
            | methods::FINISH_QUEUED_MESSAGE_EDIT
            | methods::MOVE_QUEUED_MESSAGE
            | methods::REMOVE_QUEUED_MESSAGE
            | methods::SEND_QUEUED_MESSAGE_NOW
            | methods::STEER_QUEUED_MESSAGE_NOW
            | methods::QUEUE_COMMAND
            | methods::RELAY_COMMAND
            | methods::RETRY_DELIVERY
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

            methods::UPLOAD_CHUNK | methods::UPLOAD_COMMIT => Ok(params),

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
                    self.ensure_uploads_or_checkout_path(
                        raw_path,
                        grant,
                        check_gitignore,
                        "image",
                    )?;
                }
                Ok(params)
            }

            methods::READ_ATTACHMENT_CHUNK => {
                let raw_path = params
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| denied("ReadAttachmentChunk requires path"))?;
                self.ensure_uploads_or_checkout_path(
                    raw_path,
                    grant,
                    check_gitignore,
                    "attachment",
                )?;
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
                    ensure_path_within_root(&checkout_root, dir, check_gitignore, false)?;
                }
                if check_gitignore && let Some(obj) = params.as_object_mut() {
                    obj.insert("includeIgnored".into(), Value::Bool(false));
                }
                Ok(params)
            }

            methods::SEARCH_WORKSPACE_FILES => {
                let checkout_root = self.shared_checkout_root(grant)?;
                self.validate_shared_workspace_target(&params, grant, &checkout_root)
                    .await?;
                if check_gitignore && let Some(obj) = params.as_object_mut() {
                    obj.insert("includeIgnored".into(), Value::Bool(false));
                }
                Ok(params)
            }

            methods::SEARCH_WORKSPACE_CONTENT | methods::WARM_WORKSPACE_SEARCH | methods::WATCH_WORKSPACE_FILES => {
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
                ensure_path_within_root(&checkout_root, raw_path, check_gitignore, true)?;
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
                if let Some(path) = params.get("path").and_then(|v| v.as_str()) {
                    if contains_git_or_parent(path) {
                        return Err(denied(".git path is restricted"));
                    }
                    ensure_path_within_root(&checkout_root, path, check_gitignore, false)?;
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
                ensure_path_within_root(&checkout_root, raw_path, check_gitignore, false)?;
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
                ensure_path_within_root(&checkout_root, src, check_gitignore, false)?;
                ensure_path_within_root(&checkout_root, dst, check_gitignore, false)?;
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
    use zeron_proto::{ShareRole, SharedPeerGrant};

    #[tokio::test]
    async fn shared_peer_gate_denies_org_cloud_vault_billing_and_enforces_host_gitignore() {
        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("repo");
        std::fs::create_dir_all(checkout.join(".git")).unwrap();
        std::fs::write(checkout.join(".git/config"), "[core]\n").unwrap();
        std::fs::write(checkout.join(".gitignore"), ".env\n").unwrap();
        std::fs::write(checkout.join(".env"), "SECRET=1\n").unwrap();
        std::fs::write(checkout.join("main.rs"), "fn main() {}\n").unwrap();

        let registry = Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble(
            &dir.path().join("engine"),
            registry,
            zeron_proto::HarnessId::Mock,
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

        // Local host blocks .env and forces includeIgnored = false; OrgCloud allows .env.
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
            .unwrap();
        assert_eq!(listed["includeIgnored"], false);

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
}
