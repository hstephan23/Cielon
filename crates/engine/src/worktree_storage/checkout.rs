//! This path must never call Repos::delete_worktree. A refusal by Git is final.
use super::*;
use std::process::{Command, Stdio};

fn text(p: &Path) -> Result<&str> {
    p.to_str().context("Non-UTF8 worktree path")
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
        ])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    crate::repos::hide_console_window(&mut cmd);
    let output = cmd.output()?;
    ensure!(
        output.status.success(),
        "Git refused {}: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?
        .trim_end_matches('\n')
        .to_owned())
}
fn common(dir: &Path) -> Result<PathBuf> {
    Ok(Path::new(&git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?)
    .canonicalize()?)
}
fn admin(dir: &Path) -> Result<PathBuf> {
    Ok(Path::new(&git(dir, &["rev-parse", "--absolute-git-dir"])?).canonicalize()?)
}
fn hex_head(dir: &Path, reference: &str) -> Result<String> {
    git(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ],
    )
}

impl Entry {
    pub(super) fn created(
        repo: &Path,
        path: &Path,
        branch: &str,
        base: &str,
        owner: &str,
    ) -> Result<Self> {
        let path = path.canonicalize()?;
        let common = common(repo)?;
        let admin = admin(&path)?;
        let listing = git(repo, &["worktree", "list", "--porcelain", "-z"])?;
        let main = listing
            .split('\0')
            .next()
            .and_then(|s| s.strip_prefix("worktree "))
            .context("Missing main checkout")?;
        let repo = Path::new(main).canonicalize()?;
        ensure!(
            repo != path && !path.starts_with(&repo) && !repo.starts_with(&path),
            "Expected a separate linked checkout"
        );
        let base = git(
            &repo,
            &[
                "rev-parse",
                "--symbolic-full-name",
                "--verify",
                "--end-of-options",
                base,
            ],
        )
        .unwrap_or_default();
        let entry = Self {
            id: new_id(),
            owner: owner.to_string(),
            identity: file_id(&path)?,
            common_identity: file_id(&common)?,
            head: hex_head(&path, "HEAD")?,
            path,
            repo,
            common,
            admin,
            branch: branch.to_owned(),
            base,
            created: now_ms(),
            pinned: false,
            archived: None,
            bindings: Default::default(),
            phase: Phase::Ready,
            staged: None,
            generation: 0,
            allocation: None,
            disposing: None,
            revision: new_id(),
            foreign_use: false,
            ephemeral: false,
        };
        entry.verify(&entry.path)?;
        Ok(entry)
    }

    pub(super) fn stage_dir(&self) -> PathBuf {
        self.path
            .with_file_name(format!(".cielon-sleep-{}", self.id))
    }

    pub(super) fn stage_path(&self) -> PathBuf {
        self.stage_dir().join("checkout")
    }
    fn recovery(&self) -> String {
        format!("refs/cielon/sleep/{}", self.id)
    }

    fn check_repo(&self) -> Result<()> {
        ensure!(
            self.repo.canonicalize()? == self.repo
                && common(&self.repo)? == self.common
                && file_id(&self.common)? == self.common_identity,
            "Repository changed"
        );
        Ok(())
    }

    pub(super) fn verify(&self, path: &Path) -> Result<()> {
        self.check_repo()?;
        ensure!(
            file_id(path)? == self.identity
                && path.join(".git").symlink_metadata()?.is_file()
                && self.admin.parent() == Some(self.common.join("worktrees").as_path())
                && admin(path)? == self.admin
                && common(path)? == self.common
                && Path::new(&git(path, &["rev-parse", "--show-toplevel"])?).canonicalize()?
                    == path,
            "Worktree identity changed"
        );
        ensure!(
            git(path, &["symbolic-ref", "HEAD"])? == format!("refs/heads/{}", self.branch),
            "Branch changed"
        );
        ensure!(
            Path::new(fs::read_to_string(self.admin.join("gitdir"))?.trim_end()).canonicalize()?
                == path.join(".git"),
            "Worktree registration changed"
        );
        ensure!(
            !self.admin.join("locked").try_exists()?,
            "Git worktree is locked"
        );
        Ok(())
    }

    pub(super) fn clean_head(&self, path: &Path) -> Result<String> {
        self.verify(path)?;
        for f in [
            "index.lock",
            "MERGE_HEAD",
            "REBASE_HEAD",
            "rebase-apply",
            "rebase-merge",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "BISECT_START",
            "sequencer",
            "config.worktree",
        ] {
            ensure!(
                !self.admin.join(f).try_exists()?,
                "Git operation or private worktree configuration"
            );
        }
        ensure!(
            git(
                path,
                &[
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--untracked-files=all",
                    "--ignored",
                    "--ignore-submodules=none"
                ]
            )?
            .is_empty(),
            "Modified, untracked or ignored files"
        );
        let index = git(path, &["ls-files", "-v", "--stage", "-z"])?;
        ensure!(
            index
                .split_terminator('\0')
                .all(|line| line.starts_with("H 100") || line.starts_with("H 120000")),
            "Submodule, sparse or hidden index entries"
        );
        hex_head(path, "HEAD")
    }

