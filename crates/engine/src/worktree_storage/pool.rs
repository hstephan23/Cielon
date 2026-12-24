//! Bounded per-repo warm Worktree Slot Pool.
//!
//! Slots live under `<worktrees_root>/<repo_name>/.slots/slot-<index>` and keep
//! warm in-slot caches (`target/`, `node_modules/`, etc.) and persistent
//! per-slot `CARGO_BUILD_BUILD_DIR` allocations across sequential tasks.
//! Releasing a slot records a `Phase::Sleeping` history `Entry` + recovery ref
//! under a distinct virtual path so prior chats can restore cleanly without
//! colliding with subsequent tasks reusing the slot.
use super::*;
use std::collections::BTreeSet;
use std::path::Component;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum SlotPhase {
    Available,
    Leased,
    PendingRelease,
    Releasing,
    Quarantined,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Slot {
    pub(super) id: String,
    pub(super) slot_index: u32,
    pub(super) owner: String,
    pub(super) path: PathBuf,
    pub(super) repo: PathBuf,
    pub(super) common: PathBuf,
    pub(super) admin: PathBuf,
    pub(super) identity: String,
    pub(super) common_identity: String,
    pub(super) phase: SlotPhase,
    pub(super) active_branch: Option<String>,
    pub(super) active_base: Option<String>,
    pub(super) active_task_name: Option<String>,
    #[serde(default)]
    pub(super) pending_allow_unmerged: bool,
    #[serde(default)]
    pub(super) pending_require_merged: bool,
    #[serde(default)]
    pub(super) pending_force_prune_branch: bool,
    pub(super) quarantine_reason: Option<String>,
    pub(super) created: i64,
    pub(super) last_used: i64,
    pub(super) generation: u64,
    pub(super) allocation: Option<String>,
    pub(super) disposing: Option<(u64, String)>,
    pub(super) revision: String,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(crate) struct AcquiredSlot {
    pub(crate) slot_id: String,
    pub(crate) path: PathBuf,
    pub(crate) branch: String,
    pub(crate) name: String,
    pub(crate) slot_index: u32,
    pub(crate) reused: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(crate) struct ReleasedSlot {
    pub(crate) released: bool,
    pub(crate) deferred: bool,
    pub(crate) sleeping_path: Option<PathBuf>,
    pub(crate) sleeping_entry_id: Option<String>,
    pub(crate) head_commit: Option<String>,
    pub(crate) branch_pruned: bool,
    pub(crate) quarantine_reason: Option<String>,
}

impl ReleasedSlot {
    fn not_released(quarantine_reason: Option<String>) -> Self {
        Self {
            released: false,
            deferred: false,
            sleeping_path: None,
            sleeping_entry_id: None,
            head_commit: None,
            branch_pruned: false,
            quarantine_reason,
        }
    }

    fn deferred() -> Self {
        Self {
            released: false,
            deferred: true,
            sleeping_path: None,
            sleeping_entry_id: None,
            head_commit: None,
            branch_pruned: false,
            quarantine_reason: None,
        }
    }

    fn already_available() -> Self {
        Self {
            released: true,
            deferred: false,
            sleeping_path: None,
            sleeping_entry_id: None,
            head_commit: None,
            branch_pruned: false,
            quarantine_reason: None,
        }
    }
}

fn sanitize_virtual_name(logical_name: Option<&str>, fallback_id: &str) -> String {
    if let Some(raw) = logical_name {
        let trimmed = raw.trim();
        let mut comps = Path::new(trimmed).components();
        if let (Some(Component::Normal(single)), None) = (comps.next(), comps.next())
            && let Some(s) = single.to_str()
            && !s.is_empty()
            && s != ".slots"
            && !s.starts_with(".cielon-sleep-")
        {
            return s.to_owned();
        }
    }
    format!("slot-task-{}", &fallback_id[..8.min(fallback_id.len())])
}

fn verify_cache_prefix_dir(root: &Path, rel_dir: &Path) -> Result<()> {
    #[cfg(unix)]
    let root_dev = {
        use std::os::unix::fs::MetadataExt;
        root.metadata()?.dev()
    };
    let mut cur = root.to_path_buf();
    for comp in rel_dir.components() {
        cur.push(comp);
        let meta = fs::symlink_metadata(&cur)?;
        ensure!(
            !meta.file_type().is_symlink() && meta.is_dir(),
            "Symlink or non-directory in disposable cache path"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                meta.dev() == root_dev,
                "Filesystem boundary in disposable cache path"
            );
        }
    }
    let canonical = cur.canonicalize()?;
    ensure!(
        canonical.starts_with(root) && canonical == cur,
        "Disposable cache path escaped worktree"
    );
    Ok(())
}

impl Slot {
    pub(super) fn check_repo(&self) -> Result<()> {
        ensure!(
            self.repo.canonicalize()? == self.repo
                && checkout::common(&self.repo)? == self.common
                && file_id(&self.common)? == self.common_identity,
            "Repository changed"
        );
        Ok(())
    }

    pub(super) fn verify_structure(&self) -> Result<()> {
        self.check_repo()?;
        ensure!(
            file_id(&self.path)? == self.identity
                && self.path.join(".git").symlink_metadata()?.is_file()
                && self.admin.parent() == Some(self.common.join("worktrees").as_path())
                && checkout::admin(&self.path)? == self.admin
                && checkout::common(&self.path)? == self.common
                && Path::new(&checkout::git(
                    &self.path,
                    &["rev-parse", "--show-toplevel"]
                )?)
                .canonicalize()?
                    == self.path,
            "Worktree slot identity changed"
        );
        ensure!(
            Path::new(fs::read_to_string(self.admin.join("gitdir"))?.trim_end()).canonicalize()?
                == self.path.join(".git"),
            "Worktree slot registration changed"
        );
        ensure!(
            !self.admin.join("locked").try_exists()?,
            "Git worktree slot is locked"
        );
        checkout::check_in_progress_git_files(&self.admin)?;
        Ok(())
    }

    /// Verifies slot identity, registration, clean index, zero tracked edits,
    /// zero non-ignored untracked files, and zero non-allowlisted ignored files.
    /// Allowlisted `DISPOSABLE_CACHE_DIRS` remain intact in place.
    fn verify_clean_allowing_caches(&self, expected_branch: Option<&str>) -> Result<()> {
        self.verify_structure()?;
        if let Some(branch) = expected_branch {
            ensure!(
                checkout::git(&self.path, &["symbolic-ref", "HEAD"])?
                    == format!("refs/heads/{branch}"),
                "Branch changed externally"
            );
        }
        let _tracked = checkout::verify_clean_index(&self.path)?;
        let status = checkout::git(
            &self.path,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignored=matching",
                "--ignore-submodules=none",
            ],
        )?;
        let mut verified_prefixes = BTreeSet::new();
        for entry in status.split_terminator('\0') {
            let Some(rel) = entry.strip_prefix("!! ") else {
                bail!("Modified or untracked files: {entry}");
            };
            let Some(prefix) = checkout::disposable_cache_prefix(rel) else {
                bail!("Ignored non-cache file present: {rel}");
            };
            if verified_prefixes.insert(prefix.clone()) {
                verify_cache_prefix_dir(&self.path, &prefix)?;
            }
        }
        Ok(())
    }
}

impl Storage {
    pub(super) fn slots(&self) -> Result<Vec<Slot>> {
        if !self.db_path().try_exists()? {
            return Ok(Vec::new());
        }
        let db = self.db()?;
        let mut query = db.prepare("SELECT data FROM slots")?;
        let rows = query.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    pub(super) fn get_slot(&self, id: &str) -> Result<Slot> {
        let data: String =
            self.db()?
                .query_row("SELECT data FROM slots WHERE id=?", [id], |row| row.get(0))?;
        Ok(serde_json::from_str(&data)?)
    }

    pub(super) fn save_slot(&self, slot: &mut Slot) -> Result<()> {
        let prev = std::mem::replace(&mut slot.revision, new_id());
        let count = self.db()?.execute(
            "UPDATE slots SET data=? WHERE id=? AND json_extract(data,'$.revision')=?",
            params![serde_json::to_string(slot)?, slot.id, prev],
        )?;
        ensure!(count == 1, "Worktree slot changed. Refresh storage.");
        Ok(())
    }

    #[allow(dead_code)]
    fn pool_lock(&self, common_dir: &Path) -> Result<File> {
        private_dir(&self.0.root)?;
        let lock = lock_file(&self.0.root.join(format!("{}.pool-lock", key(common_dir))))?;
        lock.lock()?;
        Ok(lock)
    }

    pub(super) fn slot_lease_file(&self, slot: &Slot) -> Result<File> {
        lock_file(&self.0.root.join(format!("{}.lease", slot.id)))
    }

    pub(super) fn slot_disposal_lock(&self, slot: &Slot) -> Result<File> {
        lock_file(&self.0.root.join(format!("{}.disposal", slot.id)))
    }

    pub(super) fn slot_allocation(&self, slot: &Slot, gen_id: u64) -> PathBuf {
        self.0
            .root
            .join("builds")
            .join(format!("slot-{}-{gen_id}", slot.id))
    }

    pub(super) fn slot_trash(&self, slot: &Slot, gen_id: u64) -> PathBuf {
        self.0
            .root
            .join("builds")
            .join(format!(".discard-slot-{}-{gen_id}", slot.id))
    }

    pub(super) fn slot_used(&self, slot: &Slot) -> Result<i64> {
        let lease_mtime = self
            .slot_lease_file(slot)?
            .metadata()?
            .modified()?
            .duration_since(UNIX_EPOCH)?
            .as_millis() as i64;
        Ok(slot.created.max(slot.last_used).max(lease_mtime))
    }

    #[allow(dead_code)]
    pub(super) fn find_slot_exact(&self, path: &Path) -> Result<Option<String>> {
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
                "SELECT id FROM slots WHERE path IN (SELECT value FROM json_each(?)) LIMIT 1",
                [serde_json::to_string(&candidates)?],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub(super) fn find_slot(&self, path: &Path) -> Result<Option<String>> {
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
        Ok(self
            .db()?
            .query_row(
                "SELECT id FROM slots WHERE path IN (SELECT value FROM json_each(?))
                ORDER BY length(path) DESC LIMIT 1",
                [serde_json::to_string(&candidates)?],
                |row| row.get(0),
            )
            .optional()?)
    }

    #[allow(dead_code)]
    pub(crate) fn is_pool_slot(&self, path: &Path) -> Result<bool, EngineError> {
        self.find_slot(path).map(|id| id.is_some()).map_err(error)
    }

    pub(super) fn acquire_slot(&self, slot_id: &str, cwd: &Path, build: bool) -> Result<Launch> {
        let _gate = self.gate(slot_id)?;
        let mut slot = self.get_slot(slot_id)?;
        let file = self.slot_lease_file(&slot)?;
        let own = slot.owner == self.owner();
        if slot.phase == SlotPhase::Releasing {
            ensure!(own, "Worktree slot release pending in its original profile");
            file.try_lock().context("Worktree slot is in use")?;
            let _repo = self.repo_lock_common(&slot.common)?;
            self.reconcile_slot_locked(&mut slot)?;
            drop(_repo);
            file.unlock()?;
        }
        ensure!(
            file_id(&slot.path)? == slot.identity,
            "Managed worktree slot moved or replaced. Review before reopening."
        );
        let resolved = cwd
            .canonicalize()
            .context("Worktree slot subdirectory unavailable")?;
        ensure!(
            resolved.starts_with(&slot.path),
            "Worktree slot subdirectory moved outside the slot"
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
        if own && build {
            if let Err(err) = self.slot_build_env(&mut slot, &resolved, &mut launch.env) {
                tracing::warn!(%err, "Leaving slot build paths unchanged");
            }
        }
        Ok(launch)
    }

    fn slot_build_env(
        &self,
        slot: &mut Slot,
        cwd: &Path,
        env: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        ensure!(
            file_id(&slot.path)? == slot.identity,
            "Worktree slot identity changed"
        );
        let info = cargo_config_info(cwd)?;
        if info.has_include {
            return Ok(());
        }
        if std::env::var_os("CARGO_BUILD_BUILD_DIR").is_none() && !info.has_build_dir {
            let path = self.slot_allocation(slot, slot.generation);
            private_dir(&self.0.root.join("builds"))?;
            if let Some(expected) = &slot.allocation {
                ensure!(&file_id(&path)? == expected, "Slot build directory changed");
            } else {
                let mut builder = fs::DirBuilder::new();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    builder.mode(0o700);
                }
                builder.create(&path)?;
                slot.allocation = Some(file_id(&path)?);
                self.save_slot(slot)?;
            }
            env.insert(
                "CARGO_BUILD_BUILD_DIR".into(),
                path.join("{workspace-path-hash}")
                    .to_str()
                    .context("Invalid slot cache path")?
                    .into(),
            );
        }
        if !info.has_wrapper
            && let Err(err) =
                self.compiler_env_for(&slot.common, &slot.owner, true, info.has_incremental, env)
        {
            tracing::warn!(%err, "Leaving slot compiler cache unchanged");
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub(crate) async fn acquire_pool_slot(
        &self,
        repo: &Path,
        worktrees_root: &Path,
        base_ref: &str,
        branch_name: &str,
        logical_name: &str,
    ) -> Result<Option<AcquiredSlot>, EngineError> {
        if !cfg!(unix) {
            return Ok(None);
        }
        let (s, r, root, base, branch, name) = (
            self.clone(),
            repo.to_owned(),
            worktrees_root.to_owned(),
            base_ref.to_owned(),
            branch_name.to_owned(),
            logical_name.to_owned(),
        );
        tokio::task::spawn_blocking(move || {
            s.acquire_pool_slot_sync(&r, &root, &base, &branch, &name)
        })
        .await
        .map_err(|e| EngineError::Other(e.to_string()))?
        .map_err(error)
    }

    #[allow(dead_code)]
    pub(crate) async fn release_pool_slot(
        &self,
        path: &Path,
        allow_unmerged: bool,
        require_merged: bool,
    ) -> Result<Option<ReleasedSlot>, EngineError> {
        self.release_pool_slot_with_prune(path, allow_unmerged, require_merged, false)
            .await
    }

    #[allow(dead_code)]
    pub(crate) async fn release_pool_slot_with_prune(
        &self,
        path: &Path,
        allow_unmerged: bool,
        require_merged: bool,
        force_prune_branch: bool,
    ) -> Result<Option<ReleasedSlot>, EngineError> {
        if !self.db_path().exists() {
            return Ok(None);
        }
        let (s, p) = (self.clone(), path.to_owned());
        tokio::task::spawn_blocking(move || {
            s.release_pool_slot_sync(&p, allow_unmerged, require_merged, force_prune_branch)
        })
        .await
        .map_err(|e| EngineError::Other(e.to_string()))?
        .map_err(error)
    }

    #[allow(dead_code)]
    pub(crate) async fn reclaim_pool_slot_by_id(
        &self,
        slot_id: &str,
        expected_path: Option<&Path>,
    ) -> Result<Option<ReleasedSlot>, EngineError> {
        if !self.db_path().exists() {
            return Ok(None);
        }
        let (s, id, expected) = (
            self.clone(),
            slot_id.to_owned(),
            expected_path.map(Path::to_owned),
        );
        tokio::task::spawn_blocking(move || {
            s.release_slot_by_id_sync(&id, expected.as_deref(), false, true, true, false)
        })
        .await
        .map_err(|e| EngineError::Other(e.to_string()))?
        .map_err(error)
    }

    #[allow(dead_code)]
    fn acquire_pool_slot_sync(
        &self,
        repo: &Path,
        worktrees_root: &Path,
        base_ref: &str,
        branch_name: &str,
        logical_name: &str,
    ) -> Result<Option<AcquiredSlot>> {
        let settings = self.settings()?;
        if !settings.pool_enabled {
            return Ok(None);
        }
        ensure!(
            !branch_name.is_empty() && !branch_name.starts_with('-'),
            "Invalid branch name"
        );
        ensure!(
            !base_ref.is_empty() && !base_ref.starts_with('-'),
            "Invalid base ref"
        );

        let common_dir = checkout::common(repo)?;
        let common_id = file_id(&common_dir)?;
        let listing = checkout::git(repo, &["worktree", "list", "--porcelain", "-z"])?;
        let main = listing
            .split('\0')
            .next()
            .and_then(|s| s.strip_prefix("worktree "))
            .context("Missing main checkout")?;
        let repo_root = Path::new(main).canonicalize()?;

        checkout::git(&repo_root, &["check-ref-format", "--branch", branch_name])
            .with_context(|| format!("Invalid branch name '{branch_name}'"))?;
        let base_commit = checkout::hex_head(&repo_root, base_ref)
            .with_context(|| format!("Invalid base ref '{base_ref}'"))?;
        let resolved_base = checkout::git(
            &repo_root,
            &[
                "rev-parse",
                "--symbolic-full-name",
                "--verify",
                "--end-of-options",
                base_ref,
            ],
        )
        .unwrap_or_default();
        let active_base = if resolved_base.is_empty() {
            Some(base_commit.clone())
        } else {
            Some(resolved_base)
        };

        // Serialize pool slot selection and allocation per repository without
        // inverting the gate -> lease -> repo_lock hierarchy.
        let _pool_guard = self.pool_lock(&common_dir)?;

        // Reconcile any interrupted Releasing slots owned by this profile for this repo.
        for slot in self.slots()? {
            if slot.owner == self.owner()
                && slot.common == common_dir
                && slot.phase == SlotPhase::Releasing
            {
                let _ = self.reconcile_slot_by_id(&slot.id);
            }
        }

        let all_slots = self.slots()?;
        let own_slots: Vec<Slot> = all_slots
            .iter()
            .filter(|s| s.owner == self.owner() && s.common == common_dir)
            .cloned()
            .collect();

        // Count slots currently busy or quarantined; never exceed `pool_size`.
        let mut non_available = own_slots
            .iter()
            .filter(|s| s.phase != SlotPhase::Available)
            .count();
        if non_available >= settings.pool_size as usize {
            return Ok(None);
        }

        // Prefer Available slots in MRU order (most recently used first, slot-1 on ties)
        // so hot caches stay concentrated in the lowest active slots while higher slots
        // age out and get trimmed.
        let mut available: Vec<(i64, Slot)> = own_slots
            .iter()
            .filter(|s| s.phase == SlotPhase::Available)
            .map(|s| (self.slot_used(s).unwrap_or(s.last_used), s.clone()))
            .collect();
        available.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.slot_index.cmp(&b.1.slot_index)));

        for (_, candidate) in available {
            if non_available >= settings.pool_size as usize {
                return Ok(None);
            }
            let _gate = self.gate(&candidate.id)?;
            let mut slot = self.get_slot(&candidate.id)?;
            if slot.phase != SlotPhase::Available {
                continue;
            }
            let lease = self.slot_lease_file(&slot)?;
            if lease.try_lock().is_err() {
                continue;
            }
            let _repo = self.repo_lock_common(&slot.common)?;
            if let Err(err) = slot.verify_clean_allowing_caches(None) {
                slot.phase = SlotPhase::Quarantined;
                slot.quarantine_reason = Some(format!("{err:#}"));
                slot.pending_allow_unmerged = false;
                slot.pending_require_merged = false;
                slot.pending_force_prune_branch = false;
                self.save_slot(&mut slot)?;
                non_available += 1;
                continue;
            }

            // Switch branch on the warm slot without deleting disposable caches.
            // Use `-b` (never `-B`) so an existing branch is never silently force-reset.
            checkout::git(&slot.path, &["checkout", "-b", branch_name, &base_commit])?;
            let now = now_ms();
            slot.phase = SlotPhase::Leased;
            slot.active_branch = Some(branch_name.to_owned());
            slot.active_base = active_base.clone();
            slot.active_task_name = Some(logical_name.to_owned());
            slot.pending_allow_unmerged = false;
            slot.pending_require_merged = false;
            slot.pending_force_prune_branch = false;
            slot.quarantine_reason = None;
            slot.last_used = now;
            self.save_slot(&mut slot)?;
            let _ = lease.set_modified(SystemTime::now());
            return Ok(Some(AcquiredSlot {
                slot_id: slot.id,
                path: slot.path,
                branch: branch_name.to_owned(),
                name: logical_name.to_owned(),
                slot_index: slot.slot_index,
                reused: true,
            }));
        }

        // No Available slot could be reused. Provision a fresh slot if under pool_size.
        let all_slots = self.slots()?;
        let own_slots: Vec<&Slot> = all_slots
            .iter()
            .filter(|s| s.owner == self.owner() && s.common == common_dir)
            .collect();
        if own_slots.len() >= settings.pool_size as usize {
            return Ok(None);
        }

        let repo_name = repo_root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "repo".to_string());
        let slots_dir = worktrees_root.join(&repo_name).join(".slots");
        // Validate before creating any directories that `.slots` is not inside the repo.
        if let Some((ancestor, canonical)) = slots_dir
            .ancestors()
            .find_map(|dir| dir.canonicalize().ok().map(|p| (dir, p)))
        {
            let remaining = slots_dir.strip_prefix(ancestor)?;
            let projected = if remaining.as_os_str().is_empty() {
                canonical
            } else {
                canonical.join(remaining)
            };
            ensure!(
                !projected.starts_with(&repo_root) && !repo_root.starts_with(&projected),
                "Worktree pool directory cannot be inside the repository"
            );
        }
        fs::create_dir_all(&slots_dir)?;
        let canonical_slots_dir = slots_dir.canonicalize()?;
        ensure!(
            !canonical_slots_dir.starts_with(&repo_root)
                && !repo_root.starts_with(&canonical_slots_dir),
            "Worktree pool directory cannot be inside the repository"
        );

        let own_indices: BTreeSet<u32> = own_slots.iter().map(|s| s.slot_index).collect();
        let all_paths: BTreeSet<PathBuf> = all_slots.iter().map(|s| s.path.clone()).collect();
        let mut chosen = None;
        for idx in 1..=settings.pool_size {
            if own_indices.contains(&idx) {
                continue;
            }
            let candidate_path = canonical_slots_dir.join(format!("slot-{idx}"));
            if !all_paths.contains(&candidate_path) && !candidate_path.try_exists()? {
                chosen = Some((idx, candidate_path));
                break;
            }
        }
        let Some((slot_index, slot_path)) = chosen else {
            return Ok(None);
        };

        let slot_id = new_id();
        private_dir(&self.0.root)?;
        let _gate = self.gate(&slot_id)?;
        let _repo = self.repo_lock_common(&common_dir)?;
        ensure!(!slot_path.try_exists()?, "Slot path already exists");
        checkout::git(
            &repo_root,
            &[
                "worktree",
                "add",
                "-b",
                branch_name,
                "--",
                checkout::text(&slot_path)?,
                &base_commit,
            ],
        )?;

        let persist_result = (|| -> Result<Slot> {
            let canonical_path = slot_path.canonicalize()?;
            ensure!(
                repo_root != canonical_path
                    && !canonical_path.starts_with(&repo_root)
                    && !repo_root.starts_with(&canonical_path),
                "Expected a separate linked checkout for pool slot"
            );
            let now = now_ms();
            let slot = Slot {
                id: slot_id.clone(),
                slot_index,
                owner: self.owner().to_owned(),
                path: canonical_path.clone(),
                repo: repo_root.clone(),
                common: common_dir.clone(),
                admin: checkout::admin(&canonical_path)?,
                identity: file_id(&canonical_path)?,
                common_identity: common_id,
                phase: SlotPhase::Leased,
                active_branch: Some(branch_name.to_owned()),
                active_base,
                active_task_name: Some(logical_name.to_owned()),
                pending_allow_unmerged: false,
                pending_require_merged: false,
                pending_force_prune_branch: false,
                quarantine_reason: None,
                created: now,
                last_used: now,
                generation: 0,
                allocation: None,
                disposing: None,
                revision: new_id(),
            };
            slot.verify_structure()?;
            self.slot_lease_file(&slot)?;
            let path_str = slot.path.to_str().context("Invalid slot path")?;
            self.db()?.execute(
                "INSERT INTO slots (id, path, data) VALUES (?, ?, ?)",
                params![slot.id, path_str, serde_json::to_string(&slot)?],
            )?;
            Ok(slot)
        })();

        let slot = match persist_result {
            Ok(slot) => slot,
            Err(err) => {
                let _ = checkout::git(
                    &repo_root,
                    &[
                        "worktree",
                        "remove",
                        "--",
                        checkout::text(&slot_path).unwrap_or(""),
                    ],
                );
                let _ = checkout::git(&repo_root, &["branch", "-d", "--", branch_name]);
                return Err(err);
            }
        };

        Ok(Some(AcquiredSlot {
            slot_id: slot.id,
            path: slot.path,
            branch: branch_name.to_owned(),
            name: logical_name.to_owned(),
            slot_index: slot.slot_index,
            reused: false,
        }))
    }

    #[allow(dead_code)]
    fn release_pool_slot_sync(
        &self,
        path: &Path,
        allow_unmerged: bool,
        require_merged: bool,
        force_prune_branch: bool,
    ) -> Result<Option<ReleasedSlot>> {
        let Some(slot_id) = self.find_slot_exact(path)? else {
            return Ok(None);
        };
        self.release_slot_by_id_sync(
            &slot_id,
            None,
            allow_unmerged,
            require_merged,
            false,
            force_prune_branch,
        )
    }

    pub(super) fn release_slot_by_id_sync(
        &self,
        slot_id: &str,
        expected_path: Option<&Path>,
        allow_unmerged: bool,
        require_merged: bool,
        skip_sleeping_if_at_base: bool,
        force_prune_branch: bool,
    ) -> Result<Option<ReleasedSlot>> {
        let _gate = self.gate(slot_id)?;
        let Ok(mut slot) = self.get_slot(slot_id) else {
            return Ok(None);
        };
        if let Some(expected) = expected_path {
            let matches = slot.path == expected
                || expected
                    .canonicalize()
                    .ok()
                    .is_some_and(|canonical| slot.path == canonical);
            if !matches {
                return Ok(None);
            }
        }
        if slot.owner != self.owner() {
            return Ok(Some(ReleasedSlot::not_released(None)));
        }
        if slot.phase == SlotPhase::Available {
            return Ok(Some(ReleasedSlot::already_available()));
        }
        if slot.phase == SlotPhase::Quarantined {
            return Ok(Some(ReleasedSlot::not_released(
                slot.quarantine_reason.clone(),
            )));
        }
        let lease = self.slot_lease_file(&slot)?;
        if lease.try_lock().is_err() {
            slot.phase = SlotPhase::PendingRelease;
            slot.pending_allow_unmerged = allow_unmerged;
            slot.pending_require_merged = require_merged;
            slot.pending_force_prune_branch = slot.pending_force_prune_branch || force_prune_branch;
            self.save_slot(&mut slot)?;
            return Ok(Some(ReleasedSlot::deferred()));
        }

        let _repo = self.repo_lock_common(&slot.common)?;
        if slot.phase == SlotPhase::Releasing {
            self.reconcile_slot_locked(&mut slot)?;
            return Ok(Some(if slot.phase == SlotPhase::Available {
                ReleasedSlot::already_available()
            } else {
                ReleasedSlot::not_released(slot.quarantine_reason.clone())
            }));
        }

        // Verify slot integrity & cleanliness while leaving allowlisted disposable caches warm.
        if let Err(err) = slot.verify_clean_allowing_caches(slot.active_branch.as_deref()) {
            let reason = format!("{err:#}");
            slot.phase = SlotPhase::Quarantined;
            slot.quarantine_reason = Some(reason.clone());
            slot.pending_allow_unmerged = false;
            slot.pending_require_merged = false;
            slot.pending_force_prune_branch = false;
            self.save_slot(&mut slot)?;
            return Ok(Some(ReleasedSlot::not_released(Some(reason))));
        }

        let head = checkout::hex_head(&slot.path, "HEAD")?;
        let active_branch = slot.active_branch.clone().unwrap_or_default();
        let active_base = slot.active_base.clone().unwrap_or_default();
        let active_base_is_ref =
            active_base.starts_with("refs/heads/") || active_base.starts_with("refs/remotes/");
        let is_merged = !active_base.is_empty()
            && active_base != format!("refs/heads/{active_branch}")
            && checkout::git(
                &slot.path,
                &["merge-base", "--is-ancestor", &head, &active_base],
            )
            .is_ok();

        if require_merged {
            ensure!(
                !active_base.is_empty(),
                "No integration branch for merged verification"
            );
            ensure!(
                checkout::git(&slot.path, &["rev-parse", "--is-shallow-repository"])? == "false",
                "Incomplete Git history"
            );
            ensure!(is_merged, "Branch is not merged into base");
        }
        let _ = allow_unmerged;

        // When reclaiming a freshly provisioned unused slot whose HEAD equals base,
        // skip polluting `tasks` with an empty sleeping entry.
        let at_base = !active_base.is_empty()
            && checkout::hex_head(&slot.repo, &active_base)
                .ok()
                .is_some_and(|base_head| base_head == head);
        let should_record_sleeping =
            !(skip_sleeping_if_at_base && at_base) && !active_branch.is_empty();

        let mut sleeping_entry: Option<Entry> = None;
        if should_record_sleeping {
            let entry = self.create_sleeping_entry_for_slot(
                &slot,
                &active_branch,
                if active_base_is_ref { &active_base } else { "" },
                &head,
            )?;
            sleeping_entry = Some(entry);
        }

        // Journal transition to Releasing before mutating git HEAD / local branch.
        let effective_force_prune = force_prune_branch || slot.pending_force_prune_branch;
        slot.phase = SlotPhase::Releasing;
        slot.pending_force_prune_branch = effective_force_prune;
        self.save_slot(&mut slot)?;

        let detach_commit = if !active_base.is_empty() {
            checkout::hex_head(&slot.repo, &active_base).unwrap_or_else(|_| head.clone())
        } else {
            head.clone()
        };
        checkout::git(&slot.path, &["checkout", "--detach", &detach_commit])?;

        let mut branch_pruned = false;
        if !active_branch.is_empty()
            && active_base != format!("refs/heads/{active_branch}")
        {
            let deleted = if is_merged && active_base_is_ref {
                checkout::git(&slot.repo, &["branch", "-d", "--", &active_branch]).is_ok()
            } else if effective_force_prune {
                checkout::git(&slot.repo, &["branch", "-D", "--", &active_branch]).is_ok()
            } else {
                false
            };
            if deleted {
                branch_pruned = true;
                if let Some(entry) = sleeping_entry.as_mut() {
                    entry.branch_pruned = true;
                    self.save(entry)?;
                }
            }
        }

        if let Some(entry) = sleeping_entry.as_ref()
            && let Some(rebind_slot) = self.0.rebind_slot.get()
        {
            let branch_opt = (!active_branch.is_empty()).then_some(active_branch.as_str());
            if let Err(err) = rebind_slot(
                &slot.path,
                &entry.path,
                branch_opt,
                Some(entry.id.as_str()),
            ) {
                tracing::warn!(
                    %err,
                    slot = %slot.id,
                    slot_path = %slot.path.display(),
                    sleeping_path = %entry.path.display(),
                    "Failed to rebind chat cwds after pool slot release"
                );
            }
        }

        slot.phase = SlotPhase::Available;
        slot.active_branch = None;
        slot.active_base = None;
        slot.active_task_name = None;
        slot.pending_allow_unmerged = false;
        slot.pending_require_merged = false;
        slot.pending_force_prune_branch = false;
        slot.quarantine_reason = None;
        slot.last_used = now_ms();
        self.save_slot(&mut slot)?;
        let _ = lease.set_modified(SystemTime::now());

        Ok(Some(ReleasedSlot {
            released: true,
            deferred: false,
            sleeping_path: sleeping_entry.as_ref().map(|e| e.path.clone()),
            sleeping_entry_id: sleeping_entry.as_ref().map(|e| e.id.clone()),
            head_commit: Some(head),
            branch_pruned,
            quarantine_reason: None,
        }))
    }

    fn create_sleeping_entry_for_slot(
        &self,
        slot: &Slot,
        branch: &str,
        base: &str,
        head: &str,
    ) -> Result<Entry> {
        let repo_worktrees_dir = slot
            .path
            .parent()
            .and_then(Path::parent)
            .context("Invalid slot directory layout")?;
        let entry_id = new_id();
        let base_name = sanitize_virtual_name(slot.active_task_name.as_deref(), &entry_id);
        let mut virtual_path = repo_worktrees_dir.join(&base_name);
        if self.find_exact(&virtual_path)?.is_some() || virtual_path.try_exists()? {
            virtual_path = repo_worktrees_dir.join(format!("{base_name}-{}", &entry_id[..8]));
        }

        // Write and verify the Git recovery ref BEFORE inserting the sleeping entry.
        let reference = format!("refs/cielon/sleep/{entry_id}");
        checkout::git(&slot.repo, &["update-ref", &reference, head])?;
        ensure!(
            checkout::hex_head(&slot.repo, &reference)? == head,
            "Recovery ref verification failed"
        );

        let now = now_ms();
        let entry = Entry {
            id: entry_id.clone(),
            owner: slot.owner.clone(),
            path: virtual_path,
            repo: slot.repo.clone(),
            common: slot.common.clone(),
            admin: slot
                .common
                .join("worktrees")
                .join(format!("sleeping-{entry_id}")),
            identity: String::new(),
            common_identity: slot.common_identity.clone(),
            branch: branch.to_owned(),
            base: base.to_owned(),
            head: head.to_owned(),
            pinned: false,
            created: now,
            archived: None,
            bindings: Default::default(),
            phase: Phase::Sleeping,
            staged: Some(now),
            generation: 0,
            allocation: None,
            disposing: None,
            revision: new_id(),
            foreign_use: false,
            ephemeral: true,
            pending_hibernate: None,
            branch_pruned: false,
        };
        self.lease_file(&entry)?;
        let path_str = entry.path.to_str().context("Invalid sleeping task path")?;
        self.db()?.execute(
            "INSERT INTO tasks (id, path, data) VALUES (?, ?, ?)",
            params![entry.id, path_str, serde_json::to_string(&entry)?],
        )?;
        Ok(entry)
    }

    pub(super) fn reconcile_slot_by_id(&self, slot_id: &str) -> Result<bool> {
        let _gate = self.gate(slot_id)?;
        let mut slot = self.get_slot(slot_id)?;
        if slot.owner != self.owner() || slot.phase != SlotPhase::Releasing {
            return Ok(false);
        }
        let lease = self.slot_lease_file(&slot)?;
        if lease.try_lock().is_err() {
            return Ok(false);
        }
        let _repo = self.repo_lock_common(&slot.common)?;
        self.reconcile_slot_locked(&mut slot)?;
        Ok(true)
    }

    fn reconcile_slot_locked(&self, slot: &mut Slot) -> Result<()> {
        if slot.phase != SlotPhase::Releasing {
            return Ok(());
        }
        if let Err(err) = slot.verify_clean_allowing_caches(None) {
            slot.phase = SlotPhase::Quarantined;
            slot.quarantine_reason = Some(format!("Interrupted release: {err:#}"));
            slot.pending_allow_unmerged = false;
            slot.pending_require_merged = false;
            return self.save_slot(slot);
        }

        // If HEAD is still attached to a branch, finish detaching.
        if checkout::git(&slot.path, &["symbolic-ref", "HEAD"]).is_ok() {
            let head = checkout::hex_head(&slot.path, "HEAD")?;
            let detach_commit = slot
                .active_base
                .as_deref()
                .filter(|b| !b.is_empty())
                .and_then(|b| checkout::hex_head(&slot.repo, b).ok())
                .unwrap_or(head);
            checkout::git(&slot.path, &["checkout", "--detach", &detach_commit])?;
        }

        // Finish branch pruning / sleeping entry `branch_pruned` reconciliation if needed.
        if let Some(branch) = slot.active_branch.clone() {
            let branch_ref = format!("refs/heads/{branch}");
            let active_base = slot.active_base.clone().unwrap_or_default();
            let active_base_is_ref =
                active_base.starts_with("refs/heads/") || active_base.starts_with("refs/remotes/");
            let mut pruned_head: Option<Option<String>> = None;
            match checkout::hex_head(&slot.repo, &branch_ref) {
                Ok(branch_head) => {
                    if active_base != branch_ref {
                        let deleted = if active_base_is_ref
                            && checkout::git(
                                &slot.repo,
                                &["merge-base", "--is-ancestor", &branch_head, &active_base],
                            )
                            .is_ok()
                        {
                            checkout::git(&slot.repo, &["branch", "-d", "--", &branch]).is_ok()
                        } else if slot.pending_force_prune_branch {
                            checkout::git(&slot.repo, &["branch", "-D", "--", &branch]).is_ok()
                        } else {
                            false
                        };
                        if deleted {
                            pruned_head = Some(Some(branch_head));
                        }
                    }
                }
                Err(_) => {
                    // Branch was already deleted before crash.
                    pruned_head = Some(None);
                }
            }
            if let Some(expected_head) = pruned_head {
                for mut entry in self.entries()? {
                    if entry.owner == slot.owner
                        && entry.common == slot.common
                        && entry.phase == Phase::Sleeping
                        && entry.ephemeral
                        && entry.branch == branch
                        && !entry.branch_pruned
                        && expected_head.as_deref().is_none_or(|h| entry.head == h)
                    {
                        entry.branch_pruned = true;
                        let _ = self.save(&mut entry);
                    }
                }
            }
            if let Some(rebind_slot) = self.0.rebind_slot.get()
                && let Some(sleeping) = self
                    .entries()?
                    .into_iter()
                    .filter(|entry| {
                        entry.owner == slot.owner
                            && entry.common == slot.common
                            && entry.phase == Phase::Sleeping
                            && entry.ephemeral
                            && entry.branch == branch
                    })
                    .max_by_key(|entry| entry.created)
                && let Err(err) = rebind_slot(
                    &slot.path,
                    &sleeping.path,
                    Some(branch.as_str()),
                    Some(sleeping.id.as_str()),
                )
            {
                tracing::warn!(
                    %err,
                    slot = %slot.id,
                    slot_path = %slot.path.display(),
                    sleeping_path = %sleeping.path.display(),
                    "Failed to rebind chat cwds during pool slot reconciliation"
                );
            }
        }

        slot.phase = SlotPhase::Available;
        slot.active_branch = None;
        slot.active_base = None;
        slot.active_task_name = None;
        slot.pending_allow_unmerged = false;
        slot.pending_require_merged = false;
        slot.pending_force_prune_branch = false;
        slot.quarantine_reason = None;
        slot.last_used = now_ms();
        self.save_slot(slot)
    }

    pub(super) fn remove_slot_retired(&self, slot: &Slot) -> Result<()> {
        let Some((generation, expected)) = &slot.disposing else {
            return Ok(());
        };
        let trash = self.slot_trash(slot, *generation);
        if trash.try_exists()? {
            ensure!(
                file_id(&trash)? == *expected,
                "Slot discard directory changed"
            );
            policy::tally(&trash, true)?;
            policy::unused(&[&trash])?;
            fs::remove_dir_all(&trash)?;
        }
        Ok(())
    }

    pub(super) fn finish_slot_disposal(&self, slot: &mut Slot) -> Result<()> {
        let Some((generation, expected)) = slot.disposing.clone() else {
            return Ok(());
        };
        let path = self.slot_allocation(slot, generation);
        let trash = self.slot_trash(slot, generation);
        if path.try_exists()? {
            ensure!(
                !trash.try_exists()? && file_id(&path)? == expected,
                "Conflicting slot build directories"
            );
            slot.disposing = None;
            return self.save_slot(slot);
        }
        if slot.generation == generation {
            slot.generation += 1;
            slot.allocation = None;
            self.save_slot(slot)?;
        }
        self.remove_slot_retired(slot)?;
        slot.disposing = None;
        self.save_slot(slot)
    }

    /// Trims allowlisted in-slot disposable cache directories and retires/evicts
    /// the per-slot `CARGO_BUILD_BUILD_DIR` allocation for an unlocked `Available`
    /// slot while preserving tracked and non-cache files.
    ///
    /// Returns `(trimmed_anything, total_reclaimed_bytes, build_alloc_bytes)`.
    pub(super) fn trim_slot_caches_sync(&self, id: &str) -> Result<(bool, u64, u64)> {
        let gate = self.gate(id)?;
        let mut slot = self.get_slot(id)?;
        ensure!(slot.owner == self.owner(), "Wrong profile");
        ensure!(slot.phase == SlotPhase::Available, "Slot is not available");
        let lease = self.slot_lease_file(&slot)?;
        lease.try_lock().context("Worktree slot is in use")?;

        if slot.disposing.is_some() {
            let disposal = self.slot_disposal_lock(&slot)?;
            disposal
                .try_lock()
                .context("Slot cache disposal in progress")?;
            self.finish_slot_disposal(&mut slot)?;
        }

        let repo_guard = self.repo_lock_common(&slot.common)?;
        slot.verify_structure()?;

        let mut trimmed = false;
        let mut reclaimed_bytes = 0u64;
        let mut alloc_reclaimed = 0u64;

        // 1. Resolve & verify allowlisted disposable cache dirs inside the slot.
        let tracked = checkout::verify_clean_index(&slot.path)?;
        let status = checkout::git(
            &slot.path,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignored=matching",
                "--ignore-submodules=none",
            ],
        )?;
        let mut candidates = BTreeSet::new();
        for entry in status.split_terminator('\0') {
            if let Some(rel) = entry.strip_prefix("!! ")
                && let Some(prefix) = checkout::disposable_cache_prefix(rel)
                && !tracked.iter().any(|p| p.starts_with(&prefix))
            {
                candidates.insert(prefix);
            }
        }
        let to_remove = if candidates.is_empty() {
            Vec::new()
        } else {
            checkout::resolve_disposable_cache_dirs(&slot.path, &tracked, candidates)?
        };

        // 2. Inspect per-slot CARGO_BUILD_BUILD_DIR allocation before mutating disk.
        let alloc_path = self.slot_allocation(&slot, slot.generation);
        let trash_path = self.slot_trash(&slot, slot.generation);
        let alloc_exists = slot.allocation.is_some() && alloc_path.try_exists()?;
        if let Some(expected) = slot.allocation.as_deref()
            && alloc_exists
        {
            ensure!(
                file_id(&alloc_path)? == expected && !trash_path.try_exists()?,
                "Slot build directory changed"
            );
        }

        // Single open-file verification covering both in-slot caches and build allocation.
        #[cfg(unix)]
        {
            let mut open_check: Vec<&Path> = to_remove.iter().map(PathBuf::as_path).collect();
            if alloc_exists {
                open_check.push(&alloc_path);
                open_check.push(&slot.path);
            }
            if !open_check.is_empty() {
                policy::unused(&open_check)?;
            }
        }

        for dir in &to_remove {
            let bytes = policy::tally(dir, false).unwrap_or_default();
            fs::remove_dir_all(dir)?;
            reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
            trimmed = true;
        }

        // 3. Atomically retire & evict per-slot CARGO_BUILD_BUILD_DIR allocation.
        if let Some(expected) = slot.allocation.clone() {
            if !alloc_exists {
                slot.generation += 1;
                slot.allocation = None;
                self.save_slot(&mut slot)?;
            } else {
                let disposal = self.slot_disposal_lock(&slot)?;
                disposal
                    .try_lock()
                    .context("Slot cache disposal in progress")?;
                let bytes = policy::tally(&alloc_path, true)?;
                slot.disposing = Some((slot.generation, expected));
                self.save_slot(&mut slot)?;
                fs::rename(&alloc_path, &trash_path)?;
                slot.generation += 1;
                slot.allocation = None;
                self.save_slot(&mut slot)?;
                let expected_disposing = slot.disposing.clone();
                // Release slot locks while unlinking the retired build directory.
                drop((repo_guard, lease, gate));
                self.remove_slot_retired(&slot)?;
                let _gate = self.gate(id)?;
                let mut latest = self.get_slot(id)?;
                ensure!(
                    latest.disposing == expected_disposing,
                    "Slot cache journal changed"
                );
                latest.disposing = None;
                self.save_slot(&mut latest)?;
                reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
                alloc_reclaimed = bytes;
                trimmed = true;
            }
        }

        Ok((trimmed, reclaimed_bytes, alloc_reclaimed))
    }

    pub(super) fn trim_pool_sync(&self) -> Result<(usize, u64)> {
        let mut trimmed = 0usize;
        let mut reclaimed_bytes = 0u64;
        for slot in self.slots()? {
            if slot.owner != self.owner() || slot.phase != SlotPhase::Available {
                continue;
            }
            match self.trim_slot_caches_sync(&slot.id) {
                Ok((true, bytes, _)) => {
                    trimmed += 1;
                    reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
                }
                Ok((false, _, _)) => (),
                Err(err) => {
                    tracing::info!(%err, slot = %slot.id, "Skipped slot cache trim");
                }
            }
        }
        Ok((trimmed, reclaimed_bytes))
    }

    pub(super) fn reset_slot_sync(&self, id: &str) -> Result<()> {
        let _gate = self.gate(id)?;
        let mut slot = self.get_slot(id)?;
        ensure!(slot.owner == self.owner(), "Wrong profile");
        ensure!(
            matches!(slot.phase, SlotPhase::Quarantined | SlotPhase::Available),
            "Only Quarantined or Available slots can be reset"
        );
        let lease = self.slot_lease_file(&slot)?;
        lease.try_lock().context("Worktree slot is in use")?;
        let _repo = self.repo_lock_common(&slot.common)?;
        policy::unused(&[slot.path.as_path()])?;
        slot.verify_structure()?;
        let tracked = checkout::verify_clean_index(&slot.path)?;

        let status = checkout::git(
            &slot.path,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignored=matching",
                "--ignore-submodules=none",
            ],
        )?;

        let mut dirty_files = Vec::new();
        let mut cache_candidates = BTreeSet::new();
        for entry in status.split_terminator('\0') {
            if let Some(rel) = entry.strip_prefix("!! ") {
                if let Some(prefix) = checkout::disposable_cache_prefix(rel)
                    && !tracked.iter().any(|p| p.starts_with(&prefix))
                {
                    cache_candidates.insert(prefix);
                } else {
                    dirty_files.push(rel.to_owned());
                }
            } else {
                let display = entry.get(3..).unwrap_or(entry).to_owned();
                dirty_files.push(display);
            }
        }

        if !dirty_files.is_empty() {
            let preview: Vec<&str> = dirty_files.iter().take(10).map(String::as_str).collect();
            let suffix = if dirty_files.len() > 10 {
                format!(" (+{} more)", dirty_files.len() - 10)
            } else {
                String::new()
            };
            bail!(
                "Slot contains uncommitted or non-cache files requiring manual review before reset: {}{}",
                preview.join(", "),
                suffix
            );
        }

        if !cache_candidates.is_empty() {
            let to_remove =
                checkout::resolve_disposable_cache_dirs(&slot.path, &tracked, cache_candidates)?;
            #[cfg(unix)]
            {
                let refs: Vec<&Path> = to_remove.iter().map(PathBuf::as_path).collect();
                if !refs.is_empty() {
                    policy::unused(&refs)?;
                }
            }
            for dir in &to_remove {
                fs::remove_dir_all(dir)?;
            }
        }

        // Re-verify completely clean tracked + untracked + ignored state before clearing quarantine.
        ensure!(
            checkout::git(
                &slot.path,
                &[
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--untracked-files=all",
                    "--ignored",
                    "--ignore-submodules=none",
                ],
            )?
            .is_empty(),
            "Worktree slot is still not clean after clearing disposable caches"
        );

        // If quarantined while still attached to a branch, detach cleanly without deleting the branch.
        if checkout::git(&slot.path, &["symbolic-ref", "HEAD"]).is_ok() {
            let head = checkout::hex_head(&slot.path, "HEAD")?;
            let detach_commit = slot
                .active_base
                .as_deref()
                .filter(|b| !b.is_empty())
                .and_then(|b| checkout::hex_head(&slot.repo, b).ok())
                .unwrap_or(head);
            checkout::git(&slot.path, &["checkout", "--detach", &detach_commit])?;
        }

        slot.phase = SlotPhase::Available;
        slot.active_branch = None;
        slot.active_base = None;
        slot.active_task_name = None;
        slot.pending_allow_unmerged = false;
        slot.pending_require_merged = false;
        slot.pending_force_prune_branch = false;
        slot.quarantine_reason = None;
        slot.last_used = now_ms();
        self.save_slot(&mut slot)?;
        let _ = lease.set_modified(SystemTime::now());
        Ok(())
    }
}
