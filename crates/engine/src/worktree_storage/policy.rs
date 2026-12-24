use super::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Request {
    Settings,
    Configure { settings: Settings },
    Preview,
    Pin { id: String, pinned: bool },
    Restore { id: String },
    Recover { id: String },
    Apply { token: String },
    SweepEphemeral,
    TrimPool,
    ResetSlot { id: String },
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Clear,
    Stage,
    Remove,
}

pub(super) struct Plan {
    id: String,
    revision: String,
    used: i64,
    action: Action,
    settings: Settings,
    created: i64,
    due: bool,
}

// A device can run short of space even below its configured build budget.
// Keep this trigger small and cap it on large volumes. It only selects
// disposable output and never changes checkout retention.
fn volume(path: &Path) -> Option<(u64, u64)> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let disk = disks
        .list()
        .iter()
        .filter(|disk| path.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().components().count())?;
    Some((disk.total_space(), disk.available_space()))
}

fn cleanup_target(total: u64, cap: u64, space: Option<(u64, u64)>) -> u64 {
    let budget = if total > cap { cap * 9 / 10 } else { total };
    let shortage = space.map_or(0, |(capacity, free)| {
        (capacity / 20).min(15 * GB).saturating_sub(free)
    });
    budget.min(total.saturating_sub(shortage))
}

pub(super) fn tally(root: &Path, strict: bool) -> Result<u64> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    if !root.try_exists()? {
        return Ok(0);
    }
    ensure!(
        root.symlink_metadata()?.is_dir() && root.canonicalize()? == root,
        "Storage path redirected"
    );
    #[cfg(unix)]
    let device = root.metadata()?.dev();
    let mut dirs = vec![root.to_owned()];
    let mut total = 0u64;
    while let Some(p) = dirs.pop() {
        for item in fs::read_dir(p)? {
            let item = item?;
            let m = item.metadata()?;
            if m.is_symlink() {
                ensure!(!strict, "Link in managed output");
                continue;
            }
            #[cfg(unix)]
            if m.dev() != device {
                ensure!(!strict, "Mount in managed output");
                continue;
            }
            if m.is_dir() {
                dirs.push(item.path())
            } else if m.is_file() {
                #[cfg(unix)]
                {
                    total = total.saturating_add(m.blocks() * 512);
                }
                #[cfg(not(unix))]
                {
                    total = total.saturating_add(m.len());
                }
            } else {
                ensure!(!strict, "Special file in managed output");
            }
        }
    }
    Ok(total)
}

// Inspect all files, mapped binaries and working directories for the device
// account. An unavailable or partial process list cannot authorize removal.
pub(super) fn unused(paths: &[&Path]) -> Result<()> {
    #[cfg(unix)]
    {
        let tool = ["/usr/sbin/lsof", "/usr/bin/lsof", "/bin/lsof"]
            .into_iter()
            .find(|p| Path::new(p).is_file())
            .context("Process activity unavailable")?;
        let uid = unsafe { libc::geteuid() }.to_string();
        let result = std::process::Command::new(tool)
            // Newer lsof builds omit the descriptor field unless requested.
            .args(["-nP", "-F0fn", "-u", &uid])
            .output()?;
        ensure!(
            result.status.success() && result.stderr.is_empty() && !result.stdout.is_empty(),
            "Process activity unknown"
        );
        check_open_paths(&result.stdout, paths)
    }
    #[cfg(not(unix))]
    {
        let _ = paths;
        bail!("External activity unavailable")
    }
}

#[cfg(unix)]
pub(super) fn check_open_paths(output: &[u8], paths: &[&Path]) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let mut saw_name = false;
    for field in output.split(|&b| b == 0) {
        // Even with NUL field delimiters, lsof ends each file set with LF.
        // A name may be the first field. Newlines inside names are data.
        let field = field.strip_prefix(b"\n").unwrap_or(field);
        if let Some(raw) = field.strip_prefix(b"n") {
            let file = Path::new(std::ffi::OsStr::from_bytes(raw));
            saw_name |= file.is_absolute();
            ensure!(
                !paths.iter().any(|p| file.starts_with(p)),
                "Open in another process"
            );
        }
    }
    ensure!(saw_name, "Process activity unknown");
    Ok(())
}

impl Storage {
    pub(super) fn compiler_dir_for(&self, common: &Path, owner: &str) -> PathBuf {
        self.0.root.join("compiler").join(key(&common.join(owner)))
    }

    fn compiler_dir(&self, e: &Entry) -> PathBuf {
        self.compiler_dir_for(&e.common, &e.owner)
    }

    pub(super) fn compiler_env(
        &self,
        e: &Entry,
        has_incremental: bool,
        env: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        self.compiler_env_for(&e.common, &e.owner, e.ephemeral, has_incremental, env)
    }