    pub(super) fn clean_merged(&self, path: &Path) -> Result<String> {
        self.verify(path)?;
        ensure!(
            (self.base.starts_with("refs/heads/") || self.base.starts_with("refs/remotes/"))
                && self.base != format!("refs/heads/{}", self.branch),
            "No integration branch"
        );
        ensure!(
            git(path, &["rev-parse", "--is-shallow-repository"])? == "false",
            "Incomplete Git history"
        );
        let head = self.clean_head(path)?;
        git(path, &["merge-base", "--is-ancestor", &head, &self.base])
            .context("Branch is not merged")?;
        Ok(head)
    }

    pub(super) fn recovery_conflict(&self) -> Result<bool> {
        self.check_repo()?;
        self.verify_ref()?;
        let branch = format!("refs/heads/{}", self.branch);
        if self.path.try_exists()?
            || hex_head(&self.repo, &branch).ok().as_ref() != Some(&self.head)
        {
            return Ok(true);
        }
        let line = format!("branch {branch}");
        Ok(git(&self.repo, &["worktree", "list", "--porcelain", "-z"])?
            .split('\0')
            .any(|field| field == line))
    }

    fn verify_ref(&self) -> Result<()> {
        ensure!(
            hex_head(&self.repo, &self.recovery())? == self.head,
            "Recovery ref changed"
        );
        Ok(())
    }

    pub(super) fn current(&self) -> PathBuf {
        if self.phase == Phase::Staged {
            self.stage_path()
        } else {
            self.path.clone()
        }
    }
}

impl Storage {
    fn repo_lock(&self, e: &Entry) -> Result<File> {
        let lock = lock_file(&self.0.root.join(format!("{}.git-lock", key(&e.common))))?;
        lock.lock()?;
        Ok(lock)
    }

    // Explicit recovery only. This returns a separate, unmanaged copy of the
    // saved commit and leaves the original path, branch and bindings alone.
    pub(super) fn recovery_copy(&self, id: &str) -> Result<(PathBuf, String)> {
        let _gate = self.gate(id)?;
        let mut e = self.get(id)?;
        ensure!(e.owner == self.owner(), "Wrong profile");
        let file = self.lease_file(&e)?;
        file.try_lock().context("Worktree in use")?;
        self.reconcile(&mut e)?;
        let _repo = self.repo_lock(&e)?;
        ensure!(
            e.phase == Phase::Sleeping && e.recovery_conflict()?,
            "Use Restore for this worktree"
        );
        let name = format!("recovered-{}", &e.id[..12]);
        let path = e.path.with_file_name(&name);
        let branch = format!("{}{name}", crate::repos::BRANCH_PREFIX);
        let parent = path.parent().context("Missing project directory")?;
        ensure!(
            parent.canonicalize()? == parent && !path.try_exists()?,
            "Recovery path already in use"
        );
        git(
            &e.repo,
            &[
                "worktree",
                "add",
                "-b",
                &branch,
                "--",
                text(&path)?,
                &e.recovery(),
            ],
        )?;
        ensure!(
            hex_head(&path, "HEAD")? == e.head,
            "Recovery copy needs review"
        );
        Ok((path, branch))
    }

