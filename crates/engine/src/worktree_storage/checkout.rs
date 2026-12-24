//! This path must never call Repos::delete_worktree. A refusal by Git is final.
use super::*;
use std::collections::BTreeSet;
use std::path::Component;
use std::process::{Command, Stdio};

pub(super) const IN_PROGRESS_GIT_FILES: &[&str] = &[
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
];

pub(super) const DISPOSABLE_CACHE_DIRS: &[&str] = &[
    "target",
    ".cargo-build",
    "node_modules",
    ".next",
    ".nuxt",
    ".turbo",
    ".vite",
    ".parcel-cache",
    ".svelte-kit",
    ".astro",
    ".angular",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    ".build",
    ".gradle",
    ".cxx",
    "DerivedData",
    "CMakeFiles",
];

pub(super) fn disposable_cache_prefix(rel: &str) -> Option<PathBuf> {
    let trimmed = rel.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(name) => parts.push(name),
            Component::CurDir => continue,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    for (idx, part) in parts.iter().enumerate() {
        if let Some(name) = part.to_str() {
            if DISPOSABLE_CACHE_DIRS.contains(&name) {
                return Some(parts[..=idx].iter().collect());
            }
            if name == ".wrangler"
                && parts.get(idx + 1).and_then(|next| next.to_str()) == Some("tmp")
            {
                return Some(parts[..=idx + 1].iter().collect());
            }
        }
    }
    None
}

pub(super) fn verify_disposable_tree(root: &Path, #[cfg(unix)] root_dev: u64) -> Result<()> {
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for item in fs::read_dir(dir)? {
            let item = item?;
            let item_path = item.path();
            let meta = fs::symlink_metadata(&item_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                ensure!(
                    meta.dev() == root_dev,
                    "Mount inside disposable cache directory"
                );
            }
            // Symlinks inside disposable build/package caches (e.g. `node_modules/.bin/*`)
            // are unlinked without following by `fs::remove_dir_all`; never recurse into them.
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                dirs.push(item_path);
            } else {
                ensure!(
                    meta.is_file(),
                    "Special file inside disposable cache directory"
                );
            }
        }
    }
    Ok(())
}

pub(super) fn text(p: &Path) -> Result<&str> {
    p.to_str().context("Non-UTF8 worktree path")
}