    pub(super) fn compiler_env_for(
        &self,
        common: &Path,
        owner: &str,
        force_incremental_zero: bool,
        has_incremental: bool,
        env: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        // Never override a developer wrapper or inherit an external backend.
        if !cfg!(unix)
            || std::env::vars_os().any(|(k, _)| {
                let k = k.to_string_lossy();
                k.starts_with("SCCACHE_")
                    || k.starts_with("AWS_")
                    || matches!(
                        k.as_ref(),
                        "RUSTC_WRAPPER"
                            | "RUSTC_WORKSPACE_WRAPPER"
                            | "CARGO_BUILD_RUSTC_WRAPPER"
                            | "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"
                    )
            })
        {
            return Ok(());
        }
        let Some(exe) = compiler_exe() else {
            return Ok(());
        };
        let dir = self.compiler_dir_for(common, owner);
        private_dir(dir.parent().unwrap())?;
        private_dir(&dir)?;
        let socket = self.0.root.join(format!("{}.sock", &key(&dir)[..16]));
        ensure!(
            socket.as_os_str().len() < 103,
            "Compiler socket path too long"
        );
        let config = dir.join("local.toml");
        if !config.try_exists()? {
            File::create_new(&config)?;
        }
        ensure!(
            config.symlink_metadata()?.is_file() && config.metadata()?.len() == 0,
            "Compiler settings changed"
        );
        let cache = dir.join("cache");
        let tmp = dir.join("tmp");
        private_dir(&tmp)?;
        let mb = (self.settings()?.budget_gb * 200).min(4096);
        let cache_size = format!("{mb}M");
        let idle_timeout = "1800";
        ensure_compiler_server(
            &dir,
            &exe,
            &socket,
            &tmp,
            &cache,
            &config,
            &cache_size,
            idle_timeout,
        );
        for (name, value) in [
            ("RUSTC_WRAPPER", exe),
            ("SCCACHE_DIR", cache),
            ("SCCACHE_CONF", config),
            ("SCCACHE_SERVER_UDS", socket),
        ] {
            env.insert(
                name.into(),
                value.to_str().context("Invalid compiler path")?.into(),
            );
        }
        env.insert("SCCACHE_CACHE_SIZE".into(), cache_size);
        env.insert("SCCACHE_IDLE_TIMEOUT".into(), idle_timeout.into());
        if force_incremental_zero
            && !has_incremental
            && std::env::var_os("CARGO_INCREMENTAL").is_none()
        {
            env.insert("CARGO_INCREMENTAL".into(), "0".into());
        }
        Ok(())
    }

    pub(super) fn trash(&self, e: &Entry, generation: u64) -> PathBuf {
        self.0
            .root
            .join("builds")
            .join(format!(".discard-{}-{generation}", e.id))
    }

    fn disposal_lock(&self, e: &Entry) -> Result<File> {
        lock_file(&self.0.root.join(format!("{}.disposal", e.id)))
    }

    fn remove_retired(&self, e: &Entry) -> Result<()> {
        let Some((generation, expected)) = &e.disposing else {
            return Ok(());
        };
        let trash = self.trash(e, *generation);
        if trash.try_exists()? {
            ensure!(file_id(&trash)? == *expected, "Discard directory changed");
            tally(&trash, true)?;
            unused(&[&trash])?;
            fs::remove_dir_all(&trash)?;
        }
        Ok(())
    }

    // Runs only when retrying an interrupted disposal, under both locks.
    fn finish_disposal(&self, e: &mut Entry) -> Result<()> {
        let Some((generation, expected)) = e.disposing.clone() else {
            return Ok(());
        };
        let path = self.allocation(e, generation);
        let trash = self.trash(e, generation);
        if path.try_exists()? {
            ensure!(
                !trash.try_exists()? && file_id(&path)? == expected,
                "Conflicting build directories"
            );
            // Crash before the rename. Cancel and require a fresh plan.
            e.disposing = None;
            return self.save(e);
        }
        if e.generation == generation {
            e.generation += 1;
            e.allocation = None;
            self.save(e)?;
        }
        self.remove_retired(e)?;
        e.disposing = None;
        self.save(e)
    }

    fn clear(&self, e: &mut Entry) -> Result<()> {
        let expected = e.allocation.clone().context("No managed build output")?;
        let path = self.allocation(e, e.generation);
        let trash = self.trash(e, e.generation);
        ensure!(
            file_id(&path)? == expected && !trash.try_exists()?,
            "Build directory changed"
        );
        tally(&path, true)?;
        unused(&[&path, &e.current()])?;
        e.disposing = Some((e.generation, expected));
        self.save(e)?;
        fs::rename(&path, &trash)?;
        e.generation += 1;
        e.allocation = None;
        self.save(e)
    }