    pub(super) fn stage(&self, e: &mut Entry) -> Result<()> {
        let _repo = self.repo_lock(e)?;
        ensure!(
            e.phase == Phase::Ready && !e.stage_path().try_exists()?,
            "Staging path already exists"
        );
        let head = e.clean_merged(&e.path)?;
        private_dir(&e.stage_dir())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                e.stage_dir().metadata()?.permissions().mode() & 0o077 == 0,
                "Staging directory is not private"
            );
        }
        let reference = e.recovery();
        let old = hex_head(&e.repo, &reference).unwrap_or_default();
        ensure!(old.is_empty() || old == e.head, "Unexpected recovery ref");
        git(&e.repo, &["update-ref", &reference, &head, &old])?;
        e.head = head;
        e.verify_ref()?;
        e.staged = Some(now_ms());
        e.phase = Phase::Staging;
        self.save(e)?;
        git(
            &e.repo,
            &[
                "worktree",
                "move",
                "--",
                text(&e.path)?,
                text(&e.stage_path())?,
            ],
        )?;
        ensure!(
            e.clean_merged(&e.stage_path())? == e.head,
            "Checkout changed while staging"
        );
        e.phase = Phase::Staged;
        self.save(e)
    }

    pub(super) fn hibernate_ephemeral_sync(
        &self,
        path: &Path,
        allow_unmerged: bool,
    ) -> Result<bool> {
        let Some(id) = self.find_exact(path)? else {
            return Ok(false);
        };
        self.hibernate_entry_ephemeral_sync(&id, None, allow_unmerged, false)
    }

    pub(super) fn reclaim_ephemeral_by_id_sync(
        &self,
        id: &str,
        expected_path: Option<&Path>,
    ) -> Result<bool> {
        self.hibernate_entry_ephemeral_sync(id, expected_path, false, true)
    }

    fn hibernate_entry_ephemeral_sync(
        &self,
        id: &str,
        expected_path: Option<&Path>,
        allow_unmerged: bool,
        require_merged: bool,
    ) -> Result<bool> {
        let _gate = self.gate(id)?;
        let Ok(mut e) = self.get(id) else {
            return Ok(false);
        };
        if e.owner != self.owner() || e.pinned {
            return Ok(false);
        }
        if let Some(expected) = expected_path {
            let matches = e.path == expected
                || expected
                    .canonicalize()
                    .ok()
                    .is_some_and(|canonical| e.path == canonical);
            if !matches {
                return Ok(false);
            }
        }
        if e.phase == Phase::Sleeping {
            return Ok(true);
        }
        let file = self.lease_file(&e)?;
        if file.try_lock().is_err() {
            // Active terminal/run still holds a lease — skip without disrupting live work.
            return Ok(false);
        }
        self.reconcile(&mut e)?;
        let _repo = self.repo_lock(&e)?;
        let prev_phase = e.phase.clone();
        let checkout_path = match e.phase {
            Phase::Ready => e.path.clone(),
            Phase::Staged => e.stage_path(),
            Phase::Sleeping => return Ok(true),
            _ => return Ok(false),
        };
        if !checkout_path.try_exists()? {
            self.evict_allocation(&mut e);
            e.phase = Phase::Sleeping;
            self.save(&mut e)?;
            return Ok(true);
        }
        let head = if require_merged {
            e.clean_merged(&checkout_path)?
        } else {
            // Even when `allow_unmerged` is true, require a verified clean worktree so
            // uncommitted or untracked work is NEVER destroyed by `--force`.
            let _ = allow_unmerged;
            e.clean_head(&checkout_path)?
        };
        let reference = e.recovery();
        let old = hex_head(&e.repo, &reference).unwrap_or_default();
        if old.is_empty() {
            git(&e.repo, &["update-ref", &reference, &head])?;
        } else if old != head {
            git(&e.repo, &["update-ref", &reference, &head, &old])?;
        }
        e.head = head;
        e.verify_ref()?;
        e.phase = Phase::Removing;
        self.save(&mut e)?;
        if let Err(err) = git(&e.repo, &["worktree", "remove", "--", text(&checkout_path)?]) {
            // Never invoke `--force`: restore prior phase and refuse deletion if Git rejects it.
            e.phase = prev_phase;
            let _ = self.save(&mut e);
            return Err(err);
        }
        let _ = fs::remove_dir(e.stage_dir());
        // Evict disposable private build cache directory if owned by this entry.
        self.evict_allocation(&mut e);
        e.phase = Phase::Sleeping;
        e.staged = Some(now_ms());
        self.save(&mut e)?;
        Ok(true)
    }

    fn evict_allocation(&self, e: &mut Entry) {
        let Some(expected) = e.allocation.as_deref() else {
            return;
        };
        let build_dir = self.allocation(e, e.generation);
        let removed_or_absent = if build_dir.try_exists().unwrap_or(false) {
            file_id(&build_dir).ok().as_deref() == Some(expected)
                && fs::remove_dir_all(&build_dir).is_ok()
        } else {
            true
        };
        if removed_or_absent {
            e.generation += 1;
            e.allocation = None;
        }
    }

    pub(super) fn restore_ephemeral_sync(&self, path: &Path) -> Result<PathBuf> {
        let Some(id) = self.find(path)? else {
            bail!("Worktree is not tracked in worktree-storage");
        };
        let _gate = self.gate(&id)?;
        let mut e = self.get(&id)?;
        ensure!(e.owner == self.owner(), "Wrong profile");
        if e.phase == Phase::Ready && e.path.try_exists()? {
            return Ok(e.path);
        }
        let file = self.lease_file(&e)?;
        file.try_lock().context("Worktree is in use")?;
        match self.wake(&mut e) {
            Ok(()) => Ok(e.path),
            Err(_) => {
                drop(file);
                drop(_gate);
                let (recovered, _) = self.recovery_copy(&id)?;
                Ok(recovered)
            }
        }
    }

    pub(super) fn hibernate(&self, e: &mut Entry) -> Result<()> {
        let _repo = self.repo_lock(e)?;
        ensure!(
            e.phase == Phase::Staged && e.staged.is_some_and(|at| now_ms() - at >= DAY),
            "Undo period still active"
        );
        let path = e.stage_path();
        ensure!(
            !e.path.try_exists()? && e.clean_merged(&path)? == e.head,
            "Staged files or original path changed"
        );
        e.verify_ref()?;
        policy::unused(&[path.as_path()])?;
        e.phase = Phase::Removing;
        self.save(e)?;
        // Git's own refusal is an additional guard. Git can remove ignored files,
        // so repeat the complete check after the journal write.
        ensure!(e.clean_merged(&path)? == e.head, "Staged checkout changed");
        git(&e.repo, &["worktree", "remove", "--", text(&path)?])?;
        ensure!(
            !path.try_exists()? && !e.admin.try_exists()?,
            "Git left staged files"
        );
        let _ = fs::remove_dir(e.stage_dir()); // only an empty private staging folder
        e.phase = Phase::Sleeping;
        self.save(e)
    }

    fn finish_wake(&self, e: &mut Entry) -> Result<()> {
        ensure!(
            hex_head(&e.path, "HEAD")? == e.head,
            "Restored commit differs from recovery ref"
        );
        e.identity = file_id(&e.path)?;
        e.admin = admin(&e.path)?;
        for relative in e.bindings.values() {
            ensure!(
                e.path.join(relative).canonicalize()?.starts_with(&e.path),
                "The chat's subdirectory is unavailable or outside the checkout"
            );
        }
        e.verify(&e.path)?;
        let mut hash = Sha256::new();
        hash.update(self.0.device.as_bytes());
        hash.update([0]);
        hash.update(text(&e.admin)?.as_bytes());
        if let Some(rebind) = self.0.rebind.get() {
            rebind(&e.path, &format!("{:x}", hash.finalize()))?;
        }
        let _ = fs::remove_dir(e.stage_dir());
        e.phase = Phase::Ready;
        e.archived = None;
        e.staged = None;
        self.save(e)
    }

    pub(super) fn wake(&self, e: &mut Entry) -> Result<()> {
        self.reconcile(e)?;
        if e.phase == Phase::Ready {
            return Ok(());
        }
        let _repo = self.repo_lock(e)?;
        e.check_repo()?;
        e.verify_ref()?;
        ensure!(
            !e.path.try_exists()?
                && e.path
                    .parent()
                    .is_some_and(|p| p.canonicalize().is_ok_and(|x| x == p)),
            "Restore path occupied or moved. Review the saved commit."
        );
        ensure!(
            hex_head(&e.repo, &format!("refs/heads/{}", e.branch))? == e.head,
            "Branch changed. Recover the saved commit on a new branch."
        );
        let staged = e.phase == Phase::Staged;
        if staged {
            e.verify(&e.stage_path())?;
        } else {
            ensure!(
                e.phase == Phase::Sleeping
                    && !e.stage_path().try_exists()?
                    && !e.recovery_conflict()?,
                "Worktree state needs review"
            );
        }
        e.phase = Phase::Restoring;
        self.save(e)?;
        if staged {
            git(
                &e.repo,
                &[
                    "worktree",
                    "move",
                    "--",
                    text(&e.stage_path())?,
                    text(&e.path)?,
                ],
            )?;
        } else {
            // Git refuses branches in use elsewhere. Never force, reset, or
            // fall back to the repository checkout.
            git(
                &e.repo,
                &["worktree", "add", "--", text(&e.path)?, &e.branch],
            )?;
        }
        self.finish_wake(e)
    }

    // Reconcile interrupted moves by evidence, never by the age of a lock.
    pub(super) fn reconcile(&self, e: &mut Entry) -> Result<()> {
        if matches!(e.phase, Phase::Ready | Phase::Sleeping | Phase::Staged) {
            return Ok(());
        }
        let _repo = self.repo_lock(e)?;
        e.check_repo()?;
        e.verify_ref()?;
        match (e.path.try_exists()?, e.stage_path().try_exists()?) {
            (true, false) if e.phase == Phase::Restoring => return self.finish_wake(e),
            (true, false) if e.phase == Phase::Staging => {
                e.verify(&e.path)?;
                e.phase = Phase::Ready;
                e.staged = None;
            }
            (false, true) => {
                e.verify(&e.stage_path())?;
                e.phase = Phase::Staged;
            }
            (false, false)
                if matches!(e.phase, Phase::Removing | Phase::Restoring)
                    && !e.admin.try_exists()? =>
            {
                e.phase = Phase::Sleeping;
            }
            _ => bail!("Conflicting worktree paths. Review required."),
        }
        self.save(e)
    }
}
