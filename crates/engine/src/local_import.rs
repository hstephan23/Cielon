use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use cielon_doc::RegistryDoc;
use cielon_sync::DocsStore;

use crate::EngineError;
use crate::chat2_host::CHAT2_DOC_EPOCH;
use crate::run_journal::journal_paths;
use crate::uploads::Uploads;
use crate::workspace_host::WorkspaceHost;

const MARKER_FILE: &str = "local-import.json";

fn marker_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Marker {
    #[serde(default)]
    imports: Vec<MarkerEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MarkerEntry {
    org_id: String,
    user_id: String,
    imported_at_ms: i64,
    imported_chats: usize,
    imported_spaces: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalImportStatus {
    pub available_chats: usize,
    pub available_spaces: usize,
    pub imported_before: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromotedChat {
    pub source_chat_id: String,
    pub chat_id: String,
    pub org_id: String,
    pub forked: bool,
    pub already_present: bool,
    pub space_imported: bool,
}

#[derive(Debug, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum ImportEvent {
    Start { chats: usize, spaces: usize },
    Chat {
        index: usize,
        total: usize,
        chat_id: String,
        title: Option<String>,
    },
    Summary {
        imported_chats: usize,
        imported_spaces: usize,
        skipped_chats: usize,
        skipped_spaces: usize,
        journals_copied: usize,
        ledger_rows_merged: usize,
        errors: Vec<String>,
    },
}

#[derive(Clone)]
pub struct LocalImporter {
    inner: Arc<ImporterInner>,
}

struct ImporterInner {
    data_dir: PathBuf,
    device_id: String,
    org_id: String,
    user_id: String,
    target_store: Arc<DocsStore>,
    target_journals: PathBuf,
    workspace: WorkspaceHost,
    uploads: Uploads,
}

impl LocalImporter {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        data_dir: &Path,
        device_id: &str,
        org_id: &str,
        user_id: &str,
        target_store: Arc<DocsStore>,
        target_journals: PathBuf,
        workspace: WorkspaceHost,
        uploads: Uploads,
    ) -> Self {
        Self {
            inner: Arc::new(ImporterInner {
                data_dir: data_dir.to_path_buf(),
                device_id: device_id.to_string(),
                org_id: org_id.to_string(),
                user_id: user_id.to_string(),
                target_store,
                target_journals,
                workspace,
                uploads,
            }),
        }
    }

    fn source_root(&self) -> PathBuf {
        self.inner.data_dir.join("profiles").join("local")
    }

    fn source_uploads(&self) -> PathBuf {
        self.source_root().join("uploads")
    }

    fn marker_path(&self) -> PathBuf {
        self.inner.data_dir.join(MARKER_FILE)
    }

    fn load_marker_locked(&self) -> Marker {
        let path = self.marker_path();
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(_) => return Marker::default(),
        };
        match serde_json::from_str(&raw) {
            Ok(marker) => marker,
            Err(err) => {
                let aside = path.with_extension("json.corrupt");
                tracing::warn!(error = %err, aside = %aside.display(),
                    "local-import marker is corrupt; moving it aside");
                if let Err(err) = std::fs::rename(&path, &aside) {
                    tracing::warn!(error = %err, "corrupt marker aside failed");
                }
                Marker::default()
            }
        }
    }

    fn imported_before(&self) -> bool {
        let _guard = marker_lock();
        self.load_marker_locked()
            .imports
            .iter()
            .any(|e| e.org_id == self.inner.org_id && e.user_id == self.inner.user_id)
    }

    fn record_import(&self, chats: usize, spaces: usize) -> Result<(), EngineError> {
        let _guard = marker_lock();
        let mut marker = self.load_marker_locked();
        marker
            .imports
            .retain(|e| !(e.org_id == self.inner.org_id && e.user_id == self.inner.user_id));
        marker.imports.push(MarkerEntry {
            org_id: self.inner.org_id.clone(),
            user_id: self.inner.user_id.clone(),
            imported_at_ms: crate::now_ms(),
            imported_chats: chats,
            imported_spaces: spaces,
        });
        let bytes = serde_json::to_vec_pretty(&marker)
            .map_err(|err| EngineError::Other(format!("marker serialize: {err}")))?;
        let path = self.marker_path();
        let tmp = path.with_extension("json.tmp");
        let publish = || -> std::io::Result<()> {
            {
                use std::io::Write;
                let mut file = std::fs::File::create(&tmp)?;
                file.write_all(&bytes)?;
                file.sync_all()?;
            }
            std::fs::rename(&tmp, &path)
        };
        publish().map_err(|err| {
            let _ = std::fs::remove_file(&tmp);
            EngineError::Other(format!("marker write: {err}"))
        })
    }

    fn open_source(&self) -> Result<Option<(DocsStore, RegistryDoc)>, EngineError> {
        let root = self.source_root();
        if !root.join("docs.sqlite3").is_file() {
            return Ok(None);
        }
        let store = DocsStore::open(&root)?;
        let Some(registry) =
            crate::workspace_host::load_registry(&store, &self.inner.device_id)?
        else {
            return Ok(None);
        };
        Ok(Some((store, registry)))
    }

    pub fn status(&self) -> Result<LocalImportStatus, EngineError> {
        let imported_before = self.imported_before();
        let Some((_, registry)) = self.open_source()? else {
            return Ok(LocalImportStatus {
                available_chats: 0,
                available_spaces: 0,
                imported_before,
            });
        };
        let mut available_chats = 0;
        for chat in registry.read_chats()? {
            if self.inner.workspace.chat(&chat.id)?.is_none() {
                available_chats += 1;
            }
        }
        let mut available_spaces = 0;
        for space in registry.read_spaces()? {
            if self.inner.workspace.space(&space.id)?.is_none() {
                available_spaces += 1;
            }
        }
        Ok(LocalImportStatus {
            available_chats,
            available_spaces,
            imported_before,
        })
    }

    pub fn run(&self, mut emit: impl FnMut(ImportEvent)) -> Result<(), EngineError> {
        let Some((source_store, registry)) = self.open_source()? else {
            emit(ImportEvent::Start {
                chats: 0,
                spaces: 0,
            });
            emit(ImportEvent::Summary {
                imported_chats: 0,
                imported_spaces: 0,
                skipped_chats: 0,
                skipped_spaces: 0,
                journals_copied: 0,
                ledger_rows_merged: 0,
                errors: Vec::new(),
            });
            return Ok(());
        };

        let mut errors: Vec<String> = Vec::new();

        let spaces = registry.read_spaces()?;
        let chats = registry.read_chats()?;
        let (total_chats, total_spaces) = (chats.len(), spaces.len());
        let pending_chats: Vec<_> = chats
            .into_iter()
            .filter(|chat| !matches!(self.inner.workspace.chat(&chat.id), Ok(Some(_))))
            .collect();
        let pending_spaces: Vec<_> = spaces
            .into_iter()
            .filter(|space| !matches!(self.inner.workspace.space(&space.id), Ok(Some(_))))
            .collect();
        let skipped_chats = total_chats - pending_chats.len();
        let skipped_spaces = total_spaces - pending_spaces.len();

        emit(ImportEvent::Start {
            chats: pending_chats.len(),
            spaces: pending_spaces.len(),
        });

        let mut imported_spaces = 0;
        for space in &pending_spaces {
            match self.inner.workspace.import_space_row(space) {
                Ok(()) => imported_spaces += 1,
                Err(err) => errors.push(format!("space {}: {err}", space.id)),
            }
        }

        let source_journals = self.source_root().join("journals");
        let total = pending_chats.len();
        let mut imported_chats = 0;
        let mut journals_copied = 0;
        for (index, chat) in pending_chats.iter().enumerate() {
            emit(ImportEvent::Chat {
                index,
                total,
                chat_id: chat.id.clone(),
                title: chat.title.clone(),
            });
            match self.import_chat(&source_store, chat, &source_journals) {
                Ok(journal) => {
                    imported_chats += 1;
                    if journal {
                        journals_copied += 1;
                    }
                }
                Err(err) => errors.push(format!("chat {}: {err}", chat.id)),
            }
        }

        let ledger_rows_merged = source_store
            .processed_commands()
            .and_then(|rows| self.inner.target_store.import_processed_commands(&rows))
            .unwrap_or_else(|err| {
                errors.push(format!("command ledger: {err}"));
                0
            });

        if self.source_uploads().is_dir() {
            self.inner
                .uploads
                .add_read_only_root(&self.source_uploads());
        }
        if let Err(err) = self.record_import(imported_chats, imported_spaces) {
            errors.push(format!("import marker: {err}"));
        }

        emit(ImportEvent::Summary {
            imported_chats,
            imported_spaces,
            skipped_chats,
            skipped_spaces,
            journals_copied,
            ledger_rows_merged,
            errors,
        });
        Ok(())
    }

    pub fn import_single_chat(
        &self,
        source_chat_id: &str,
        fork: bool,
    ) -> Result<PromotedChat, EngineError> {
        let source_id = source_chat_id.trim();
        if source_id.is_empty() {
            return Err(EngineError::Other("chatId cannot be empty".into()));
        }
        let Some((source_store, registry)) = self.open_source()? else {
            return Err(EngineError::Other("local workspace has no chats to promote".into()));
        };
        let chat = registry
            .read_chats()?
            .into_iter()
            .find(|c| c.id == source_id)
            .ok_or_else(|| EngineError::Other(format!("local chat '{source_id}' not found")))?;

        let target_chat_id = if fork {
            crate::new_id()
        } else {
            source_id.to_string()
        };

        if !fork && matches!(self.inner.workspace.chat(&target_chat_id), Ok(Some(_))) {
            if self.source_uploads().is_dir() {
                self.inner
                    .uploads
                    .add_read_only_root(&self.source_uploads());
            }
            return Ok(PromotedChat {
                source_chat_id: source_id.to_string(),
                chat_id: target_chat_id,
                org_id: self.inner.org_id.clone(),
                forked: false,
                already_present: true,
                space_imported: false,
            });
        }

        let mut space_imported = false;
        if let Some(space_id) = chat.space_id.as_deref()
            && !matches!(self.inner.workspace.space(space_id), Ok(Some(_)))
            && let Some(space) = registry
                .read_spaces()?
                .into_iter()
                .find(|s| s.id == space_id)
        {
            self.inner.workspace.import_space_row(&space)?;
            space_imported = true;
        }

        let source_journals = self.source_root().join("journals");
        self.import_chat_as(
            &source_store,
            &chat,
            &target_chat_id,
            &source_journals,
            fork,
            !fork,
        )?;

        if self.source_uploads().is_dir() {
            self.inner
                .uploads
                .add_read_only_root(&self.source_uploads());
        }
        let _ = self.record_import(1, usize::from(space_imported));

        Ok(PromotedChat {
            source_chat_id: source_id.to_string(),
            chat_id: target_chat_id,
            org_id: self.inner.org_id.clone(),
            forked: fork,
            already_present: false,
            space_imported,
        })
    }

    fn import_chat(
        &self,
        source_store: &DocsStore,
        chat: &cielon_proto::Chat,
        source_journals: &Path,
    ) -> Result<bool, EngineError> {
        self.import_chat_as(source_store, chat, &chat.id, source_journals, false, false)
    }

    fn import_chat_as(
        &self,
        source_store: &DocsStore,
        chat: &cielon_proto::Chat,
        target_chat_id: &str,
        source_journals: &Path,
        forked: bool,
        migrate_ledger: bool,
    ) -> Result<bool, EngineError> {
        let snapshot = source_store.load_snapshot(&chat.id)?;
        if let Some(bytes) = snapshot.as_deref() {
            if !self.inner.target_store.has_snapshot(target_chat_id)? {
                let to_save = if forked {
                    rewrite_forked_snapshot(bytes, target_chat_id)?
                } else {
                    bytes.to_vec()
                };
                self.inner.target_store.save_snapshot_with_cursor(
                    target_chat_id,
                    &to_save,
                    0,
                    CHAT2_DOC_EPOCH,
                )?;
            }
            if migrate_ledger {
                self.migrate_chat_processed_commands(source_store, bytes)?;
            }
        }

        let src_files = journal_paths(source_journals, &chat.id)?;
        let dst_files = journal_paths(&self.inner.target_journals, target_chat_id)?;
        let copied = copy_file_atomically(&src_files.events, &dst_files.events)?;
        copy_file_atomically(&src_files.resume, &dst_files.resume)?;
        copy_file_atomically(&src_files.tool_policy, &dst_files.tool_policy)?;

        let mut row = chat.clone();
        row.id = target_chat_id.to_string();
        if forked {
            row.title = row.title.map(|t| format!("{t} (Shared)"));
        }
        row.room_gen = Some(CHAT2_DOC_EPOCH);
        self.inner.workspace.import_chat_row(&row)?;
        Ok(copied)
    }

    fn migrate_chat_processed_commands(
        &self,
        source_store: &DocsStore,
        snapshot_bytes: &[u8],
    ) -> Result<usize, EngineError> {
        let raw = loro::LoroDoc::new();
        if raw.import(snapshot_bytes).is_err() {
            return Ok(0);
        }
        let doc = cielon_doc::SessionDoc::from_doc(raw);
        let command_ids: std::collections::HashSet<String> = doc
            .read_commands()?
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        if command_ids.is_empty() {
            return Ok(0);
        }
        let rows: Vec<(String, i64)> = source_store
            .processed_commands()?
            .into_iter()
            .filter(|(cmd_id, _)| command_ids.contains(cmd_id))
            .collect();
        if rows.is_empty() {
            return Ok(0);
        }
        Ok(self.inner.target_store.import_processed_commands(&rows)?)
    }
}

