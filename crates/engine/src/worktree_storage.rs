//! Device-owned worktree storage. Only a successful creation can add an owner.
//! Discovery, imported chat metadata and path prefixes never grant ownership.
mod checkout;
mod policy;
mod pool;
#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub(crate) use pool::{AcquiredSlot, ReleasedSlot};

use crate::{EngineError, new_id, now_ms};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
const GB: u64 = 1_000_000_000;

fn default_pool_enabled() -> bool {
    true
}

fn default_pool_size() -> u32 {
    4
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Settings {
    enabled: bool,
    budget_gb: u64,
    idle_hours: i64,
    hibernate: bool,
    archive_days: i64,
    #[serde(default)]
    compiler_cache: bool,
    #[serde(default = "default_pool_enabled")]
    pub(crate) pool_enabled: bool,
    #[serde(default = "default_pool_size")]
    pub(crate) pool_size: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            budget_gb: 30,
            idle_hours: 24,
            hibernate: true,
            archive_days: 7,
            compiler_cache: true,
            pool_enabled: default_pool_enabled(),
            pool_size: default_pool_size(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct PendingHibernate {
    allow_unmerged: bool,
    #[serde(default)]
    force_prune_branch: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
enum Phase {
    Ready,
    Staging,
    Staged,
    Removing,
    Sleeping,
    Restoring,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    id: String,
    owner: String,
    path: PathBuf,
    repo: PathBuf,
    common: PathBuf,
    admin: PathBuf,
    identity: String,
    common_identity: String,
    branch: String,
    base: String,
    head: String,
    pinned: bool,
    created: i64,
    archived: Option<i64>,
    bindings: BTreeMap<String, PathBuf>,
    phase: Phase,
    staged: Option<i64>,
    generation: u64,
    allocation: Option<String>,
    disposing: Option<(u64, String)>,
    revision: String,
    #[serde(default)]
    foreign_use: bool,
    #[serde(default)]
    ephemeral: bool,
    #[serde(default)]
    pending_hibernate: Option<PendingHibernate>,
    #[serde(default)]
    branch_pruned: bool,
}

#[derive(Default)]
pub(crate) struct Activity {
    // Titles are display-only and never persisted in the device journal.
    pub(crate) titles: Vec<String>,
    pub(crate) bindings: BTreeMap<String, PathBuf>,
    pub(crate) archived: bool,
    pub(crate) busy: bool,
}
type Observe = dyn Fn(&Path, bool) -> Result<Activity> + Send + Sync;
type Rebind = dyn Fn(&Path, &str) -> Result<()> + Send + Sync;
type RebindSlot = dyn Fn(&Path, &Path, Option<&str>, Option<&str>) -> Result<()> + Send + Sync;

struct Inner {
    root: PathBuf,
    device: String,
    owner: OnceLock<String>,
    observe: OnceLock<Box<Observe>>,
    rebind: OnceLock<Box<Rebind>>,
    rebind_slot: OnceLock<Box<RebindSlot>>,
    plans: std::sync::Mutex<std::collections::HashMap<String, policy::Plan>>,
    changed: tokio::sync::Notify,
}

#[derive(Clone)]
pub(crate) struct Storage(Arc<Inner>);

// The kernel releases locks on exit, including an engine crash. A single
// checkout can have many readers. Changes to its journal take a short gate.
// Cleanup never waits on a lease while holding that gate.
pub(crate) struct Lease {
    file: File,
    storage: Storage,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.file.set_modified(SystemTime::now());
        self.storage.0.changed.notify_one();
    }
}

#[derive(Default)]
pub(crate) struct Launch {
    pub(crate) lease: Option<Arc<Lease>>,
    pub(crate) env: BTreeMap<String, String>,
}

fn error(e: anyhow::Error) -> EngineError {
    EngineError::Other(format!("Worktree storage: {e:#}"))
}

fn key(s: &Path) -> String {
    format!("{:x}", Sha256::digest(s.as_os_str().as_encoded_bytes()))
}

fn private_dir(path: &Path) -> Result<()> {
    if !path.try_exists()? {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        if let Err(e) = builder.create(path)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
    }
    ensure!(
        path.symlink_metadata()?.is_dir() && path.canonicalize()? == path,
        "Storage folder changed"
    );
    Ok(())
}

fn file_id(p: &Path) -> Result<String> {
    ensure!(
        p.symlink_metadata()?.is_dir() && p.canonicalize()? == p,
        "Directory moved or replaced"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = p.metadata()?;
        Ok(format!("{}:{}", m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        bail!("Automatic cleanup requires filesystem identity support")
    }
}

fn lock_file(p: &Path) -> Result<File> {
    let mut opts = File::options();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW).mode(0o600);
    }
    let f = opts.open(p)?;
    ensure!(
        f.metadata()?.is_file() && p.canonicalize()? == p,
        "Invalid storage lock"
    );
    Ok(f)
}

impl Storage {
    pub(crate) fn new(data: &Path, device: &str) -> Self {
        Self(Arc::new(Inner {
            root: data
                .canonicalize()
                .unwrap_or_else(|_| data.to_owned())
                .join("worktree-storage"),
            device: device.into(),
            owner: OnceLock::new(),
            observe: OnceLock::new(),
            rebind: OnceLock::new(),
            rebind_slot: OnceLock::new(),
            changed: Default::default(),
            plans: Default::default(),
        }))
    }

    pub(crate) fn attach(&self, profile: &Path, observe: Box<Observe>, rebind: Box<Rebind>) {
        let _ = self.0.owner.set(key(profile));
        let _ = self.0.observe.set(observe);
        let _ = self.0.rebind.set(rebind);
    }

    pub(crate) fn set_slot_rebind(&self, rebind_slot: Box<RebindSlot>) {
        let _ = self.0.rebind_slot.set(rebind_slot);
    }

    fn owner(&self) -> &str {
        self.0.owner.get().map(String::as_str).unwrap_or("default")
    }
    fn db_path(&self) -> PathBuf {
        self.0.root.join("registry.sqlite")
    }
    fn db(&self) -> Result<Connection> {
        private_dir(&self.0.root)?;
        let p = self.db_path();
        if p.try_exists()? {
            ensure!(p.symlink_metadata()?.is_file(), "Registry path changed");
        }
        let db = Connection::open(p)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS settings (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS tasks (id TEXT PRIMARY KEY, path TEXT UNIQUE NOT NULL, data TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS slots (id TEXT PRIMARY KEY, path TEXT UNIQUE NOT NULL, data TEXT NOT NULL);")?;
        Ok(db)
    }

    fn settings(&self) -> Result<Settings> {
        if !self.db_path().try_exists()? {
            return Ok(Settings::default());
        }
        let value: Option<String> = self
            .db()?
            .query_row("SELECT data FROM settings WHERE id=1", [], |r| r.get(0))
            .optional()?;
        Ok(value
            .map(|s| serde_json::from_str(&s))
            .transpose()?
            .unwrap_or_default())
    }

    fn configure(&self, s: Settings) -> Result<()> {
        ensure!(
            (1..=4096).contains(&s.budget_gb)
                && (1..=2160).contains(&s.idle_hours)
                && (1..=365).contains(&s.archive_days)
                && (1..=16).contains(&s.pool_size),
            "Invalid storage limits"
        );
        let db = self.db()?;
        let gate = lock_file(&self.0.root.join("policy.lock"))?;
        gate.lock()?;
        db.execute(
            "INSERT OR REPLACE INTO settings VALUES(1,?)",
            [serde_json::to_string(&s)?],
        )?;
        self.0.changed.notify_one();
        Ok(())
    }

    fn entries(&self) -> Result<Vec<Entry>> {
        if !self.db_path().try_exists()? {
            return Ok(Vec::new());
        }
        let db = self.db()?;
        let mut query = db.prepare("SELECT data FROM tasks")?;
        let rows = query.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    fn get(&self, id: &str) -> Result<Entry> {
        let data: String =
            self.db()?
                .query_row("SELECT data FROM tasks WHERE id=?", [id], |row| row.get(0))?;
        Ok(serde_json::from_str(&data)?)
    }

    fn save(&self, e: &mut Entry) -> Result<()> {
        let prev = std::mem::replace(&mut e.revision, new_id());
        let count = self.db()?.execute(
            "UPDATE tasks SET data=? WHERE id=? AND json_extract(data,'$.revision')=?",
            params![serde_json::to_string(e)?, e.id, prev],
        )?;
        ensure!(count == 1, "Worktree changed. Refresh storage.");
        Ok(())
    }

    fn gate(&self, id: &str) -> Result<File> {
        ensure!(uuid::Uuid::parse_str(id).is_ok(), "Invalid managed ID");
        let file = lock_file(&self.0.root.join(format!("{id}.gate")))?;
        file.lock()?;
        Ok(file)
    }

    fn lease_file(&self, e: &Entry) -> Result<File> {
        lock_file(&self.0.root.join(format!("{}.lease", e.id)))
    }

    fn used(&self, e: &Entry) -> Result<i64> {
        Ok(e.created.max(
            self.lease_file(e)?
                .metadata()?
                .modified()?
                .duration_since(UNIX_EPOCH)?
                .as_millis() as i64,
        ))
    }

    fn activity(&self, e: &Entry, probe: bool) -> Result<Activity> {
        let observe = self.0.observe.get().context("Chat activity unavailable")?;
        observe(&e.path, probe)
    }

    pub(crate) async fn register(&self, repo: &Path, path: &Path, branch: &str, base: &str) {
        if !cfg!(unix) {
            return;
        }
        let (s, r, p, b, start) = (
            self.clone(),
            repo.to_owned(),
            path.to_owned(),
            branch.to_owned(),
            base.to_owned(),
        );
        match tokio::task::spawn_blocking(move || s.track(&r, &p, &b, &start)).await {
            Ok(Ok(())) => (),
            result => tracing::warn!(?result, "Worktree left unmanaged"),
        }
    }

    /// Always registers an ephemeral Navigator worker worktree so immediate
    /// reversible hibernation + recovery refs work even if global worktree
    /// storage management is turned off.
    pub(crate) async fn register_ephemeral(
        &self,
        repo: &Path,
        path: &Path,
        branch: &str,
        base: &str,
    ) -> Result<String, EngineError> {
        let (s, r, p, b, start) = (
            self.clone(),
            repo.to_owned(),
            path.to_owned(),
            branch.to_owned(),
            base.to_owned(),
        );
        tokio::task::spawn_blocking(move || s.track_force(&r, &p, &b, &start, true))
            .await
            .map_err(|e| EngineError::Other(e.to_string()))?
            .map_err(error)
    }

    /// Immediately hibernates a landed or discarded Navigator worker worktree,
    /// recording a Git recovery ref before removing the checkout directory.
    /// Matches only the exact managed worktree root (never enclosing ancestors)
    /// and never force-deletes dirty checkouts (even when `allow_unmerged` is true).
    #[allow(dead_code)]
    pub(crate) async fn hibernate_ephemeral(
        &self,
        path: &Path,
        allow_unmerged: bool,
    ) -> Result<bool, EngineError> {
        self.hibernate_ephemeral_with_prune(path, allow_unmerged, false)
            .await
    }

    pub(crate) async fn hibernate_ephemeral_with_prune(
        &self,
        path: &Path,
        allow_unmerged: bool,
        force_prune_branch: bool,
    ) -> Result<bool, EngineError> {
        if !self.db_path().exists() {
            return Ok(false);
        }
        let (s, p) = (self.clone(), path.to_owned());
        tokio::task::spawn_blocking(move || {
            s.hibernate_ephemeral_sync_with_prune(&p, allow_unmerged, force_prune_branch)
        })
        .await
        .map_err(|e| EngineError::Other(e.to_string()))?
        .map_err(error)
    }

    /// Reclaims a freshly provisioned, clean, unmerged-free managed worktree by
    /// its exact worktree ID (e.g. after dispatch/guardrail rejection). Never
    /// infers ownership from an ancestor path and never force-deletes dirty worktrees.
    pub(crate) async fn reclaim_ephemeral_by_id(
        &self,
        id: &str,
        expected_path: Option<&Path>,
    ) -> Result<bool, EngineError> {
        if !self.db_path().exists() {
            return Ok(false);
        }
        let (s, id, expected) = (
            self.clone(),
            id.to_owned(),
            expected_path.map(Path::to_owned),
        );
        tokio::task::spawn_blocking(move || {
            s.reclaim_ephemeral_by_id_sync(&id, expected.as_deref())
        })
        .await
        .map_err(|e| EngineError::Other(e.to_string()))?
        .map_err(error)
    }

    /// Restores a previously hibernated Navigator worker worktree from its recovery ref.
    pub(crate) async fn restore_ephemeral(&self, path: &Path) -> Result<PathBuf, EngineError> {
        let (s, p) = (self.clone(), path.to_owned());
        tokio::task::spawn_blocking(move || s.restore_ephemeral_sync(&p))
            .await
            .map_err(|e| EngineError::Other(e.to_string()))?
            .map_err(error)
    }

    fn track(&self, repo: &Path, path: &Path, branch: &str, base: &str) -> Result<()> {
        if !self.settings()?.enabled {
            return Ok(());
        }
        self.track_force(repo, path, branch, base, false)
            .map(|_| ())
    }

    fn mark_ephemeral(&self, id: &str) -> Result<()> {
        let _gate = self.gate(id)?;
        let mut e = self.get(id)?;
        if !e.ephemeral {
            e.ephemeral = true;
            self.save(&mut e)?;
        }
        Ok(())
    }

    fn track_force(
        &self,
        repo: &Path,
        path: &Path,
        branch: &str,
        base: &str,
        ephemeral: bool,
    ) -> Result<String> {
        if let Some(existing_id) = self.find_exact(path)? {
            if ephemeral {
                self.mark_ephemeral(&existing_id)?;
            }
            return Ok(existing_id);
        }
        let mut e = Entry::created(repo, path, branch, base, self.owner())?;
        e.ephemeral = ephemeral;
        private_dir(&self.0.root)?;
        let inserted = {
            let _lock = self.gate(&e.id)?;
            self.lease_file(&e)?;
            let path_str = e.path.to_str().context("Invalid worktree path")?;
            self.db()?.execute(
                "INSERT OR IGNORE INTO tasks VALUES(?,?,?)",
                params![e.id, path_str, serde_json::to_string(&e)?],
            )?
        };
        if inserted == 0 {
            if let Some(existing_id) = self.find_exact(&e.path)? {
                if ephemeral {
                    self.mark_ephemeral(&existing_id)?;
                }
                return Ok(existing_id);
            }
            bail!("Worktree path already registered but existing ID could not be resolved");
        }
        Ok(e.id)
    }

    pub(crate) fn renamed(&self, path: &Path, old: &str, new: &str) -> Result<()> {
        if let Some(id) = self.find(path)? {
            let _gate = self.gate(&id)?;
            let mut e = self.get(&id)?;
            if e.branch == old && e.phase == Phase::Ready {
                e.branch = new.to_owned();
                self.save(&mut e)?;
            }
            return Ok(());
        }
        if let Some(slot_id) = self.find_slot(path)? {
            let _gate = self.gate(&slot_id)?;
            let mut slot = self.get_slot(&slot_id)?;
            if slot.active_branch.as_deref() == Some(old)
                && matches!(
                    slot.phase,
                    pool::SlotPhase::Leased | pool::SlotPhase::PendingRelease
                )
            {
                slot.active_branch = Some(new.to_owned());
                self.save_slot(&mut slot)?;
            }
        }
        Ok(())
    }

    /// Matches only the exact managed worktree root path (raw or canonicalized),
    /// never an enclosing ancestor worktree.
    fn find_exact(&self, path: &Path) -> Result<Option<String>> {
        if !self.db_path().try_exists()? {
            return Ok(None);
        }
        let mut candidates = vec![path.to_path_buf()];
        if let Ok(canonical) = path.canonicalize()
            && canonical != path
        {
            candidates.push(canonical);
        }
        Ok(self
            .db()?
            .query_row(
                "SELECT id FROM tasks WHERE path IN (SELECT value FROM json_each(?)) LIMIT 1",
                [serde_json::to_string(&candidates)?],
                |row| row.get(0),
            )
            .optional()?)
    }

    // Query indexed paths rather than decoding every checkout for every file
    // read. A sleeping checkout can be below a symlinked worktree root.
    fn find(&self, path: &Path) -> Result<Option<String>> {
        if !self.db_path().try_exists()? {
            return Ok(None);
        }
        let mut candidates: Vec<_> = path.ancestors().map(Path::to_owned).collect();
        if let Some((ancestor, canonical)) = path
            .ancestors()
            .find_map(|dir| dir.canonicalize().ok().map(|p| (dir, p)))
        {
            let remaining = path.strip_prefix(ancestor)?;
            let full = if remaining.as_os_str().is_empty() {
                canonical
            } else {
                canonical.join(remaining)
            };
            candidates.extend(full.ancestors().map(Path::to_owned));
        }
        // The staging path is not a second workspace. Access must resolve
        // the original path and wake the checkout before an editor can open.
        for part in &candidates {
            if let Some(id) = part
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|s| s.strip_prefix(".cielon-sleep-"))
                && uuid::Uuid::parse_str(id).is_ok()
                && let Ok(entry) = self.get(id)
                && entry.stage_dir() == *part
            {
                bail!("Restore the archived worktree before opening it")
            }
        }
        Ok(self
            .db()?
            .query_row(
                "SELECT id FROM tasks WHERE path IN (SELECT value FROM json_each(?))
                ORDER BY length(path) DESC LIMIT 1",
                [serde_json::to_string(&candidates)?],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub(crate) fn reserved(&self, path: &Path) -> Result<bool, EngineError> {
        Ok(self.find(path).map_err(error)?.is_some()
            || self.find_slot(path).map_err(error)?.is_some())
    }

    pub(crate) fn managed_id_for(&self, path: &Path) -> Result<Option<String>, EngineError> {
        if let Some(id) = self.find(path).map_err(error)? {
            return Ok(Some(id));
        }
        self.find_slot(path).map_err(error)
    }

    pub(crate) fn launch(&self, cwd: &str, build: bool) -> Result<Launch, EngineError> {
        self.acquire(Path::new(cwd), build).map_err(error)
    }

    pub(crate) async fn for_path(&self, path: &Path, build: bool) -> Result<Launch, EngineError> {
        if !self.db_path().exists() {
            return Ok(Launch::default());
        }
        let (s, p) = (self.clone(), path.to_owned());
        tokio::task::spawn_blocking(move || s.acquire(&p, build))
            .await
            .map_err(|e| EngineError::Other(e.to_string()))?
            .map_err(error)
    }

    fn acquire(&self, cwd: &Path, build: bool) -> Result<Launch> {
        let Some(id) = self.find(cwd)? else {
            if let Some(slot_id) = self.find_slot(cwd)? {
                return self.acquire_slot(&slot_id, cwd, build);
            }
            return Ok(Launch::default());
        };
        let _gate = self.gate(&id)?;
        let mut e = self.get(&id)?;
        let file = self.lease_file(&e)?;
        let own = e.owner == self.owner();
        if e.phase != Phase::Ready {
            ensure!(own, "Restore the checkout in its original profile");
            file.try_lock().context("Worktree is in use")?;
            self.wake(&mut e)?;
            file.unlock()?;
        }
        ensure!(
            file_id(&e.path)? == e.identity,
            "Managed checkout moved or replaced. Review before reopening."
        );
        let resolved = cwd
            .canonicalize()
            .context("Checkout subdirectory unavailable")?;
        ensure!(
            resolved.starts_with(&e.path),
            "Checkout subdirectory moved outside the worktree"
        );
        file.lock_shared()?;
        file.set_modified(SystemTime::now())?;
        let mut launch = Launch {
            lease: Some(Arc::new(Lease {
                file,
                storage: self.clone(),
            })),
            env: Default::default(),
        };
        if !own && !e.foreign_use {
            e.foreign_use = true;
            self.save(&mut e)?;
        }
        if own && build {
            let settings = self.settings()?;
            if settings.enabled || e.ephemeral {
                if let Err(err) = self.build_env(&mut e, &resolved, &settings, &mut launch.env) {
                    tracing::warn!(%err, "Leaving build paths unchanged");
                }
            }
        }
        Ok(launch)
    }

    fn allocation(&self, e: &Entry, gen_id: u64) -> PathBuf {
        self.0
            .root
            .join("builds")
            .join(format!("{}-{gen_id}", e.id))
    }

    fn build_env(
        &self,
        e: &mut Entry,
        cwd: &Path,
        settings: &Settings,
        env: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        ensure!(file_id(&e.path)? == e.identity, "Worktree identity changed");
        let info = cargo_config_info(cwd)?;
        if info.has_include {
            return Ok(());
        }
        if std::env::var_os("CARGO_BUILD_BUILD_DIR").is_none() && !info.has_build_dir {
            let path = self.allocation(e, e.generation);
            private_dir(&self.0.root.join("builds"))?;
            if let Some(expected) = &e.allocation {
                ensure!(&file_id(&path)? == expected, "Build directory changed");
            } else {
                // Creation must be exclusive. A pre-existing directory, including
                // one that races this operation, cannot become disposable.
                let mut builder = fs::DirBuilder::new();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    builder.mode(0o700);
                }
                builder.create(&path)?;
                e.allocation = Some(file_id(&path)?);
                self.save(e)?;
            }
            // Cargo resolves the token at invocation, even after a shell changes
            // directory or uses --manifest-path. Leave final artifacts in target/.
            env.insert(
                "CARGO_BUILD_BUILD_DIR".into(),
                path.join("{workspace-path-hash}")
                    .to_str()
                    .context("Invalid cache path")?
                    .into(),
            );
        }
        if !info.has_wrapper
            && (settings.compiler_cache || e.ephemeral)
            && let Err(err) = self.compiler_env(e, info.has_incremental, env)
        {
            tracing::warn!(%err, "Leaving compiler cache unchanged");
        }
        Ok(())
    }
}

#[derive(Default)]
struct CargoConfigInfo {
    has_include: bool,
    has_build_dir: bool,
    has_wrapper: bool,
    has_incremental: bool,
}

fn cargo_config_info(cwd: &Path) -> Result<CargoConfigInfo> {
    let mut configs: Vec<_> = cwd.ancestors().map(|p| p.join(".cargo")).collect();
    configs.push(
        std::env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| crate::repos::home_dir().join(".cargo")),
    );
    let mut info = CargoConfigInfo::default();
    for dir in configs {
        for name in ["config", "config.toml"] {
            let p = dir.join(name);
            if p.try_exists()? {
                let metadata = p.symlink_metadata()?;
                ensure!(
                    metadata.is_file() && metadata.len() <= 1_048_576,
                    "Unsupported Cargo configuration"
                );
                let config = fs::read_to_string(p)?.parse::<toml::Value>()?;
                if config.get("include").is_some() {
                    info.has_include = true;
                    return Ok(info);
                }
                if let Some(build) = config.get("build") {
                    if build.get("build-dir").is_some() {
                        info.has_build_dir = true;
                    }
                    info.has_wrapper |= build.get("rustc-wrapper").is_some()
                        || build.get("rustc-workspace-wrapper").is_some();
                    info.has_incremental |= build.get("incremental").is_some();
                }
                if let Some(env_tbl) = config.get("env") {
                    info.has_incremental |= env_tbl.get("CARGO_INCREMENTAL").is_some();
                }
            }
        }
    }
    Ok(info)
}