    fn sync_bindings(&self, e: &mut Entry) -> Result<Activity> {
        let activity = self.activity(e, false)?;
        let complete = !activity.bindings.is_empty()
            && e.bindings
                .keys()
                .all(|id| activity.bindings.contains_key(id));
        let archived = if complete && activity.archived && !activity.busy {
            // A newly associated chat gets its full retention period.
            Some(if e.bindings == activity.bindings {
                e.archived.unwrap_or_else(now_ms)
            } else {
                now_ms()
            })
        } else {
            None
        };
        if e.bindings != activity.bindings || archived != e.archived {
            e.archived = archived;
            // A missing chat might be a partial sync. Never silently forget it.
            for (id, path) in &activity.bindings {
                e.bindings.insert(id.clone(), path.clone());
            }
            self.save(e)?;
        }
        Ok(activity)
    }

    fn check(&self, e: &Entry, s: &Settings, action: Action, used: i64) -> Result<()> {
        ensure!(s.enabled, "Management paused");
        ensure!(
            !e.pinned && !e.foreign_use,
            "Pinned or used by another profile"
        );
        let activity = self.activity(e, true)?;
        ensure!(
            !activity.busy && activity.bindings == e.bindings,
            "Queued work or changed chats"
        );
        let current = e.current();
        let output = self.allocation(e, e.generation);
        unused(&[&current, &output])?;
        match action {
            Action::Clear => {
                ensure!(e.phase == Phase::Ready, "Checkout is not active");
                e.verify(&current)?;
                ensure!(
                    e.allocation.as_deref() == Some(file_id(&output)?.as_str()),
                    "Build ownership changed"
                );
            }
            Action::Stage | Action::Remove => {
                ensure!(
                    s.hibernate
                        && activity.archived
                        && !activity.bindings.is_empty()
                        && e.archived
                            .is_some_and(|a| now_ms() - a.max(used) >= s.archive_days * DAY),
                    "Archive retention not reached"
                );
                ensure!(
                    e.phase
                        == if action == Action::Stage {
                            Phase::Ready
                        } else {
                            Phase::Staged
                        },
                    "Checkout state changed"
                );
                if action == Action::Remove {
                    ensure!(
                        e.staged.is_some_and(|at| now_ms() - at >= DAY),
                        "24 hour undo period"
                    );
                }
                e.clean_merged(&current)?;
            }
        }
        Ok(())
    }

    fn execute(&self, p: Plan) -> Result<()> {
        ensure!(now_ms() - p.created <= 10 * 60 * 1000, "Preview expired");
        let _gate = self.gate(&p.id)?;
        let mut e = self.get(&p.id)?;
        ensure!(
            e.owner == self.owner() && e.revision == p.revision,
            "Worktree changed since preview"
        );
        let lease = self.lease_file(&e)?;
        lease.try_lock().context("Worktree now in use")?;
        let policy = lock_file(&self.0.root.join("policy.lock"))?;
        policy.lock_shared()?;
        ensure!(
            self.settings()? == p.settings && self.used(&e)? == p.used,
            "Settings or activity changed"
        );
        self.check(&e, &p.settings, p.action, p.used)?;
        let measure = if p.action == Action::Clear {
            self.0.root.clone()
        } else {
            e.path
                .parent()
                .context("Missing worktree parent")?
                .to_owned()
        };
        let before = volume(&measure);
        match p.action {
            Action::Clear => {
                let disposal = self.disposal_lock(&e)?;
                disposal.try_lock().context("Cache disposal in progress")?;
                self.clear(&mut e)?;
                // A fresh launch can use the new generation while we unlink
                // the old files. Only the disposal worker owns the retired path.
                drop((lease, _gate, policy));
                self.remove_retired(&e)?;
                let _gate = self.gate(&p.id)?;
                let mut latest = self.get(&p.id)?;
                ensure!(latest.disposing == e.disposing, "Cache journal changed");
                latest.disposing = None;
                self.save(&mut latest)
            }
            Action::Stage => self.stage(&mut e),
            Action::Remove => self.hibernate(&mut e),
        }?;
        if let (Some((_, start)), Some((_, end))) = (before, volume(&measure)) {
            tracing::info!(worktree = %p.id, action = ?p.action, available_before = start, available_after = end,
                "Worktree maintenance completed");
        }
        Ok(())
    }

    fn offer(&self, plan: Plan) -> String {
        let token = new_id();
        let mut plans = self.0.plans.lock().unwrap_or_else(|p| p.into_inner());
        let now = now_ms();
        plans.retain(|_, p| now - p.created < 600_000 && p.id != plan.id);
        plans.insert(token.clone(), plan);
        token
    }

    fn take(&self, token: &str) -> Result<Plan> {
        self.0
            .plans
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(token)
            .context("Preview expired")
    }

    fn change_entry(&self, id: &str, pin: Option<bool>) -> Result<()> {
        let _gate = self.gate(id)?;
        let mut e = self.get(id)?;
        ensure!(e.owner == self.owner(), "Wrong profile");
        if let Some(value) = pin {
            e.pinned = value;
            self.save(&mut e)?;
        } else {
            let file = self.lease_file(&e)?;
            file.try_lock().context("Worktree in use")?;
            self.wake(&mut e)?;
            file.set_modified(SystemTime::now())?;
        }
        Ok(())
    }