fn rewrite_forked_snapshot(bytes: &[u8], target_chat_id: &str) -> Result<Vec<u8>, EngineError> {
    let raw = loro::LoroDoc::new();
    if let Err(err) = raw.import(bytes) {
        tracing::warn!(
            target_chat = %target_chat_id,
            error = %err,
            "forked local chat snapshot is not a valid Loro document; copying raw bytes"
        );
        return Ok(bytes.to_vec());
    }
    let doc = cielon_doc::SessionDoc::from_doc(raw);
    doc.doc()
        .get_map("meta")
        .insert("chatId", target_chat_id)
        .map_err(cielon_doc::DocError::from)?;
    let commands = doc.doc().get_list("commands");
    for index in (0..commands.len()).rev() {
        let is_pending = matches!(
            commands.get(index),
            Some(loro::ValueOrContainer::Container(loro::Container::Map(map)))
                if matches!(
                    map.get("status"),
                    Some(loro::ValueOrContainer::Value(loro::LoroValue::String(s)))
                        if s.as_str() == "pending"
                )
        );
        if is_pending {
            commands
                .delete(index, 1)
                .map_err(cielon_doc::DocError::from)?;
        }
    }
    doc.commit();
    Ok(doc.export_snapshot()?)
}

#[cfg(target_os = "linux")]
fn rename_noreplace(src: &Path, dst: &Path) -> std::io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;
    let src_c = std::ffi::CString::new(src.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let dst_c = std::ffi::CString::new(dst.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            src_c.as_ptr(),
            libc::AT_FDCWD,
            dst_c.as_ptr(),
            libc::RENAME_NOREPLACE as libc::c_uint,
        )
    };
    if rc == 0 {
        return Ok(true);
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EEXIST) {
        return Ok(false);
    }
    Err(err)
}