pub(super) fn git(dir: &Path, args: &[&str]) -> Result<String> {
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
pub(super) fn common(dir: &Path) -> Result<PathBuf> {
    Ok(Path::new(&git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?)
    .canonicalize()?)
}
pub(super) fn admin(dir: &Path) -> Result<PathBuf> {
    Ok(Path::new(&git(dir, &["rev-parse", "--absolute-git-dir"])?).canonicalize()?)
}
pub(super) fn hex_head(dir: &Path, reference: &str) -> Result<String> {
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

pub(super) fn check_in_progress_git_files(admin_dir: &Path) -> Result<()> {
    for f in IN_PROGRESS_GIT_FILES {
        ensure!(
            !admin_dir.join(f).try_exists()?,
            "Git operation or private worktree configuration"
        );
    }
    Ok(())
}

pub(super) fn verify_clean_index(path: &Path) -> Result<Vec<PathBuf>> {
    let index = git(path, &["ls-files", "-v", "--stage", "-z"])?;
    let mut tracked = Vec::new();
    for line in index.split_terminator('\0') {
        let (meta, rel) = line.split_once('\t').context("Invalid git index entry")?;
        let mut parts = meta.split_whitespace();
        let tag = parts.next().unwrap_or("");
        let mode = parts.next().unwrap_or("");
        let _oid = parts.next().unwrap_or("");
        let stage = parts.next().unwrap_or("");
        ensure!(stage == "0", "Unmerged index entry in worktree: {rel}");
        let allowed = match tag {
            // Normal cached tracked files, symlinks, and gitlink submodules (`160000`).
            "H" => mode.starts_with("100") || mode == "120000" || mode == "160000",
            // Sparse-checkout skip-worktree entries (files, symlinks, submodules, sparse dirs).
            "S" => {
                mode.starts_with("100")
                    || mode == "120000"
                    || mode == "160000"
                    || mode == "040000"
            }
            // Reject assume-unchanged (`h`, `s`) and other hidden/non-clean index entries.
            _ => false,
        };
        ensure!(
            allowed,
            "Hidden or unsupported index entry ({tag} {mode}): {rel}"
        );
        tracked.push(PathBuf::from(rel));
    }
    Ok(tracked)
}

pub(super) fn resolve_disposable_cache_dirs(
    path: &Path,
    tracked: &[PathBuf],
    candidates: BTreeSet<PathBuf>,
) -> Result<Vec<PathBuf>> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut ordered: Vec<PathBuf> = candidates.into_iter().collect();
    ordered.sort_by(|a, b| {
        a.components()
            .count()
            .cmp(&b.components().count())
            .then(a.cmp(b))
    });
    let mut deduped: Vec<PathBuf> = Vec::new();
    for rel_dir in ordered {
        if !deduped.iter().any(|existing| rel_dir.starts_with(existing)) {
            deduped.push(rel_dir);
        }
    }
    #[cfg(unix)]
    let root_dev = {
        use std::os::unix::fs::MetadataExt;
        path.metadata()?.dev()
    };
    let mut to_remove = Vec::with_capacity(deduped.len());
    for rel_dir in &deduped {
        ensure!(
            !tracked.iter().any(|p| p.starts_with(rel_dir)),
            "Tracked files inside disposable cache directory"
        );
        let mut cur = path.to_path_buf();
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
            canonical.starts_with(path) && canonical == cur,
            "Disposable cache path escaped worktree"
        );
        verify_disposable_tree(
            &cur,
            #[cfg(unix)]
            root_dev,
        )?;
        to_remove.push(cur);
    }
    Ok(to_remove)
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
            pending_hibernate: None,
            branch_pruned: false,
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

    fn check_in_progress_git_files(&self) -> Result<()> {
        check_in_progress_git_files(&self.admin)
    }

    fn verify_clean_index(&self, path: &Path) -> Result<Vec<PathBuf>> {
        verify_clean_index(path)
    }

    pub(super) fn clean_head(&self, path: &Path) -> Result<String> {
        self.verify(path)?;
        self.check_in_progress_git_files()?;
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
        self.verify_clean_index(path)?;
        hex_head(path, "HEAD")
    }

    pub(super) fn clean_head_for_ephemeral(&self, path: &Path) -> Result<String> {
        self.verify(path)?;
        self.check_in_progress_git_files()?;
        let tracked = self.verify_clean_index(path)?;
        let status = git(
            path,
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
            let Some(rel) = entry.strip_prefix("!! ") else {
                bail!("Modified or untracked files");
            };
            let Some(prefix) = disposable_cache_prefix(rel) else {
                bail!("Ignored non-cache files present");
            };
            candidates.insert(prefix);
        }
        if !candidates.is_empty() {
            let to_remove = resolve_disposable_cache_dirs(path, &tracked, candidates)?;
            #[cfg(unix)]
            {
                let refs: Vec<&Path> = to_remove.iter().map(PathBuf::as_path).collect();
                policy::unused(&refs)?;
            }
            for candidate in &to_remove {
                fs::remove_dir_all(candidate)?;
            }
        }
        self.clean_head(path)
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

    pub(super) fn clean_merged_for_ephemeral(&self, path: &Path) -> Result<String> {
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
        let current = hex_head(path, "HEAD")?;
        git(path, &["merge-base", "--is-ancestor", &current, &self.base])
            .context("Branch is not merged")?;
        let head = self.clean_head_for_ephemeral(path)?;
        git(path, &["merge-base", "--is-ancestor", &head, &self.base])
            .context("Branch is not merged")?;
        Ok(head)
    }

    pub(super) fn is_commit_merged_into_base(&self, path: &Path, head: &str) -> bool {
        !self.base.is_empty()
            && self.base != format!("refs/heads/{}", self.branch)
            && git(path, &["merge-base", "--is-ancestor", head, &self.base]).is_ok()
    }

    pub(super) fn is_merged_into_base(&self, path: &Path) -> bool {
        if !path.try_exists().unwrap_or(false) {
            return false;
        }
        hex_head(path, "HEAD")
            .map(|head| self.is_commit_merged_into_base(path, &head))
            .unwrap_or(false)
    }

    pub(super) fn recovery_conflict(&self) -> Result<bool> {
        self.check_repo()?;
        self.verify_ref()?;
        if self.path.try_exists()? {
            return Ok(true);
        }
        let branch = format!("refs/heads/{}", self.branch);
        match hex_head(&self.repo, &branch) {
            Ok(actual) if actual == self.head => (),
            Err(_) if self.branch_pruned => (),
            _ => return Ok(true),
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
    pub(super) fn repo_lock_common(&self, common_dir: &Path) -> Result<File> {
        let lock = lock_file(&self.0.root.join(format!("{}.git-lock", key(common_dir))))?;
        lock.lock()?;
        Ok(lock)
    }

    fn repo_lock(&self, e: &Entry) -> Result<File> {
        self.repo_lock_common(&e.common)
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

    pub(super) fn hibernate_ephemeral_sync_with_prune(
        &self,
        path: &Path,
        allow_unmerged: bool,
        force_prune_branch: bool,
    ) -> Result<bool> {
        let Some(id) = self.find_exact(path)? else {
            return Ok(false);
        };
        self.hibernate_entry_ephemeral_sync(&id, None, allow_unmerged, false, force_prune_branch)
    }

    pub(super) fn reclaim_ephemeral_by_id_sync(
        &self,
        id: &str,
        expected_path: Option<&Path>,
    ) -> Result<bool> {
        self.hibernate_entry_ephemeral_sync(id, expected_path, false, true, false)
    }

    pub(super) fn hibernate_entry_ephemeral_sync(
        &self,
        id: &str,
        expected_path: Option<&Path>,
        allow_unmerged: bool,
        require_merged: bool,
        force_prune_branch: bool,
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
            if e.pending_hibernate.is_some() {
                e.pending_hibernate = None;
                self.save(&mut e)?;
            }
            return Ok(true);
        }
        let file = self.lease_file(&e)?;
        if file.try_lock().is_err() {
            // Active terminal/run still holds a lease — defer hibernation so the
            // maintenance pass retries automatically once the lease drops.
            if e.pending_hibernate.is_none() {
                e.pending_hibernate = Some(PendingHibernate {
                    allow_unmerged,
                    force_prune_branch,
                });
                self.save(&mut e)?;
            } else if force_prune_branch
                && let Some(pending) = e.pending_hibernate.as_mut()
                && !pending.force_prune_branch
            {
                pending.force_prune_branch = true;
                self.save(&mut e)?;
            }
            return Ok(false);
        }
        self.reconcile(&mut e)?;
        let _repo = self.repo_lock(&e)?;
        let prev_phase = e.phase.clone();
        let checkout_path = match e.phase {
            Phase::Ready => e.path.clone(),
            Phase::Staged => e.stage_path(),
            Phase::Sleeping => {
                if e.pending_hibernate.is_some() {
                    e.pending_hibernate = None;
                    self.save(&mut e)?;
                }
                return Ok(true);
            }
            _ => return Ok(false),
        };
        if !checkout_path.try_exists()? {
            self.evict_allocation(&mut e);
            e.phase = Phase::Sleeping;
            e.pending_hibernate = None;
            self.save(&mut e)?;
            return Ok(true);
        }
        let head = if require_merged {
            e.clean_merged_for_ephemeral(&checkout_path)?
        } else {
            // Even when `allow_unmerged` is true, require a verified clean worktree
            // (after removing allowlisted disposable build caches) so uncommitted or
            // untracked work is NEVER destroyed by `--force`.
            let _ = allow_unmerged;
            e.clean_head_for_ephemeral(&checkout_path)?
        };
        let is_merged = e.is_commit_merged_into_base(&checkout_path, &head);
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
        if let Err(err) = git(
            &e.repo,
            &["worktree", "remove", "--", text(&checkout_path)?],
        ) {
            // Never invoke `--force`: restore prior phase and refuse deletion if Git rejects it.
            e.phase = prev_phase;
            let _ = self.save(&mut e);
            return Err(err);
        }
        let _ = fs::remove_dir(e.stage_dir());
        e.branch_pruned = false;
        if e.base != format!("refs/heads/{}", e.branch) {
            if is_merged && git(&e.repo, &["branch", "-d", "--", &e.branch]).is_ok() {
                e.branch_pruned = true;
            } else if force_prune_branch && git(&e.repo, &["branch", "-D", "--", &e.branch]).is_ok()
            {
                e.branch_pruned = true;
            }
        }
        // Evict disposable private build cache directory if owned by this entry.
        self.evict_allocation(&mut e);
        e.phase = Phase::Sleeping;
        e.staged = Some(now_ms());
        e.pending_hibernate = None;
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
            if e.pending_hibernate.is_some() {
                e.pending_hibernate = None;
                self.save(&mut e)?;
            }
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
        e.branch_pruned = false;
        e.pending_hibernate = None;
        self.save(e)
    }

    pub(super) fn wake(&self, e: &mut Entry) -> Result<()> {
        self.reconcile(e)?;
        if e.phase == Phase::Ready {
            if e.pending_hibernate.is_some() {
                e.pending_hibernate = None;
                self.save(e)?;
            }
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
        let staged = e.phase == Phase::Staged;
        let branch_ref = format!("refs/heads/{}", e.branch);
        let recreate_branch = match hex_head(&e.repo, &branch_ref) {
            Ok(actual) => {
                ensure!(
                    actual == e.head,
                    "Branch changed. Recover the saved commit on a new branch."
                );
                false
            }
            Err(_) if !staged && e.phase == Phase::Sleeping && e.branch_pruned => true,
            Err(_) => bail!("Branch changed. Recover the saved commit on a new branch."),
        };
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
        } else if recreate_branch {
            git(
                &e.repo,
                &[
                    "worktree",
                    "add",
                    "-b",
                    &e.branch,
                    "--",
                    text(&e.path)?,
                    &e.recovery(),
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
                if e.phase == Phase::Removing {
                    e.pending_hibernate = None;
                }
                e.phase = Phase::Sleeping;
            }
            _ => bail!("Conflicting worktree paths. Review required."),
        }
        self.save(e)
    }
}