    fn inspect(
        &self,
        id: &str,
        s: &Settings,
        pressure: bool,
        bytes: u64,
        automatic: bool,
        row: &mut Value,
    ) -> Result<Plan> {
        let _gate = self.gate(id)?;
        let mut e = self.get(id)?;
        ensure!(e.owner == self.owner(), "Wrong profile");
        let activity = self.sync_bindings(&mut e)?;
        row["chats"] = json!(activity.bindings.keys().collect::<Vec<_>>());
        row["archivedSince"] = json!(e.archived);
        row["titles"] = json!(activity.titles);
        let file = self.lease_file(&e)?;
        file.try_lock()
            .context("In use by an agent, editor or terminal")?;
        ensure!(!e.foreign_use, "Shared with another profile");
        if automatic && s.enabled && !e.pinned {
            self.reconcile(&mut e)?;
            if e.disposing.is_some() {
                let disposal = self.disposal_lock(&e)?;
                disposal.try_lock().context("Clearing retired output")?;
                self.finish_disposal(&mut e)?;
            }
        }
        ensure!(e.disposing.is_none(), "Cache disposal pending");
        let used = self.used(&e)?;
        if e.phase == Phase::Sleeping && !automatic && e.recovery_conflict()? {
            row["canRecover"] = json!(true);
            bail!("Path or branch changed. Recover the saved commit in a separate checkout.");
        }
        ensure!(!e.pinned, "Pinned");
        ensure!(s.enabled, "Management paused");
        ensure!(!activity.busy, "Scheduled or queued work");
        ensure!(e.phase != Phase::Sleeping, "Sleeping · branch retained");
        if e.phase == Phase::Ready {
            ensure!(
                file_id(&e.path)? == e.identity,
                "Missing or changed checkout"
            );
        }
        let archive = s.hibernate
            && e.archived
                .is_some_and(|at| now_ms() - at.max(used) >= s.archive_days * DAY);
        let due = pressure || now_ms() - used >= s.idle_hours * HOUR;
        let action = match e.phase {
            Phase::Staged => Action::Remove,
            Phase::Ready if bytes > 0 && (due || archive) => Action::Clear,
            Phase::Ready if archive => Action::Stage,
            Phase::Ready if !automatic && bytes > 0 => Action::Clear,
            Phase::Ready => bail!("Within retention period"),
            _ => bail!("Interrupted operation · review before continuing"),
        };
        self.check(&e, s, action, used)?;
        row["action"] = json!(format!("{action:?}"));
        row["reason"] = json!(match action {
            Action::Clear if pressure => "Storage pressure · oldest first",
            Action::Clear if due => "Idle cache expired",
            Action::Clear if archive => "Clear cache before hibernating",
            Action::Clear => "Optional · rebuild on next use",
            Action::Stage => "Merged and archived · 24 hours to undo",
            Action::Remove => "Undo period ended · keep branch",
        });
        Ok(Plan {
            id: e.id,
            revision: e.revision,
            used,
            action,
            settings: s.clone(),
            created: now_ms(),
            due: due || archive,
        })
    }

    fn maintain_pending_ephemeral(&self) -> Result<()> {
        for e in self.entries()? {
            if !e.ephemeral || e.phase != Phase::Ready || e.pinned || e.owner != self.owner() {
                continue;
            }
            let Some(pending) = e.pending_hibernate.as_ref() else {
                continue;
            };
            match self.hibernate_entry_ephemeral_sync(
                &e.id,
                None,
                pending.allow_unmerged,
                false,
                pending.force_prune_branch,
            ) {
                Ok(true) => {
                    tracing::info!(
                        worktree = %e.id,
                        "Completed deferred ephemeral worktree hibernation"
                    );
                }
                Ok(false) => (),
                Err(err) => {
                    tracing::info!(
                        %err,
                        worktree = %e.id,
                        "Skipped deferred ephemeral worktree hibernation"
                    );
                }
            }
        }
        for slot in self.slots()? {
            if slot.owner != self.owner() {
                continue;
            }
            match slot.phase {
                pool::SlotPhase::Releasing => match self.reconcile_slot_by_id(&slot.id) {
                    Ok(true) => {
                        tracing::info!(slot = %slot.id, "Reconciled interrupted pool slot release");
                    }
                    Ok(false) => (),
                    Err(err) => {
                        tracing::info!(
                            %err,
                            slot = %slot.id,
                            "Skipped pool slot release reconciliation"
                        );
                    }
                },
                pool::SlotPhase::PendingRelease => match self.release_slot_by_id_sync(
                    &slot.id,
                    None,
                    slot.pending_allow_unmerged,
                    slot.pending_require_merged,
                    slot.pending_require_merged,
                    slot.pending_force_prune_branch,
                ) {
                    Ok(Some(res)) if res.released => {
                        tracing::info!(slot = %slot.id, "Completed deferred pool slot release");
                    }
                    Ok(Some(res)) if res.quarantine_reason.is_some() => {
                        tracing::info!(
                            slot = %slot.id,
                            reason = ?res.quarantine_reason,
                            "Quarantined pool slot during deferred release"
                        );
                    }
                    Ok(_) => (),
                    Err(err) => {
                        tracing::info!(
                            %err,
                            slot = %slot.id,
                            "Skipped deferred pool slot release"
                        );
                    }
                },
                _ => (),
            }
        }
        Ok(())
    }