#[cfg(target_os = "macos")]
fn rename_noreplace(src: &Path, dst: &Path) -> std::io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;
    let src_c = std::ffi::CString::new(src.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let dst_c = std::ffi::CString::new(dst.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let rc = unsafe { libc::renamex_np(src_c.as_ptr(), dst_c.as_ptr(), libc::RENAME_EXCL) };
    if rc == 0 {
        return Ok(true);
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EEXIST) {
        return Ok(false);
    }
    Err(err)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn rename_noreplace(_src: &Path, _dst: &Path) -> std::io::Result<bool> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "atomic no-replace rename is unavailable on this platform",
    ))
}

fn copy_file_atomically(src: &Path, dst: &Path) -> std::io::Result<bool> {
    if !src.is_file() || dst.exists() {
        return Ok(false);
    }
    let Some(parent) = dst.parent() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "destination path has no parent directory",
        ));
    };
    std::fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".imp-{}.tmp", uuid::Uuid::new_v4().simple()));
    let write_res = (|| -> std::io::Result<()> {
        let mut reader = std::fs::File::open(src)?;
        let mut writer = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        std::io::copy(&mut reader, &mut writer)?;
        writer.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    match std::fs::hard_link(&tmp, dst) {
        Ok(()) => {
            let _ = std::fs::remove_file(&tmp);
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = std::fs::remove_file(&tmp);
            Ok(false)
        }
        Err(hard_link_err) => match rename_noreplace(&tmp, dst) {
            Ok(true) => Ok(true),
            Ok(false) => {
                let _ = std::fs::remove_file(&tmp);
                Ok(false)
            }
            Err(_) => {
                let _ = std::fs::remove_file(&tmp);
                Err(hard_link_err)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::ImportEvent;

    #[test]
    fn import_events_serialize_camel_case() {
        let summary = serde_json::to_value(ImportEvent::Summary {
            imported_chats: 2,
            imported_spaces: 1,
            skipped_chats: 0,
            skipped_spaces: 0,
            journals_copied: 2,
            ledger_rows_merged: 3,
            errors: Vec::new(),
        })
        .expect("serialize");
        assert_eq!(summary["kind"], "summary");
        assert_eq!(
            summary["importedChats"], 2,
            "fields must be camelCase: {summary}"
        );
        let chat = serde_json::to_value(ImportEvent::Chat {
            index: 0,
            total: 2,
            chat_id: "c1".into(),
            title: None,
        })
        .expect("serialize");
        assert_eq!(chat["chatId"], "c1", "fields must be camelCase: {chat}");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn rename_noreplace_never_clobbers_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let src_new = dir.path().join("src_new");
        let dst_new = dir.path().join("dst_new");
        std::fs::write(&src_new, b"fresh").unwrap();
        assert!(super::rename_noreplace(&src_new, &dst_new).unwrap());
        assert!(!src_new.exists());
        assert_eq!(std::fs::read(&dst_new).unwrap(), b"fresh");

        let src_race = dir.path().join("src_race");
        std::fs::write(&src_race, b"stale-overwrite").unwrap();
        assert!(
            !super::rename_noreplace(&src_race, &dst_new).unwrap(),
            "rename_noreplace must refuse to overwrite an already-present destination"
        );
        assert_eq!(std::fs::read(&dst_new).unwrap(), b"fresh");
        assert!(src_race.exists());
    }

    #[tokio::test]
    async fn import_single_chat_migrates_processed_commands_and_rewrites_forked_snapshot() {
        use std::sync::Arc;
        use cielon_doc::{
            SessionCommandEntry, SessionCommandPayload, SessionCommandStatus, SessionDoc,
        };
        use cielon_sync::DocsStore;

        use crate::uploads::Uploads;
        use crate::workspace_host::{
            DEFAULT_ORG_ID, DEFAULT_USER_ID, WorkspaceHost, WorkspaceHostConfig,
        };

        let data_dir = tempfile::tempdir().unwrap();
        let local_root = data_dir.path().join("profiles").join("local");
        let source_store = Arc::new(DocsStore::open(&local_root).unwrap());
        let source_ws = WorkspaceHost::open(
            source_store.clone(),
            WorkspaceHostConfig {
                device_id: "dev-1".into(),
                device_name: "Dev".into(),
                platform: "macos".into(),
                org_id: DEFAULT_ORG_ID.into(),
                user_id: DEFAULT_USER_ID.into(),
                edge: None,
                local_only: true,
            },
        )
        .unwrap();
        source_ws
            .create_chat("chat-local-1", None, Some("dev-1"), None, None)
            .unwrap();
        source_ws
            .rename_chat("chat-local-1", "Local Chat")
            .unwrap();
        source_ws
            .create_chat("chat-local-other", None, Some("dev-1"), None, None)
            .unwrap();
        source_ws.shutdown();

        let doc = SessionDoc::init("chat-local-1").unwrap();
        doc.write_user_message("m1", "dev-1", "hello world", 1000)
            .unwrap();
        doc.queue_command(&SessionCommandEntry {
            id: "cmd-applied".into(),
            payload: SessionCommandPayload::Interrupt {},
            issued_by: "dev-1".into(),
            issued_at: 1001,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Applied,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        })
        .unwrap();
        doc.queue_command(&SessionCommandEntry {
            id: "cmd-pending".into(),
            payload: SessionCommandPayload::Interrupt {},
            issued_by: "dev-1".into(),
            issued_at: 1002,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        })
        .unwrap();
        source_store
            .save_snapshot("chat-local-1", &doc.export_snapshot().unwrap())
            .unwrap();
        source_store.mark_processed("cmd-applied").unwrap();
        source_store.mark_processed("cmd-pending").unwrap();
        source_store.mark_processed("cmd-unrelated-chat").unwrap();
        drop(source_ws);
        drop(source_store);

        let target_root = data_dir.path().join("profiles").join("synced-org-1-user-1");
        let target_store = Arc::new(DocsStore::open(&target_root).unwrap());
        let target_ws = WorkspaceHost::open(
            target_store.clone(),
            WorkspaceHostConfig {
                device_id: "dev-1".into(),
                device_name: "Dev".into(),
                platform: "macos".into(),
                org_id: "org-1".into(),
                user_id: "user-1".into(),
                edge: None,
                local_only: false,
            },
        )
        .unwrap();
        let uploads = Uploads::from_root(&target_root.join("uploads"));
        let importer = super::LocalImporter::new(
            data_dir.path(),
            "dev-1",
            "org-1",
            "user-1",
            target_store.clone(),
            target_root.join("journals"),
            target_ws.clone(),
            uploads,
        );

        // Non-forked promotion migrates only this chat's processed_commands rows.
        let promoted = importer.import_single_chat("chat-local-1", false).unwrap();
        assert_eq!(promoted.chat_id, "chat-local-1");
        assert!(!promoted.forked);
        assert!(target_store.is_processed("cmd-applied").unwrap());
        assert!(target_store.is_processed("cmd-pending").unwrap());
        assert!(
            !target_store.is_processed("cmd-unrelated-chat").unwrap(),
            "unrelated local chat commands must not be copied on single-chat promotion"
        );

        // Forked promotion rewrites meta.chatId and strips Pending commands.
        let forked = importer.import_single_chat("chat-local-1", true).unwrap();
        assert_ne!(forked.chat_id, "chat-local-1");
        assert!(forked.forked);
        let forked_bytes = target_store
            .load_snapshot(&forked.chat_id)
            .unwrap()
            .expect("forked snapshot stored");
        let raw = loro::LoroDoc::new();
        raw.import(&forked_bytes).unwrap();
        let forked_doc = SessionDoc::from_doc(raw);
        assert_eq!(
            forked_doc.chat_id().as_deref(),
            Some(forked.chat_id.as_str()),
            "forked snapshot meta.chatId must match target_chat_id"
        );
        assert_eq!(forked_doc.read_entries().unwrap().len(), 1);
        let commands = forked_doc.read_commands().unwrap();
        assert!(
            commands
                .iter()
                .all(|cmd| cmd.status != SessionCommandStatus::Pending),
            "forked snapshot must not retain Pending commands: {commands:?}"
        );
        assert!(
            commands.iter().any(|cmd| cmd.id == "cmd-applied"),
            "non-pending command history should remain intact"
        );

        target_ws.shutdown();
    }
}

pub fn marker_grants_read_root(data_dir: &Path, org_id: &str, user_id: &str) -> Option<PathBuf> {
    let marker: Marker = std::fs::read_to_string(data_dir.join(MARKER_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())?;
    let hit = marker
        .imports
        .iter()
        .any(|e| e.org_id == org_id && e.user_id == user_id);
    let uploads = data_dir.join("profiles").join("local").join("uploads");
    (hit && uploads.is_dir()).then_some(uploads)
}