    pub(super) fn has_pending_hibernate(&self) -> bool {
        if !self.db_path().exists() {
            return false;
        }
        let has_entry = self.entries().is_ok_and(|entries| {
            entries.iter().any(|e| {
                e.ephemeral
                    && e.phase == Phase::Ready
                    && !e.pinned
                    && e.owner == self.owner()
                    && e.pending_hibernate.is_some()
            })
        });
        if has_entry {
            return true;
        }
        self.slots().is_ok_and(|slots| {
            slots.iter().any(|slot| {
                slot.owner == self.owner()
                    && matches!(
                        slot.phase,
                        pool::SlotPhase::PendingRelease | pool::SlotPhase::Releasing
                    )
            })
        })
    }

    fn sweep_ephemeral_sync(&self) -> Result<Value> {
        const MAX_ERRORS: usize = 20;
        let mut swept = 0usize;
        let mut skipped = 0usize;
        let mut reclaimed_bytes = 0u64;
        let mut errors: Vec<String> = Vec::new();
        for e in self.entries()? {
            if !e.ephemeral || e.phase != Phase::Ready || e.pinned || e.owner != self.owner() {
                continue;
            }
            let unlocked = self
                .lease_file(&e)
                .and_then(|f| {
                    f.try_lock()?;
                    Ok(())
                })
                .is_ok();
            if !unlocked {
                skipped += 1;
                continue;
            }
            let eligible = e.pending_hibernate.is_some() || e.is_merged_into_base(&e.path);
            if !eligible {
                skipped += 1;
                continue;
            }
            let checkout_bytes = tally(&e.path, false).unwrap_or_default();
            let cache_bytes = if e.allocation.is_some() {
                tally(&self.allocation(&e, e.generation), false).unwrap_or_default()
            } else {
                0
            };
            let measured = checkout_bytes.saturating_add(cache_bytes);
            let allow_unmerged = e
                .pending_hibernate
                .as_ref()
                .is_some_and(|p| p.allow_unmerged);
            let require_merged = e.pending_hibernate.is_none();
            match self.hibernate_entry_ephemeral_sync(
                &e.id,
                None,
                allow_unmerged,
                require_merged,
                false,
            ) {
                Ok(true) => {
                    swept += 1;
                    reclaimed_bytes = reclaimed_bytes.saturating_add(measured);
                }
                Ok(false) => {
                    skipped += 1;
                }
                Err(err) => {
                    skipped += 1;
                    if errors.len() < MAX_ERRORS {
                        errors.push(format!("{}: {err:#}", e.path.display()));
                    }
                }
            }
        }
        Ok(json!({
            "settings": self.settings()?,
            "compilerAvailable": compiler_exe().is_some(),
            "supported": cfg!(unix),
            "recovered": Value::Null,
            "swept": swept,
            "skipped": skipped,
            "reclaimedBytes": reclaimed_bytes,
            "errors": errors,
        }))
    }

    pub(super) fn scan(&self, root: &Path, automatic: bool) -> Result<Value> {
        if automatic && let Err(err) = self.maintain_pending_ephemeral() {
            tracing::warn!(%err, "Ephemeral worktree maintenance skipped");
        }
        let settings = self.settings()?;
        if automatic && !settings.enabled {
            return Ok(Value::Null);
        }
        let cap = settings.budget_gb * GB;
        self.scan_to(root, automatic, settings, cap)
    }

    pub(super) fn scan_to(
        &self,
        root: &Path,
        automatic: bool,
        settings: Settings,
        cap: u64,
    ) -> Result<Value> {
        let mut total = 0u64;
        let mut shared = 0u64;
        let mut total_checkout_bytes = 0u64;
        let mut ephemeral_sweep_count = 0usize;
        let mut ephemeral_sweep_bytes = 0u64;
        let mut dirs = BTreeSet::new();
        let mut known = BTreeSet::new();
        let mut items = Vec::new();
        let mut slot_items = Vec::new();
        for e in self.entries()? {
            known.insert(e.path.clone());
            known.insert(e.stage_path());
            let cache = self.allocation(&e, e.generation);
            let bytes = if e.allocation.is_some() {
                tally(&cache, false).unwrap_or_default()
            } else {
                0
            };
            total += bytes;
            if let Some((generation, _)) = &e.disposing {
                total += tally(&self.trash(&e, *generation), false).unwrap_or_default();
            }
            let compiler = self.compiler_dir(&e);
            if dirs.insert(compiler.clone()) {
                shared += tally(&compiler, false).unwrap_or_default();
            }
            if e.owner == self.owner() {
                items.push((self.used(&e)?, e, bytes));
            }
        }
        for slot in self.slots()? {
            known.insert(slot.path.clone());
            let cache = self.slot_allocation(&slot, slot.generation);
            let bytes = if slot.allocation.is_some() {
                tally(&cache, false).unwrap_or_default()
            } else {
                0
            };
            total += bytes;
            if let Some((generation, _)) = &slot.disposing {
                total += tally(&self.slot_trash(&slot, *generation), false).unwrap_or_default();
            }
            let compiler = self.compiler_dir_for(&slot.common, &slot.owner);
            if dirs.insert(compiler.clone()) {
                shared += tally(&compiler, false).unwrap_or_default();
            }
            if slot.owner == self.owner() {
                slot_items.push((self.slot_used(&slot)?, slot, bytes));
            }
        }
        total += shared;
        items.sort_by_key(|item| item.0);
        slot_items.sort_by_key(|item| item.0);
        let target = cleanup_target(total, cap, volume(&self.0.root));
        let mut projected = total;
        let mut rows = Vec::new();
        for (used, e, bytes) in items {
            let pressure = projected > target;
            let mut row = json!({
                "id": e.id, "path": e.path, "branch": e.branch, "head": e.head,
                "phase": format!("{:?}", e.phase), "pinned": e.pinned,
                "lastUse": used, "bytes": bytes, "restore": e.phase != Phase::Ready,
                "stagedAt": e.staged, "chats": e.bindings.keys().collect::<Vec<_>>()
            });
            if !automatic {
                let checkout_bytes = tally(&e.current(), false).ok();
                row["checkoutBytes"] = json!(checkout_bytes);
                total_checkout_bytes =
                    total_checkout_bytes.saturating_add(checkout_bytes.unwrap_or(0));
                if e.ephemeral && e.phase == Phase::Ready && !e.pinned {
                    let unlocked = self
                        .lease_file(&e)
                        .and_then(|f| {
                            f.try_lock()?;
                            Ok(())
                        })
                        .is_ok();
                    if unlocked && (e.pending_hibernate.is_some() || e.is_merged_into_base(&e.path))
                    {
                        ephemeral_sweep_count += 1;
                        ephemeral_sweep_bytes = ephemeral_sweep_bytes
                            .saturating_add(checkout_bytes.unwrap_or(0))
                            .saturating_add(bytes);
                    }
                }
            }
            match self.inspect(&e.id, &settings, pressure, bytes, automatic, &mut row) {
                Ok(plan) => {
                    let subtract = plan.action == Action::Clear && plan.due;
                    if automatic {
                        if let Err(err) = self.execute(plan) {
                            tracing::info!(%err, worktree=%e.id, "Skipped worktree maintenance");
                            continue;
                        }
                    } else {
                        row["token"] = json!(self.offer(plan));
                    }
                    if subtract {
                        projected = projected.saturating_sub(bytes);
                    }
                }
                Err(err) => row["reason"] = json!(err.to_string()),
            }
            rows.push(row);
        }
        let mut pool_slots = Vec::new();
        if automatic && settings.enabled {
            for (used, slot, bytes) in slot_items {
                if slot.disposing.is_some() {
                    if let Ok(_gate) = self.gate(&slot.id)
                        && let Ok(mut latest) = self.get_slot(&slot.id)
                        && latest.disposing.is_some()
                        && let Ok(lease) = self.slot_lease_file(&latest)
                        && lease.try_lock().is_ok()
                        && let Ok(disposal) = self.slot_disposal_lock(&latest)
                        && disposal.try_lock().is_ok()
                    {
                        let _ = self.finish_slot_disposal(&mut latest);
                    }
                }
                if slot.phase != pool::SlotPhase::Available {
                    continue;
                }
                let pressure = projected > target;
                let idle = now_ms() - used >= settings.idle_hours * HOUR;
                if idle || pressure {
                    match self.trim_slot_caches_sync(&slot.id) {
                        Ok((true, _, alloc_reclaimed)) => {
                            if alloc_reclaimed > 0 {
                                projected = projected.saturating_sub(bytes);
                            }
                        }
                        Ok((false, _, _)) => (),
                        Err(err) => {
                            tracing::info!(
                                %err,
                                slot = %slot.id,
                                "Skipped idle worktree slot cache trim"
                            );
                        }
                    }
                }
            }
        } else if !automatic {
            slot_items.sort_by(|a, b| {
                a.1.repo
                    .cmp(&b.1.repo)
                    .then(a.1.slot_index.cmp(&b.1.slot_index))
            });
            for (used, slot, bytes) in slot_items {
                let checkout_bytes = tally(&slot.path, false).ok();
                total_checkout_bytes =
                    total_checkout_bytes.saturating_add(checkout_bytes.unwrap_or(0));
                pool_slots.push(json!({
                    "id": slot.id,
                    "index": slot.slot_index,
                    "path": slot.path,
                    "repo": slot.repo,
                    "phase": format!("{:?}", slot.phase),
                    "activeBranch": slot.active_branch,
                    "lastUse": used,
                    "bytes": bytes,
                    "checkoutBytes": checkout_bytes,
                    "quarantineReason": slot.quarantine_reason,
                }));
            }
        }
        if !automatic {
            // Discovery is report-only. Never adopt a directory by its name.
            if let Ok(root) = root.canonicalize()
                && let Ok(projects) = fs::read_dir(&root)
            {
                for project in projects
                    .flatten()
                    .filter(|p| p.file_type().is_ok_and(|ty| ty.is_dir()))
                {
                    if project.file_name() == ".slots" {
                        continue;
                    }
                    let Ok(trees) = fs::read_dir(project.path()) else {
                        continue;
                    };
                    for tree in trees
                        .flatten()
                        .filter(|p| p.file_type().is_ok_and(|ty| ty.is_dir()))
                    {
                        if tree.file_name() == ".slots" {
                            continue;
                        }
                        let path = tree.path();
                        if !known.contains(&path)
                            && path
                                .join(".git")
                                .symlink_metadata()
                                .is_ok_and(|m| m.is_file())
                        {
                            let checkout_bytes = tally(&path, false).ok();
                            total_checkout_bytes =
                                total_checkout_bytes.saturating_add(checkout_bytes.unwrap_or(0));
                            rows.push(json!({
                                "path": path, "phase": "Unmanaged",
                                "checkoutBytes": checkout_bytes,
                                "reason": "Existing checkout · report only"
                            }));
                        }
                    }
                }
            }
        }
        Ok(json!({
            "settings": settings, "bytes": total, "shared": shared,
            "projectedBytes": projected,
            "totalCheckoutBytes": total_checkout_bytes,
            "ephemeralSweepCount": ephemeral_sweep_count,
            "ephemeralSweepBytes": ephemeral_sweep_bytes,
            "rows": rows,
            "pool": {
                "enabled": settings.pool_enabled,
                "size": settings.pool_size,
                "slots": pool_slots,
            },
            "compilerAvailable": compiler_exe().is_some(), "supported": cfg!(unix)
        }))
    }

    pub(crate) async fn request(
        &self,
        root: PathBuf,
        request: Request,
    ) -> Result<Value, EngineError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || -> Result<Value> {
            let mut recovered = None;
            match request {
                Request::Configure { settings } => s.configure(settings)?,
                Request::Settings => (),
                Request::Pin { id, pinned } => s.change_entry(&id, Some(pinned))?,
                Request::Restore { id } => s.change_entry(&id, None)?,
                Request::Recover { id } => recovered = Some(s.recovery_copy(&id)?),
                Request::Apply { token } => {
                    let plan = s.take(&token)?;
                    s.execute(plan)?;
                }
                Request::Preview => return s.scan(&root, false),
                Request::SweepEphemeral => return s.sweep_ephemeral_sync(),
                Request::TrimPool => {
                    let (trimmed, reclaimed_bytes) = s.trim_pool_sync()?;
                    return Ok(json!({
                        "settings": s.settings()?,
                        "compilerAvailable": compiler_exe().is_some(),
                        "supported": cfg!(unix),
                        "recovered": Value::Null,
                        "trimmed": trimmed,
                        "reclaimedBytes": reclaimed_bytes,
                    }));
                }
                Request::ResetSlot { id } => s.reset_slot_sync(&id)?,
            }
            Ok(json!({
                "settings": s.settings()?,
                "compilerAvailable": compiler_exe().is_some(),
                "supported": cfg!(unix),
                "recovered": recovered,
            }))
        })
        .await
        .map_err(|e| EngineError::Other(e.to_string()))?
        .map_err(error)
    }

    pub(crate) fn start(&self, shutdown: tokio_util::sync::CancellationToken) {
        let s = self.clone();
        tokio::spawn(async move {
            let mut delay = Duration::from_secs(45);
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = tokio::time::sleep(delay) => (),
                    _ = s.0.changed.notified() => {
                        let mut deadline = tokio::time::Instant::now() + {
                            let manager = s.clone();
                            let pending =
                                tokio::task::spawn_blocking(move || manager.has_pending_hibernate())
                                    .await
                                    .unwrap_or(false);
                            if pending {
                                Duration::from_secs(5)
                            } else {
                                Duration::from_secs(60)
                            }
                        };
                        loop {
                            tokio::select! {
                                _ = shutdown.cancelled() => return,
                                _ = tokio::time::sleep_until(deadline) => break,
                                _ = s.0.changed.notified() => {
                                    let manager = s.clone();
                                    let pending = tokio::task::spawn_blocking(move || {
                                        manager.has_pending_hibernate()
                                    })
                                    .await
                                    .unwrap_or(false);
                                    if pending {
                                        let short = tokio::time::Instant::now()
                                            + Duration::from_secs(5);
                                        if short < deadline {
                                            deadline = short;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                let manager = s.clone();
                match tokio::task::spawn_blocking(move || manager.scan(Path::new(""), true)).await {
                    Ok(Ok(_)) => (),
                    Ok(Err(err)) => tracing::warn!(%err, "Worktree maintenance skipped"),
                    Err(err) => tracing::warn!(%err, "Worktree maintenance worker stopped"),
                }
                delay = Duration::from_secs(30 * 60);
            }
        });
    }
}

/// Pre-starts the shared per-repo `sccache` daemon from the engine process using a
/// persistent private `TMPDIR` inside `compiler_dir`. Without this, an ACP worker
/// (whose `ScratchDir` sets an ephemeral per-session `TMPDIR` that is removed on exit)
/// would spawn the long-lived daemon with a disappearing `TMPDIR`, breaking later
/// builds with `Failed to create temp dir (os error 2)`.
#[allow(clippy::too_many_arguments)]
fn ensure_compiler_server(
    compiler_dir: &Path,
    exe: &Path,
    socket: &Path,
    tmp_dir: &Path,
    cache_dir: &Path,
    config: &Path,
    cache_size: &str,
    idle_timeout: &str,
) {
    #[cfg(not(unix))]
    {
        let _ = (
            compiler_dir,
            exe,
            socket,
            tmp_dir,
            cache_dir,
            config,
            cache_size,
            idle_timeout,
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        use std::process::{Command, Stdio};
        use std::time::Instant;

        if UnixStream::connect(socket).is_ok() {
            return;
        }
        let _lock = match lock_file(&compiler_dir.join("server.lock")) {
            Ok(f) => {
                if f.lock().is_err() {
                    return;
                }
                f
            }
            Err(err) => {
                tracing::debug!(%err, "Skipping sccache server lock");
                return;
            }
        };
        if UnixStream::connect(socket).is_ok() {
            return;
        }
        let mut cmd = Command::new(exe);
        cmd.arg("--start-server")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env_remove("SCCACHE_SERVER_PORT")
            .env("TMPDIR", tmp_dir)
            .env("TMP", tmp_dir)
            .env("TEMP", tmp_dir)
            .env("SCCACHE_DIR", cache_dir)
            .env("SCCACHE_CONF", config)
            .env("SCCACHE_SERVER_UDS", socket)
            .env("SCCACHE_CACHE_SIZE", cache_size)
            .env("SCCACHE_IDLE_TIMEOUT", idle_timeout);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                tracing::debug!(%err, exe = %exe.display(), "Could not pre-start sccache server");
                return;
            }
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() && UnixStream::connect(socket).is_err() {
                        tracing::debug!(
                            code = ?status.code(),
                            socket = %socket.display(),
                            "sccache --start-server exited non-zero"
                        );
                    }
                    return;
                }
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    tracing::debug!(
                        socket = %socket.display(),
                        "Timed out pre-starting sccache server"
                    );
                    return;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(err) => {
                    tracing::debug!(%err, "Failed waiting on sccache --start-server");
                    return;
                }
            }
        }
    }
}

fn compiler_exe() -> Option<PathBuf> {
    #[cfg(not(unix))]
    {
        None
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let is_exec = |path: &Path| {
            fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        };
        if let Some(path_env) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_env) {
                if !dir.is_absolute() {
                    continue;
                }
                let candidate = dir.join("sccache");
                if is_exec(&candidate) {
                    return Some(candidate);
                }
            }
        }
        [
            PathBuf::from("/opt/homebrew/bin/sccache"),
            PathBuf::from("/usr/local/bin/sccache"),
            crate::repos::home_dir().join(".cargo/bin/sccache"),
            PathBuf::from("/usr/bin/sccache"),
        ]
        .into_iter()
        .find(|path| is_exec(path))
    }
}

#[cfg(test)]
#[test]
fn budget_and_low_space_only_evict_to_the_needed_target() {
    assert_eq!(cleanup_target(30 * GB, 30 * GB, None), 30 * GB);
    assert_eq!(cleanup_target(31 * GB, 30 * GB, None), 27 * GB);
    assert_eq!(
        cleanup_target(10 * GB, 30 * GB, Some((500 * GB, 14 * GB))),
        9 * GB
    );
    assert_eq!(
        cleanup_target(10 * GB, 30 * GB, Some((100 * GB, 3 * GB))),
        8 * GB
    );
    assert_eq!(
        cleanup_target(10 * GB, 30 * GB, Some((100 * GB, 5 * GB))),
        10 * GB
    );
}
