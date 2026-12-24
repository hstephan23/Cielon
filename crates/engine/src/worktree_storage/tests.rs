#![cfg(unix)]

use super::policy::Request;
use super::*;
use serde_json::Value;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().into()
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
    tree: PathBuf,
    storage: Storage,
    busy: Arc<AtomicBool>,
    archived: Arc<AtomicBool>,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-b", "main"]);
        fs::write(repo.join("source"), "first").unwrap();
        fs::write(repo.join(".gitignore"), ".env\ntarget/\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "base"]);
        let tree = root.join("trees/repo/task");
        let storage = Storage::new(&root, "test");
        let busy = Arc::new(AtomicBool::new(false));
        let archived = Arc::new(AtomicBool::new(true));
        Self::attach(&storage, &root, busy.clone(), archived.clone());
        storage
            .configure(Settings {
                enabled: true,
                hibernate: true,
                compiler_cache: false,
                ..Default::default()
            })
            .unwrap();
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "zeron/task",
                tree.to_str().unwrap(),
                "main",
            ],
        );
        storage.track(&repo, &tree, "zeron/task", "main").unwrap();
        Self {
            _tmp: tmp,
            root,
            repo,
            tree,
            storage,
            busy,
            archived,
        }
    }

    fn attach(storage: &Storage, root: &Path, busy: Arc<AtomicBool>, archived: Arc<AtomicBool>) {
        storage.attach(
            root,
            Box::new(move |_, _| {
                Ok(Activity {
                    titles: vec![],
                    bindings: BTreeMap::from([("chat".into(), PathBuf::new())]),
                    archived: archived.load(Ordering::SeqCst),
                    busy: busy.load(Ordering::SeqCst),
                })
            }),
            Box::new(|_, hash| {
                assert_eq!(hash.len(), 64);
                Ok(())
            }),
        );
    }
    fn entry(&self) -> Entry {
        self.storage
            .entries()
            .unwrap()
            .into_iter()
            .find(|e| e.path == self.tree)
            .unwrap()
    }
    fn age(&self, days: i64) {
        let mut e = self.entry();
        e.created = now_ms() - days * DAY;
        e.archived = Some(e.created);
        e.bindings.insert("chat".into(), PathBuf::new());
        self.storage
            .lease_file(&e)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_millis(e.created as u64))
            .unwrap();
        self.storage.save(&mut e).unwrap();
    }
    async fn preview(&self) -> Value {
        let result = self
            .storage
            .request(self.root.join("trees"), Request::Preview)
            .await
            .unwrap();
        result["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["path"] == self.tree.to_str().unwrap())
            .unwrap()
            .clone()
    }
    async fn apply(&self, row: &Value) -> Result<Value, EngineError> {
        let token = row["token"]
            .as_str()
            .unwrap_or_else(|| panic!("No cleanup action: {row}"));
        self.storage
            .request(
                self.root.join("trees"),
                Request::Apply {
                    token: token.into(),
                },
            )
            .await
    }
    async fn stage(&self) {
        self.age(8);
        let row = self.preview().await;
        assert_eq!(row["action"], "Stage", "{row}");
        self.apply(&row).await.unwrap();
        assert_eq!(self.entry().phase, Phase::Staged);
        assert!(!self.tree.exists());
    }
    async fn sleep(&self) {
        self.stage().await;
        assert!(self.preview().await["token"].is_null());
        let mut e = self.entry();
        e.staged = Some(now_ms() - 2 * DAY);
        self.storage.save(&mut e).unwrap();
        self.apply(&self.preview().await).await.unwrap();
        assert_eq!(self.entry().phase, Phase::Sleeping);
    }
    fn output(&self) -> PathBuf {
        let launch = self.storage.acquire(&self.tree, true).unwrap();
        let path = PathBuf::from(&launch.env["CARGO_BUILD_BUILD_DIR"])
            .parent()
            .unwrap()
            .to_owned();
        fs::write(path.join("object"), vec![42; 16384]).unwrap();
        path
    }
}

#[tokio::test]
async fn defaults_are_smart_on_and_discovery_never_adopts_existing_checkouts() {
    let defaults = Settings::default();
    assert_eq!(
        defaults,
        Settings {
            enabled: true,
            budget_gb: 30,
            idle_hours: 24,
            hibernate: true,
            archive_days: 7,
            compiler_cache: true,
            pool_enabled: true,
            pool_size: 4,
        }
    );

    // Older serialized Settings JSON without poolEnabled/poolSize deserializes cleanly.
    let legacy: Settings = serde_json::from_str(
        r#"{"enabled":true,"budgetGb":30,"idleHours":24,"hibernate":true,"archiveDays":7,"compilerCache":true}"#,
    )
    .expect("legacy settings JSON must deserialize");
    assert_eq!(legacy, defaults);

    let f = Fixture::new();
    // Pool size bounds validation: 1..=16 only.
    assert!(
        f.storage
            .configure(Settings {
                pool_size: 0,
                ..Default::default()
            })
            .is_err()
    );
    assert!(
        f.storage
            .configure(Settings {
                pool_size: 17,
                ..Default::default()
            })
            .is_err()
    );
    f.storage
        .configure(Settings {
            pool_size: 16,
            ..Default::default()
        })
        .unwrap();
    f.storage
        .configure(Settings {
            enabled: true,
            hibernate: true,
            compiler_cache: false,
            ..Default::default()
        })
        .unwrap();
    let data = f.root.join("other-data");
    fs::create_dir(&data).unwrap();
    let s = Storage::new(&data, "device");
    assert_eq!(s.settings().unwrap(), defaults);

    // Discovery via Preview never adopts existing checkouts, even with defaults enabled.
    let v = s
        .request(f.root.join("trees"), Request::Preview)
        .await
        .unwrap();
    assert_eq!(v["rows"][0]["phase"], "Unmanaged");
    for p in [&f.repo, &f.tree] {
        assert!(s.acquire(p, true).unwrap().env.is_empty());
    }
    assert!(s.entries().unwrap().is_empty());

    // Explicitly disabling prevents tracking new checkouts.
    s.configure(Settings {
        enabled: false,
        compiler_cache: false,
        ..Default::default()
    })
    .unwrap();
    s.track(&f.repo, &f.tree, "zeron/task", "main").unwrap();
    assert!(s.entries().unwrap().is_empty());
}

#[tokio::test]
async fn active_readers_new_runs_and_pins_invalidate_previews() {
    let f = Fixture::new();
    let cache = f.output();
    let row = f.preview().await;
    let live = f.storage.acquire(&f.tree, true).unwrap();
    let reader = f.storage.acquire(&f.tree, false).unwrap();
    assert!(f.apply(&row).await.is_err());
    drop(live);
    assert!(f.preview().await["token"].is_null());
    drop(reader);
    let row = f.preview().await;
    let id = f.entry().id;
    f.storage
        .request(f.root.clone(), Request::Pin { id, pinned: true })
        .await
        .unwrap();
    assert!(f.apply(&row).await.is_err());
    assert_eq!(f.preview().await["reason"], "Pinned");
    assert!(cache.is_dir());
}

#[tokio::test]
async fn clear_rotates_only_one_private_cache_and_retains_dirty_source() {
    let f = Fixture::new();
    let cache = f.output();
    let second = f.tree.with_file_name("other");
    git(
        &f.repo,
        &[
            "worktree",
            "add",
            "-b",
            "zeron/other",
            second.to_str().unwrap(),
            "main",
        ],
    );
    f.storage
        .track(&f.repo, &second, "zeron/other", "main")
        .unwrap();
    let live = f.storage.acquire(&second, true).unwrap();
    let other = Path::new(&live.env["CARGO_BUILD_BUILD_DIR"])
        .parent()
        .unwrap();
    assert_ne!(cache, other);
    fs::write(other.join("running"), "ok").unwrap();
    fs::write(f.tree.join("source"), "uncommitted").unwrap();
    fs::write(f.tree.join(".env"), "preserve").unwrap();
    let row = f.preview().await;
    assert_eq!(row["action"], "Clear", "{row}");
    f.apply(&row).await.unwrap();
    assert!(f.apply(&row).await.is_err());
    assert!(!cache.exists());
    assert!(other.join("running").exists());
    assert_eq!(
        fs::read_to_string(f.tree.join("source")).unwrap(),
        "uncommitted"
    );
    assert!(f.tree.join(".env").exists());
    assert_ne!(f.output(), cache);
}

#[tokio::test]
async fn sleeping_checkout_survives_restart_and_simultaneous_wakes() {
    let f = Fixture::new();
    let head = git(&f.tree, &["rev-parse", "HEAD"]);
    f.sleep().await;
    assert_eq!(git(&f.repo, &["rev-parse", "zeron/task"]), head);
    let reopened = Storage::new(&f.root, "test");
    Fixture::attach(&reopened, &f.root, f.busy.clone(), f.archived.clone());
    let (one, two) = tokio::join!(
        reopened.for_path(&f.tree, false),
        reopened.for_path(&f.tree, false)
    );
    assert!(one.unwrap().lease.is_some());
    assert!(two.unwrap().lease.is_some());
    assert_eq!(git(&f.tree, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&f.tree, &["branch", "--show-current"]), "zeron/task");
    assert_eq!(f.entry().phase, Phase::Ready);
}

#[tokio::test]
async fn restore_does_not_overwrite_a_moved_branch_or_occupied_path() {
    let f = Fixture::new();
    f.sleep().await;
    fs::create_dir(&f.tree).unwrap();
    assert!(f.storage.acquire(&f.tree, true).is_err());
    fs::remove_dir(&f.tree).unwrap();
    git(&f.repo, &["commit", "--allow-empty", "-m", "change"]);
    git(&f.repo, &["branch", "-f", "zeron/task", "HEAD"]);
    assert!(f.storage.acquire(&f.tree, true).is_err());
    assert!(!f.tree.exists());
    let conflict = f.preview().await;
    assert_eq!(conflict["canRecover"], true);
    let result = f
        .storage
        .request(f.root.clone(), Request::Recover { id: f.entry().id })
        .await
        .unwrap();
    let copy = Path::new(result["recovered"][0].as_str().unwrap());
    assert_eq!(git(copy, &["rev-parse", "HEAD"]), f.entry().head);
    assert_ne!(copy, f.tree);
    assert_eq!(f.entry().phase, Phase::Sleeping);
    assert_eq!(
        git(&f.repo, &["rev-parse", "zeron/task"]),
        git(&f.repo, &["rev-parse", "main"])
    );
    assert_eq!(
        git(
            &f.repo,
            &["rev-parse", &format!("refs/cielon/sleep/{}", f.entry().id)]
        ),
        f.entry().head
    );
}

#[tokio::test]
async fn late_writes_in_staging_block_removal_and_restore_with_changes() {
    let f = Fixture::new();
    f.stage().await;
    let mut e = f.entry();
    fs::write(e.stage_path().join(".env"), "keep").unwrap();
    e.staged = Some(now_ms() - 2 * DAY);
    f.storage.save(&mut e).unwrap();
    assert!(f.preview().await["token"].is_null());
    f.storage.acquire(&f.tree, false).unwrap();
    assert_eq!(fs::read_to_string(f.tree.join(".env")).unwrap(), "keep");
}

#[tokio::test]
async fn archive_requires_no_live_chat_or_queue_and_a_clean_merged_branch() {
    let f = Fixture::new();
    f.age(8);
    let row = f.preview().await;
    f.busy.store(true, Ordering::SeqCst);
    assert!(f.apply(&row).await.is_err());
    f.busy.store(false, Ordering::SeqCst);
    f.archived.store(false, Ordering::SeqCst);
    assert!(f.preview().await["token"].is_null());
    f.archived.store(true, Ordering::SeqCst);
    f.age(8);
    fs::write(f.tree.join(".env"), "ignored").unwrap();
    assert!(f.preview().await["token"].is_null());
    fs::remove_file(f.tree.join(".env")).unwrap();
    git(&f.tree, &["commit", "--allow-empty", "-m", "unmerged"]);
    assert!(f.preview().await["token"].is_null());
    assert!(f.tree.is_dir());
}

#[test]
fn open_paths_are_detected_with_and_without_lsof_descriptor_fields() {
    let paths = &[Path::new("/cache/build")];
    for output in [
        &b"p1\0\nn/tmp\0\nn/cache/build/object\0\n"[..],
        &b"p1\0\nfcwd\0n/tmp\0\nf4\0n/cache/build/object\0\n"[..],
        &b"p1\0\nn/tmp\0\nn/cache/build/line\nbreak\0\n"[..],
        &b"p1\0\nf4\0\n"[..],
    ] {
        assert!(policy::check_open_paths(output, paths).is_err());
    }
    assert!(policy::check_open_paths(b"p1\0\nn/cache/build-other/object\0\n", paths).is_ok());
}

#[tokio::test]
async fn symlink_replacement_and_open_files_block_clear() {
    let f = Fixture::new();
    let cache = f.output();
    let file = File::open(cache.join("object")).unwrap();
    assert!(f.preview().await["token"].is_null());
    drop(file);
    let row = f.preview().await;
    fs::rename(&cache, cache.with_extension("original")).unwrap();
    std::os::unix::fs::symlink(&f.repo, &cache).unwrap();
    assert!(f.apply(&row).await.is_err());
    assert!(f.repo.join("source").exists());
}

#[tokio::test]
async fn real_build_routes_intermediates_and_preserves_deliverables() {
    let f = Fixture::new();
    let launch = f.storage.acquire(&f.tree, true).unwrap();
    let base = Path::new(&launch.env["CARGO_BUILD_BUILD_DIR"])
        .parent()
        .unwrap();
    for name in ["one", "two"] {
        let path = f.tree.join(name);
        fs::create_dir_all(path.join("src")).unwrap();
        fs::write(
            path.join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n"),
        )
        .unwrap();
        fs::write(path.join("src/main.rs"), "fn main(){}").unwrap();
        let status = Command::new(env!("CARGO"))
            .current_dir(&path)
            .args(["build", "--offline", "--quiet"])
            .env_remove("CARGO_TARGET_DIR")
            .envs(&launch.env)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(path.join("target/debug").join(name).is_file());
    }
    let hash_dirs = fs::read_dir(base)
        .unwrap()
        .flatten()
        .map(|d| fs::read_dir(d.path()).unwrap().count())
        .sum::<usize>();
    assert_eq!(hash_dirs, 2);
    drop(launch);
    f.apply(&f.preview().await).await.unwrap();
    assert!(f.tree.join("one/target/debug/one").exists());
    assert!(f.tree.join("two/target/debug/two").exists());
}

#[test]
fn automatic_sweeps_respect_expiry_pause_and_active_leases() {
    let f = Fixture::new();
    let cache = f.output();
    f.storage.scan(&f.root, true).unwrap();
    assert!(cache.exists());
    let live = f.storage.acquire(&f.tree, false).unwrap();
    f.age(3);
    f.storage.scan(&f.root, true).unwrap();
    assert!(cache.exists());
    drop(live);
    f.age(3);
    f.storage
        .configure(Settings {
            enabled: false,
            compiler_cache: false,
            ..Default::default()
        })
        .unwrap();
    f.storage.scan(&f.root, true).unwrap();
    assert!(cache.exists());
    f.storage
        .configure(Settings {
            enabled: true,
            compiler_cache: false,
            ..Default::default()
        })
        .unwrap();
    f.storage.scan(&f.root, true).unwrap();
    assert!(!cache.exists());
    assert!(f.tree.join("source").exists());
}

#[test]
fn pressure_evicts_the_oldest_eligible_cache_and_stops_below_the_target() {
    let f = Fixture::new();
    let oldest = f.output();
    f.age(1);
    let tree = f.tree.with_file_name("second");
    git(
        &f.repo,
        &[
            "worktree",
            "add",
            "-b",
            "cielon/second",
            tree.to_str().unwrap(),
            "main",
        ],
    );
    f.storage
        .track(&f.repo, &tree, "cielon/second", "main")
        .unwrap();
    let new = f.storage.acquire(&tree, true).unwrap();
    let newer = PathBuf::from(&new.env["CARGO_BUILD_BUILD_DIR"])
        .parent()
        .unwrap()
        .to_owned();
    fs::write(newer.join("object"), vec![43; 16384]).unwrap();
    drop(new);
    let settings = f.storage.settings().unwrap();
    let total = f.storage.scan(&f.root, true).unwrap()["bytes"]
        .as_u64()
        .unwrap();
    assert!(total > 0);
    f.storage
        .scan_to(&f.root, true, settings, total * 3 / 4)
        .unwrap();
    assert!(!oldest.exists());
    assert!(newer.exists());
}

#[test]
fn interrupted_disposal_can_resume_without_touching_new_output() {
    let f = Fixture::new();
    let cache = f.output();
    let mut e = f.entry();
    let discard = f.storage.trash(&e, e.generation);
    e.disposing = Some((e.generation, e.allocation.clone().unwrap()));
    f.storage.save(&mut e).unwrap();
    fs::rename(&cache, &discard).unwrap();
    e.generation += 1;
    e.allocation = None;
    f.storage.save(&mut e).unwrap();
    let fresh = f.output();
    f.storage.scan(&f.root, true).unwrap();
    assert!(!discard.exists());
    assert!(fresh.join("object").is_file());
    assert!(f.entry().disposing.is_none());
}

#[tokio::test]
async fn interruption_after_git_move_and_renamed_branch_are_recoverable() {
    let f = Fixture::new();
    git(&f.tree, &["branch", "-m", "cielon/named"]);
    f.storage
        .renamed(&f.tree, "zeron/task", "cielon/named")
        .unwrap();
    f.stage().await;
    assert!(f.storage.reserved(&f.tree).unwrap());
    let mut entry = f.entry();
    assert!(f.storage.acquire(&entry.stage_path(), false).is_err());
    entry.phase = Phase::Staging;
    f.storage.save(&mut entry).unwrap();
    f.storage.acquire(&f.tree, false).unwrap();
    assert_eq!(git(&f.tree, &["branch", "--show-current"]), "cielon/named");
    assert_eq!(f.entry().phase, Phase::Ready);
}

#[tokio::test]
async fn background_command_retains_lease_and_inherits_build_path() {
    let f = Fixture::new();
    let cache = f.output();
    let commands = crate::commands::Commands::with_shell("/bin/sh".to_owned());
    commands.set_storage(f.storage.clone());
    let started = commands
        .start(
            f.tree.to_str().unwrap(),
            "printf '%s' \"$CARGO_BUILD_BUILD_DIR\" > active; sleep 30",
            None,
        )
        .unwrap();
    for _ in 0..100 {
        if f.tree.join("active").is_file() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let row = f.preview().await;
    commands.stop(&started.id).await.unwrap();
    assert!(row["token"].is_null());
    assert!(row["reason"].as_str().unwrap().contains("In use"));
    assert_eq!(
        fs::read_to_string(f.tree.join("active")).unwrap(),
        cache.join("{workspace-path-hash}").to_str().unwrap()
    );
}

#[tokio::test]
async fn hibernate_ephemeral_never_deletes_dirty_worktree_or_matches_subdirectory() {
    let f = Fixture::new();
    let sub = f.tree.join("nested/sub");
    fs::create_dir_all(&sub).unwrap();
    let dirty_file = f.tree.join("untracked-notes.txt");
    fs::write(&dirty_file, "important uncommitted work").unwrap();

    // Passing a subdirectory MUST NOT match or hibernate the enclosing worktree.
    assert!(!f.storage.hibernate_ephemeral(&sub, false).await.unwrap());
    assert!(!f.storage.hibernate_ephemeral(&sub, true).await.unwrap());
    assert!(f.tree.exists());
    assert!(dirty_file.exists());

    // Dirty worktree with allow_unmerged=false AND allow_unmerged=true MUST both fail
    // without `--force` deleting any uncommitted files.
    for allow_unmerged in [false, true] {
        let err = f.storage.hibernate_ephemeral(&f.tree, allow_unmerged).await;
        assert!(
            err.is_err(),
            "expected dirty worktree to refuse hibernation (allow_unmerged={allow_unmerged})"
        );
        assert!(f.tree.exists());
        assert_eq!(
            fs::read_to_string(&dirty_file).unwrap(),
            "important uncommitted work"
        );
        assert_eq!(f.entry().phase, Phase::Ready);
    }

    // Once clean (even with an unmerged commit), allow_unmerged=true hibernates cleanly
    // without `--force` and preserves the commit in the recovery ref.
    fs::remove_file(&dirty_file).unwrap();
    fs::write(f.tree.join("committed.txt"), "unmerged commit").unwrap();
    git(&f.tree, &["add", "committed.txt"]);
    git(&f.tree, &["commit", "-m", "unmerged work"]);
    assert!(f.storage.hibernate_ephemeral(&f.tree, true).await.unwrap());
    assert!(!f.tree.exists());
    assert_eq!(f.entry().phase, Phase::Sleeping);

    let restored = f.storage.restore_ephemeral(&f.tree).await.unwrap();
    assert_eq!(restored, f.tree);
    assert_eq!(
        fs::read_to_string(f.tree.join("committed.txt")).unwrap(),
        "unmerged commit"
    );
}

#[tokio::test]
async fn register_ephemeral_returns_existing_id_when_worktree_already_registered() {
    let f = Fixture::new();
    let existing_id = f.entry().id.clone();

    // Re-registering an already-tracked worktree (as happens when global worktree storage
    // is enabled during `create_worktree` + `create_navigator_worktree`) MUST return the
    // existing managed ID instead of failing the UNIQUE(path) constraint and mark it ephemeral.
    assert!(!f.entry().ephemeral);
    let again = f
        .storage
        .register_ephemeral(&f.repo, &f.tree, "zeron/task", "main")
        .await
        .expect("duplicate register_ephemeral should succeed");
    assert_eq!(again, existing_id);
    assert!(f.entry().ephemeral);

    // A second ephemeral registration also returns the exact same ID.
    let third = f
        .storage
        .register_ephemeral(&f.repo, &f.tree, "zeron/task", "main")
        .await
        .expect("repeated register_ephemeral should be idempotent");
    assert_eq!(third, existing_id);
}

#[tokio::test]
async fn reclaim_ephemeral_by_id_requires_clean_merged_exact_path_and_never_forces() {
    let f = Fixture::new();
    let id = f.entry().id.clone();

    // Mismatched expected path must not touch the worktree.
    let wrong = f.tree.with_file_name("other-worktree");
    assert!(
        !f.storage
            .reclaim_ephemeral_by_id(&id, Some(&wrong))
            .await
            .unwrap()
    );
    assert!(f.tree.exists());

    // Dirty file prevents reclamation (never uses --force).
    let dirty = f.tree.join("wip.txt");
    fs::write(&dirty, "draft").unwrap();
    assert!(
        f.storage
            .reclaim_ephemeral_by_id(&id, Some(&f.tree))
            .await
            .is_err()
    );
    assert!(dirty.exists());
    assert_eq!(f.entry().phase, Phase::Ready);
    fs::remove_file(&dirty).unwrap();

    // Unmerged commit prevents reclamation (require_merged=true).
    fs::write(f.tree.join("committed.txt"), "unmerged").unwrap();
    git(&f.tree, &["add", "committed.txt"]);
    git(&f.tree, &["commit", "-m", "unmerged commit"]);
    assert!(
        f.storage
            .reclaim_ephemeral_by_id(&id, Some(&f.tree))
            .await
            .is_err()
    );
    assert!(f.tree.exists());
    assert_eq!(f.entry().phase, Phase::Ready);

    // Reset back to main so the checkout is clean and merged -> reclaim succeeds cleanly.
    git(&f.tree, &["reset", "--hard", "main"]);
    assert!(
        f.storage
            .reclaim_ephemeral_by_id(&id, Some(&f.tree))
            .await
            .unwrap()
    );
    assert!(!f.tree.exists());
    assert_eq!(f.entry().phase, Phase::Sleeping);

    // Restoring from recovery ref brings the worktree back.
    let restored = f.storage.restore_ephemeral(&f.tree).await.unwrap();
    assert_eq!(restored, f.tree);
    assert!(f.tree.exists());
}

static COMPILER_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct EnvGuard {
    saved: Vec<(std::ffi::OsString, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn new() -> Self {
        Self { saved: Vec::new() }
    }

    fn set(&mut self, key: impl AsRef<std::ffi::OsStr>, value: impl AsRef<std::ffi::OsStr>) {
        let key = key.as_ref().to_os_string();
        if !self.saved.iter().any(|(k, _)| k == &key) {
            self.saved.push((key.clone(), std::env::var_os(&key)));
        }
        unsafe { std::env::set_var(&key, value) };
    }

    fn clear_compiler_overrides(&mut self) {
        let keys: Vec<_> = std::env::vars_os()
            .filter_map(|(k, _)| {
                let s = k.to_string_lossy();
                (s.starts_with("SCCACHE_")
                    || s.starts_with("AWS_")
                    || matches!(
                        s.as_ref(),
                        "RUSTC_WRAPPER"
                            | "RUSTC_WORKSPACE_WRAPPER"
                            | "CARGO_BUILD_RUSTC_WRAPPER"
                            | "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"
                            | "CARGO_BUILD_BUILD_DIR"
                            | "CARGO_INCREMENTAL"
                    ))
                .then_some(k)
            })
            .collect();
        for key in keys {
            if !self.saved.iter().any(|(k, _)| k == &key) {
                self.saved.push((key.clone(), std::env::var_os(&key)));
            }
            unsafe { std::env::remove_var(&key) };
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, prev) in self.saved.iter().rev() {
            match prev {
                Some(v) => unsafe { std::env::set_var(key, v) },
                None => unsafe { std::env::remove_var(key) },
            }
        }
    }
}

fn create_stub_sccache(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin_dir = dir.join("stub-bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let stub = bin_dir.join("sccache");
    fs::write(&stub, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    stub
}

#[tokio::test]
async fn ephemeral_worktree_gets_sccache_env_when_storage_disabled_and_non_ephemeral_does_not() {
    let _lock = COMPILER_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let stub = create_stub_sccache(&root);
    let stub_dir = stub.parent().unwrap();
    let cargo_home = root.join("cargo-home");
    fs::create_dir_all(&cargo_home).unwrap();

    let mut env_guard = EnvGuard::new();
    env_guard.clear_compiler_overrides();
    env_guard.set("CARGO_HOME", &cargo_home);
    let mut new_path = std::ffi::OsString::from(stub_dir);
    if let Some(existing) = std::env::var_os("PATH") {
        new_path.push(":");
        new_path.push(existing);
    }
    env_guard.set("PATH", &new_path);

    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("source"), "first").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let storage = Storage::new(&root, "test");
    Fixture::attach(
        &storage,
        &root,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );

    // Track a regular (non-ephemeral) worktree while enabled, then disable storage (default).
    storage
        .configure(Settings {
            enabled: true,
            compiler_cache: false,
            ..Default::default()
        })
        .unwrap();
    let regular_tree = root.join("trees/repo/regular");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "cielon/regular",
            regular_tree.to_str().unwrap(),
            "main",
        ],
    );
    storage
        .track(&repo, &regular_tree, "cielon/regular", "main")
        .unwrap();
    let disabled = Settings {
        enabled: false,
        compiler_cache: false,
        ..Default::default()
    };
    storage.configure(disabled.clone()).unwrap();
    assert_eq!(storage.settings().unwrap(), disabled);

    // Register two ephemeral worktrees while storage is disabled (enabled: false, compiler_cache: false).
    let eph1 = root.join("trees/repo/eph1");
    let eph2 = root.join("trees/repo/eph2");
    for (tree, branch) in [(&eph1, "cielon/eph1"), (&eph2, "cielon/eph2")] {
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                branch,
                tree.to_str().unwrap(),
                "main",
            ],
        );
        storage
            .register_ephemeral(&repo, tree, branch, "main")
            .await
            .unwrap();
    }

    // Non-ephemeral worktree with enabled=false gets NO build or sccache env vars.
    let regular_launch = storage.for_path(&regular_tree, true).await.unwrap();
    assert!(
        regular_launch.env.is_empty(),
        "non-ephemeral worktree with disabled storage should not receive build/sccache env: {:?}",
        regular_launch.env
    );

    // Ephemeral worktrees with enabled=false ALWAYS route CARGO_BUILD_BUILD_DIR to
    // worktree-storage/builds/ AND receive sccache + CARGO_INCREMENTAL=0 env vars.
    let launch1 = storage.for_path(&eph1, true).await.unwrap();
    let launch2 = storage.for_path(&eph2, true).await.unwrap();
    for launch in [&launch1, &launch2] {
        assert!(launch.env.contains_key("CARGO_BUILD_BUILD_DIR"));
        assert_eq!(
            launch.env.get("RUSTC_WRAPPER").map(String::as_str),
            Some(stub.to_str().unwrap())
        );
        assert_eq!(
            launch.env.get("CARGO_INCREMENTAL").map(String::as_str),
            Some("0")
        );
        for key in [
            "SCCACHE_DIR",
            "SCCACHE_CONF",
            "SCCACHE_SERVER_UDS",
            "SCCACHE_CACHE_SIZE",
        ] {
            assert!(
                launch.env.get(key).is_some_and(|v| !v.is_empty()),
                "missing {key} in {:?}",
                launch.env
            );
        }
    }
    // Both ephemeral worktrees share the exact same sccache directory and daemon socket,
    // while each owns an isolated build allocation directory.
    assert_eq!(launch1.env["SCCACHE_DIR"], launch2.env["SCCACHE_DIR"]);
    assert_eq!(
        launch1.env["SCCACHE_SERVER_UDS"],
        launch2.env["SCCACHE_SERVER_UDS"]
    );
    assert_ne!(
        launch1.env["CARGO_BUILD_BUILD_DIR"],
        launch2.env["CARGO_BUILD_BUILD_DIR"]
    );
    assert!(root.join("worktree-storage/builds").is_dir());

    // When storage is enabled with compiler_cache=false, ephemeral worktrees get BOTH build dir and sccache,
    // and hibernating cleans up the allocation cleanly.
    drop(launch1);
    drop(launch2);
    storage
        .configure(Settings {
            enabled: true,
            compiler_cache: false,
            ..Default::default()
        })
        .unwrap();
    let enabled_launch = storage.for_path(&eph1, true).await.unwrap();
    assert!(enabled_launch.env.contains_key("CARGO_BUILD_BUILD_DIR"));
    assert_eq!(
        enabled_launch.env.get("RUSTC_WRAPPER").map(String::as_str),
        Some(stub.to_str().unwrap())
    );
    let alloc_dir = PathBuf::from(&enabled_launch.env["CARGO_BUILD_BUILD_DIR"])
        .parent()
        .unwrap()
        .to_owned();
    assert!(alloc_dir.is_dir());
    drop(enabled_launch);

    assert!(storage.hibernate_ephemeral(&eph1, true).await.unwrap());
    assert!(!alloc_dir.exists());
    let restored = storage.restore_ephemeral(&eph1).await.unwrap();
    assert_eq!(restored, eph1);
    let after_restore = storage.for_path(&eph1, true).await.unwrap();
    assert!(after_restore.env.contains_key("CARGO_BUILD_BUILD_DIR"));
}

#[tokio::test]
async fn cargo_config_rustc_wrapper_takes_precedence_for_ephemeral_worktrees() {
    let _lock = COMPILER_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let stub = create_stub_sccache(&root);
    let stub_dir = stub.parent().unwrap();
    let cargo_home = root.join("cargo-home");
    fs::create_dir_all(&cargo_home).unwrap();

    let mut env_guard = EnvGuard::new();
    env_guard.clear_compiler_overrides();
    env_guard.set("CARGO_HOME", &cargo_home);
    let mut new_path = std::ffi::OsString::from(stub_dir);
    if let Some(existing) = std::env::var_os("PATH") {
        new_path.push(":");
        new_path.push(existing);
    }
    env_guard.set("PATH", &new_path);

    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("source"), "first").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let storage = Storage::new(&root, "test");
    Fixture::attach(
        &storage,
        &root,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );

    let tree = root.join("trees/repo/wrapped");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "cielon/wrapped",
            tree.to_str().unwrap(),
            "main",
        ],
    );
    fs::create_dir_all(tree.join(".cargo")).unwrap();
    fs::write(
        tree.join(".cargo/config.toml"),
        "[build]\nrustc-wrapper = \"custom-wrapper\"\n",
    )
    .unwrap();
    storage
        .register_ephemeral(&repo, &tree, "cielon/wrapped", "main")
        .await
        .unwrap();

    // With storage disabled (enabled=false), ephemeral worktrees still get CARGO_BUILD_BUILD_DIR,
    // but .cargo/config.toml rustc-wrapper must NOT be overridden.
    storage
        .configure(Settings {
            enabled: false,
            compiler_cache: false,
            ..Default::default()
        })
        .unwrap();
    let launch_disabled = storage.for_path(&tree, true).await.unwrap();
    assert!(launch_disabled.env.contains_key("CARGO_BUILD_BUILD_DIR"));
    assert!(
        !launch_disabled.env.contains_key("RUSTC_WRAPPER")
            && !launch_disabled.env.contains_key("SCCACHE_DIR")
            && !launch_disabled.env.contains_key("CARGO_INCREMENTAL"),
        "expected .cargo/config.toml rustc-wrapper to prevent sccache override: {:?}",
        launch_disabled.env
    );
    drop(launch_disabled);

    // With enabled=true, CARGO_BUILD_BUILD_DIR is still set, but RUSTC_WRAPPER is NOT overridden.
    storage
        .configure(Settings {
            enabled: true,
            compiler_cache: true,
            ..Default::default()
        })
        .unwrap();
    let launch_enabled = storage.for_path(&tree, true).await.unwrap();
    assert!(launch_enabled.env.contains_key("CARGO_BUILD_BUILD_DIR"));
    assert!(!launch_enabled.env.contains_key("RUSTC_WRAPPER"));
    assert!(!launch_enabled.env.contains_key("SCCACHE_DIR"));
    assert!(!launch_enabled.env.contains_key("CARGO_INCREMENTAL"));
}

#[cfg(unix)]
#[tokio::test]
async fn ephemeral_worktree_prestarts_sccache_server_with_persistent_tmpdir_and_skips_when_live() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    let _lock = COMPILER_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let log_file = root.join("sccache-start.log");
    let bin_dir = root.join("stub-bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let stub = bin_dir.join("sccache");
    fs::write(
        &stub,
        format!(
            "#!/bin/sh\ncase \"$SCCACHE_SERVER_UDS\" in '{}'/*) printf '%s|%s|%s|%s|%s|%s\\n' \"$*\" \"$TMPDIR\" \"$TMP\" \"$TEMP\" \"$SCCACHE_SERVER_UDS\" \"$SCCACHE_IDLE_TIMEOUT\" >> '{}' ;; esac\nexit 0\n",
            root.display(),
            log_file.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();

    let cargo_home = root.join("cargo-home");
    fs::create_dir_all(&cargo_home).unwrap();
    // Use persistent `/tmp` (never removed on drop) so concurrent tests calling
    // `tempfile::tempdir()` never lose their parent directory while TMPDIR is set.
    let ephemeral_session_tmp = PathBuf::from("/tmp").canonicalize().unwrap();

    let mut env_guard = EnvGuard::new();
    env_guard.clear_compiler_overrides();
    env_guard.set("CARGO_HOME", &cargo_home);
    env_guard.set("TMPDIR", &ephemeral_session_tmp);
    env_guard.set("TMP", &ephemeral_session_tmp);
    env_guard.set("TEMP", &ephemeral_session_tmp);
    let mut new_path = std::ffi::OsString::from(&bin_dir);
    if let Some(existing) = std::env::var_os("PATH") {
        new_path.push(":");
        new_path.push(existing);
    }
    env_guard.set("PATH", &new_path);

    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("source"), "first").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let storage = Storage::new(&root, "test");
    Fixture::attach(
        &storage,
        &root,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );

    let tree = root.join("trees/repo/eph");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "cielon/eph",
            tree.to_str().unwrap(),
            "main",
        ],
    );
    storage
        .register_ephemeral(&repo, &tree, "cielon/eph", "main")
        .await
        .unwrap();

    // 1. First launch (no live server on socket): engine pre-starts sccache with persistent compiler/tmp.
    let launch1 = storage.for_path(&tree, true).await.unwrap();
    let socket_path = PathBuf::from(&launch1.env["SCCACHE_SERVER_UDS"]);
    let compiler_dir = PathBuf::from(&launch1.env["SCCACHE_DIR"])
        .parent()
        .unwrap()
        .to_owned();
    let expected_tmp = compiler_dir.join("tmp");
    assert!(
        expected_tmp.is_dir(),
        "persistent compiler tmp dir must exist"
    );
    assert_eq!(
        launch1.env.get("SCCACHE_IDLE_TIMEOUT").map(String::as_str),
        Some("1800")
    );

    let log_after_first = fs::read_to_string(&log_file).unwrap();
    let lines: Vec<&str> = log_after_first.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "expected 1 --start-server invocation: {lines:?}"
    );
    let fields: Vec<&str> = lines[0].split('|').collect();
    assert_eq!(fields[0], "--start-server");
    assert_eq!(Path::new(fields[1]), expected_tmp.as_path());
    assert_eq!(Path::new(fields[2]), expected_tmp.as_path());
    assert_eq!(Path::new(fields[3]), expected_tmp.as_path());
    assert_ne!(Path::new(fields[1]), ephemeral_session_tmp.as_path());
    assert_eq!(Path::new(fields[4]), socket_path.as_path());
    assert_eq!(fields[5], "1800");
    drop(launch1);

    // 2. Second launch while a live Unix socket listener is already bound: skips --start-server.
    let _listener = UnixListener::bind(&socket_path).unwrap();
    let launch2 = storage.for_path(&tree, true).await.unwrap();
    assert_eq!(
        launch2.env["SCCACHE_SERVER_UDS"],
        socket_path.to_str().unwrap()
    );
    let log_after_second = fs::read_to_string(&log_file).unwrap();
    assert_eq!(
        log_after_second.lines().count(),
        1,
        "live sccache socket must skip spawning --start-server"
    );
}

#[tokio::test]
async fn ephemeral_hibernation_cleans_allowlisted_ignored_caches_and_restores_cleanly() {
    let f = Fixture::new();
    fs::write(
        f.repo.join(".gitignore"),
        ".env\ntarget/\nnode_modules/\n__pycache__/\n.wrangler/tmp/\n",
    )
    .unwrap();
    git(&f.repo, &["add", ".gitignore"]);
    git(&f.repo, &["commit", "-m", "expand gitignore"]);

    let eph = f.root.join("trees/repo/eph-caches");
    git(
        &f.repo,
        &[
            "worktree",
            "add",
            "-b",
            "cielon/eph-caches",
            eph.to_str().unwrap(),
            "main",
        ],
    );
    let id = f
        .storage
        .register_ephemeral(&f.repo, &eph, "cielon/eph-caches", "main")
        .await
        .unwrap();

    for rel in [
        "target/debug/artifact.o",
        "apps/zgx/target/release/zgx",
        "edge/node_modules/pkg/index.js",
        "edge/node_modules/esbuild/bin/esbuild",
        "pkg/__pycache__/mod.cpython-312.pyc",
        ".wrangler/tmp/bundle.js",
    ] {
        let p = eph.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, vec![7u8; 4096]).unwrap();
    }

    // Real JS/TS checkouts have symlinks inside `node_modules/.bin/*`, and symlinks
    // inside a disposable cache dir must be unlinked without touching their target.
    fs::create_dir_all(eph.join("edge/node_modules/.bin")).unwrap();
    std::os::unix::fs::symlink(
        "../esbuild/bin/esbuild",
        eph.join("edge/node_modules/.bin/esbuild"),
    )
    .unwrap();
    let external_target = f.root.join("external-preserved-file.txt");
    fs::write(&external_target, "do not delete me").unwrap();
    std::os::unix::fs::symlink(
        &external_target,
        eph.join("edge/node_modules/external-link"),
    )
    .unwrap();

    assert!(f.storage.hibernate_ephemeral(&eph, false).await.unwrap());
    assert!(!eph.exists());
    assert_eq!(
        fs::read_to_string(&external_target).unwrap(),
        "do not delete me",
        "external symlink target must remain completely intact"
    );
    let entry = f.storage.get(&id).unwrap();
    assert_eq!(entry.phase, Phase::Sleeping);

    let restored = f.storage.restore_ephemeral(&eph).await.unwrap();
    assert_eq!(restored, eph);
    assert!(eph.is_dir());
    assert_eq!(fs::read_to_string(eph.join("source")).unwrap(), "first");
    assert!(git(&eph, &["status", "--porcelain"]).is_empty());
}

#[tokio::test]
async fn ephemeral_hibernation_blocks_on_ignored_secrets_symlinked_cache_dirs_and_dirty_files() {
    let f = Fixture::new();
    // Use `target` without trailing slash so git reports a symlink named `target` as ignored
    // (`!! target`), directly exercising the candidate symlink rejection guard.
    fs::write(
        f.repo.join(".gitignore"),
        ".env\ntarget\nnode_modules/\n.wrangler/state/\n",
    )
    .unwrap();
    git(&f.repo, &["add", ".gitignore"]);
    git(&f.repo, &["commit", "-m", "gitignore"]);

    let eph = f.root.join("trees/repo/eph-guarded");
    git(
        &f.repo,
        &[
            "worktree",
            "add",
            "-b",
            "cielon/eph-guarded",
            eph.to_str().unwrap(),
            "main",
        ],
    );
    f.storage
        .register_ephemeral(&f.repo, &eph, "cielon/eph-guarded", "main")
        .await
        .unwrap();

    // 1. Gitignored secret (.env) alongside target/ blocks hibernation and preserves both.
    fs::create_dir_all(eph.join("target/debug")).unwrap();
    fs::write(eph.join("target/debug/obj"), "cache").unwrap();
    fs::write(eph.join(".env"), "API_KEY=secret").unwrap();
    let err = f
        .storage
        .hibernate_ephemeral(&eph, true)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("Ignored non-cache files present"),
        "unexpected error: {err}"
    );
    assert!(eph.join(".env").exists());
    assert!(eph.join("target/debug/obj").exists());
    fs::remove_file(eph.join(".env")).unwrap();

    // 2. Gitignored non-tmp .wrangler/state/ blocks hibernation.
    fs::create_dir_all(eph.join(".wrangler/state")).unwrap();
    fs::write(eph.join(".wrangler/state/d1.sqlite"), "db").unwrap();
    let err = f
        .storage
        .hibernate_ephemeral(&eph, true)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("Ignored non-cache files present"),
        "unexpected error: {err}"
    );
    assert!(eph.join(".wrangler/state/d1.sqlite").exists());
    fs::remove_dir_all(eph.join(".wrangler")).unwrap();

    // 3a. Top-level symlinked cache directory (`target -> /outside/dir`) blocks hibernation
    // and leaves the outside directory intact.
    let outside_target = f.root.join("outside-target");
    fs::create_dir_all(&outside_target).unwrap();
    fs::write(outside_target.join("precious.txt"), "keep outside").unwrap();
    fs::remove_dir_all(eph.join("target")).unwrap();
    std::os::unix::fs::symlink(&outside_target, eph.join("target")).unwrap();
    let err = f.storage.hibernate_ephemeral(&eph, true).await.unwrap_err();
    assert!(
        err.to_string().contains("Symlink"),
        "expected symlink refusal for symlinked cache dir: {err}"
    );
    assert!(eph.join("target").symlink_metadata().is_ok());
    assert_eq!(
        fs::read_to_string(outside_target.join("precious.txt")).unwrap(),
        "keep outside"
    );
    fs::remove_file(eph.join("target")).unwrap();

    // 3b. Symlinked parent directory (`edge -> /outside/dir` containing `node_modules`)
    // blocks hibernation and leaves `/outside/dir/node_modules` intact.
    let outside_edge = f.root.join("outside-edge");
    fs::create_dir_all(outside_edge.join("node_modules/pkg")).unwrap();
    fs::write(outside_edge.join("node_modules/pkg/index.js"), "keep").unwrap();
    std::os::unix::fs::symlink(&outside_edge, eph.join("edge")).unwrap();
    assert!(f.storage.hibernate_ephemeral(&eph, true).await.is_err());
    assert_eq!(
        fs::read_to_string(outside_edge.join("node_modules/pkg/index.js")).unwrap(),
        "keep"
    );
    fs::remove_file(eph.join("edge")).unwrap();

    // Restore normal `target/` directory for remaining checks.
    fs::create_dir_all(eph.join("target/debug")).unwrap();
    fs::write(eph.join("target/debug/obj"), "cache").unwrap();

    // 4. Open file inside target/ blocks hibernation.
    let open_handle = File::open(eph.join("target/debug/obj")).unwrap();
    assert!(f.storage.hibernate_ephemeral(&eph, true).await.is_err());
    assert!(eph.join("target/debug/obj").exists());
    drop(open_handle);

    // 5. Modified tracked file blocks hibernation and preserves edits.
    fs::write(eph.join("source"), "edited").unwrap();
    let err = f
        .storage
        .hibernate_ephemeral(&eph, true)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("Modified or untracked files"),
        "unexpected error: {err}"
    );
    assert_eq!(fs::read_to_string(eph.join("source")).unwrap(), "edited");
    git(&eph, &["checkout", "--", "source"]);

    // 6. Untracked non-ignored file blocks hibernation.
    fs::write(eph.join("scratch.txt"), "keep").unwrap();
    let err = f
        .storage
        .hibernate_ephemeral(&eph, true)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("Modified or untracked files"),
        "unexpected error: {err}"
    );
    assert!(eph.join("scratch.txt").exists());
    fs::remove_file(eph.join("scratch.txt")).unwrap();

    // Once only allowlisted target/ remains, hibernation succeeds cleanly.
    assert!(f.storage.hibernate_ephemeral(&eph, false).await.unwrap());
    assert!(!eph.exists());
}

#[tokio::test]
async fn merged_ephemeral_hibernation_prunes_branch_and_restores_or_detects_conflict() {
    let f = Fixture::new();

    // Create an ephemeral worktree, commit work, and merge it into main.
    let eph = f.root.join("trees/repo/eph-merged");
    git(
        &f.repo,
        &[
            "worktree",
            "add",
            "-b",
            "cielon/eph-merged",
            eph.to_str().unwrap(),
            "main",
        ],
    );
    let id = f
        .storage
        .register_ephemeral(&f.repo, &eph, "cielon/eph-merged", "main")
        .await
        .unwrap();
    fs::write(eph.join("feature.txt"), "landed work").unwrap();
    git(&eph, &["add", "feature.txt"]);
    git(&eph, &["commit", "-m", "feature"]);
    let feature_head = git(&eph, &["rev-parse", "HEAD"]);
    git(&f.repo, &["merge", "--ff-only", "cielon/eph-merged"]);

    // Hibernate: branch is merged -> pruned with -d, recovery ref kept, branch_pruned=true.
    assert!(f.storage.hibernate_ephemeral(&eph, false).await.unwrap());
    assert!(!eph.exists());
    let entry = f.storage.get(&id).unwrap();
    assert_eq!(entry.phase, Phase::Sleeping);
    assert!(entry.branch_pruned);
    assert_eq!(
        git(&f.repo, &["rev-parse", &format!("refs/cielon/sleep/{id}")]),
        feature_head
    );
    let ref_check = Command::new("git")
        .current_dir(&f.repo)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            "refs/heads/cielon/eph-merged",
        ])
        .status()
        .unwrap();
    assert!(
        !ref_check.success(),
        "merged ephemeral branch must be pruned"
    );
    assert!(!entry.recovery_conflict().unwrap());

    // Restore recreates the exact branch and commit and clears branch_pruned.
    let restored = f.storage.restore_ephemeral(&eph).await.unwrap();
    assert_eq!(restored, eph);
    assert_eq!(
        git(&eph, &["branch", "--show-current"]),
        "cielon/eph-merged"
    );
    assert_eq!(git(&eph, &["rev-parse", "HEAD"]), feature_head);
    let after_wake = f.storage.get(&id).unwrap();
    assert_eq!(after_wake.phase, Phase::Ready);
    assert!(!after_wake.branch_pruned);

    // Hibernate again -> branch pruned again. Now recreate the branch on a DIFFERENT commit.
    assert!(f.storage.hibernate_ephemeral(&eph, false).await.unwrap());
    assert!(f.storage.get(&id).unwrap().branch_pruned);
    git(&f.repo, &["commit", "--allow-empty", "-m", "diverged"]);
    let diverged_head = git(&f.repo, &["rev-parse", "HEAD"]);
    git(&f.repo, &["branch", "cielon/eph-merged", "HEAD"]);

    // Conflict must be detected: acquire refuses, preview sets canRecover, restore_ephemeral
    // falls back to a separate recovery copy without overwriting the conflicting branch.
    assert!(f.storage.get(&id).unwrap().recovery_conflict().unwrap());
    assert!(f.storage.acquire(&eph, false).is_err());
    let preview = f
        .storage
        .request(f.root.join("trees"), Request::Preview)
        .await
        .unwrap();
    let row = preview["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .unwrap();
    assert_eq!(row["canRecover"], true);
    let recovered = f.storage.restore_ephemeral(&eph).await.unwrap();
    assert_ne!(recovered, eph);
    assert_eq!(git(&recovered, &["rev-parse", "HEAD"]), feature_head);
    assert_eq!(
        git(&f.repo, &["rev-parse", "refs/heads/cielon/eph-merged"]),
        diverged_head
    );

    // Unmerged ephemeral hibernation must NOT prune the local branch.
    let unmerged = f.root.join("trees/repo/eph-unmerged");
    git(
        &f.repo,
        &[
            "worktree",
            "add",
            "-b",
            "cielon/eph-unmerged",
            unmerged.to_str().unwrap(),
            "main",
        ],
    );
    let unmerged_id = f
        .storage
        .register_ephemeral(&f.repo, &unmerged, "cielon/eph-unmerged", "main")
        .await
        .unwrap();
    fs::write(unmerged.join("wip.txt"), "unmerged").unwrap();
    git(&unmerged, &["add", "wip.txt"]);
    git(&unmerged, &["commit", "-m", "unmerged"]);
    assert!(
        f.storage
            .hibernate_ephemeral(&unmerged, true)
            .await
            .unwrap()
    );
    let unmerged_entry = f.storage.get(&unmerged_id).unwrap();
    assert!(!unmerged_entry.branch_pruned);
    assert_eq!(
        git(&f.repo, &["rev-parse", "refs/heads/cielon/eph-unmerged"]),
        unmerged_entry.head
    );
}

#[tokio::test]
async fn deferred_pending_hibernate_completes_after_lease_drop_even_when_disabled() {
    let f = Fixture::new();
    f.storage
        .configure(Settings {
            enabled: false,
            compiler_cache: false,
            ..Default::default()
        })
        .unwrap();

    let eph = f.root.join("trees/repo/eph-deferred");
    git(
        &f.repo,
        &[
            "worktree",
            "add",
            "-b",
            "cielon/eph-deferred",
            eph.to_str().unwrap(),
            "main",
        ],
    );
    let id = f
        .storage
        .register_ephemeral(&f.repo, &eph, "cielon/eph-deferred", "main")
        .await
        .unwrap();

    // Acquire an active lease (also allocates CARGO_BUILD_BUILD_DIR even while enabled=false).
    let live = f.storage.for_path(&eph, true).await.unwrap();
    let alloc_dir = PathBuf::from(&live.env["CARGO_BUILD_BUILD_DIR"])
        .parent()
        .unwrap()
        .to_owned();
    assert!(alloc_dir.is_dir());

    // Hibernating while leased returns Ok(false) and records pending_hibernate.
    assert!(!f.storage.hibernate_ephemeral(&eph, false).await.unwrap());
    assert!(eph.exists());
    let pending_entry = f.storage.get(&id).unwrap();
    assert_eq!(pending_entry.phase, Phase::Ready);
    assert_eq!(
        pending_entry.pending_hibernate,
        Some(PendingHibernate {
            allow_unmerged: false,
            force_prune_branch: false,
        })
    );

    // Maintenance scan while lease is still held leaves it Ready and pending.
    assert_eq!(f.storage.scan(&f.root, true).unwrap(), Value::Null);
    assert!(eph.exists());
    assert!(f.storage.get(&id).unwrap().pending_hibernate.is_some());

    // Drop the lease: automatic maintenance scan hibernates it even though settings.enabled == false.
    drop(live);
    assert_eq!(f.storage.scan(&f.root, true).unwrap(), Value::Null);
    assert!(!eph.exists());
    assert!(!alloc_dir.exists());
    let done = f.storage.get(&id).unwrap();
    assert_eq!(done.phase, Phase::Sleeping);
    assert_eq!(done.pending_hibernate, None);
    assert!(done.branch_pruned);
}

#[tokio::test]
async fn cargo_incremental_zero_injected_for_ephemeral_unless_overridden() {
    let _lock = COMPILER_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let stub = create_stub_sccache(&root);
    let stub_dir = stub.parent().unwrap();
    let cargo_home = root.join("cargo-home");
    fs::create_dir_all(&cargo_home).unwrap();

    let mut env_guard = EnvGuard::new();
    env_guard.clear_compiler_overrides();
    env_guard.set("CARGO_HOME", &cargo_home);
    let mut new_path = std::ffi::OsString::from(stub_dir);
    if let Some(existing) = std::env::var_os("PATH") {
        new_path.push(":");
        new_path.push(existing);
    }
    env_guard.set("PATH", &new_path);

    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("source"), "first").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let storage = Storage::new(&root, "test");
    Fixture::attach(
        &storage,
        &root,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );

    // 1. Ephemeral worktree with no override gets sccache + CARGO_INCREMENTAL=0.
    let eph = root.join("trees/repo/eph-inc");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "cielon/eph-inc",
            eph.to_str().unwrap(),
            "main",
        ],
    );
    storage
        .register_ephemeral(&repo, &eph, "cielon/eph-inc", "main")
        .await
        .unwrap();
    let launch_eph = storage.for_path(&eph, true).await.unwrap();
    assert_eq!(
        launch_eph.env.get("RUSTC_WRAPPER").map(String::as_str),
        Some(stub.to_str().unwrap())
    );
    assert_eq!(
        launch_eph.env.get("CARGO_INCREMENTAL").map(String::as_str),
        Some("0")
    );
    drop(launch_eph);

    // 2. Non-ephemeral worktree with compiler_cache=true gets sccache but NOT CARGO_INCREMENTAL=0.
    let regular = root.join("trees/repo/regular-inc");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "cielon/regular-inc",
            regular.to_str().unwrap(),
            "main",
        ],
    );
    storage
        .track(&repo, &regular, "cielon/regular-inc", "main")
        .unwrap();
    let launch_reg = storage.for_path(&regular, true).await.unwrap();
    assert_eq!(
        launch_reg.env.get("RUSTC_WRAPPER").map(String::as_str),
        Some(stub.to_str().unwrap())
    );
    assert!(!launch_reg.env.contains_key("CARGO_INCREMENTAL"));
    drop(launch_reg);

    // 3. Process env CARGO_INCREMENTAL override prevents injecting CARGO_INCREMENTAL=0.
    env_guard.set("CARGO_INCREMENTAL", "1");
    let launch_env_override = storage.for_path(&eph, true).await.unwrap();
    assert_eq!(
        launch_env_override
            .env
            .get("RUSTC_WRAPPER")
            .map(String::as_str),
        Some(stub.to_str().unwrap())
    );
    assert!(!launch_env_override.env.contains_key("CARGO_INCREMENTAL"));
    drop(launch_env_override);
    env_guard.clear_compiler_overrides();

    // 4. .cargo/config.toml [env] CARGO_INCREMENTAL prevents injecting CARGO_INCREMENTAL=0.
    let eph_cfg = root.join("trees/repo/eph-cfg-inc");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "cielon/eph-cfg-inc",
            eph_cfg.to_str().unwrap(),
            "main",
        ],
    );
    fs::create_dir_all(eph_cfg.join(".cargo")).unwrap();
    fs::write(
        eph_cfg.join(".cargo/config.toml"),
        "[env]\nCARGO_INCREMENTAL = \"1\"\n",
    )
    .unwrap();
    storage
        .register_ephemeral(&repo, &eph_cfg, "cielon/eph-cfg-inc", "main")
        .await
        .unwrap();
    let launch_cfg_override = storage.for_path(&eph_cfg, true).await.unwrap();
    assert_eq!(
        launch_cfg_override
            .env
            .get("RUSTC_WRAPPER")
            .map(String::as_str),
        Some(stub.to_str().unwrap())
    );
    assert!(!launch_cfg_override.env.contains_key("CARGO_INCREMENTAL"));
}

#[tokio::test]
async fn sweep_ephemeral_sweeps_clean_merged_skips_dirty_or_unmerged_and_reports_bytes() {
    let f = Fixture::new();

    let add_eph = |name: &str| {
        let path = f.root.join(format!("trees/repo/{name}"));
        let branch = format!("cielon/{name}");
        git(
            &f.repo,
            &[
                "worktree",
                "add",
                "-b",
                &branch,
                path.to_str().unwrap(),
                "main",
            ],
        );
        (path, branch)
    };

    // 1. Clean merged ephemeral worktree with target/ + build cache -> swept.
    let (merged_clean, merged_clean_branch) = add_eph("merged-clean");
    let merged_clean_id = f
        .storage
        .register_ephemeral(&f.repo, &merged_clean, &merged_clean_branch, "main")
        .await
        .unwrap();
    fs::create_dir_all(merged_clean.join("target/debug")).unwrap();
    fs::write(merged_clean.join("target/debug/blob"), vec![1u8; 32_768]).unwrap();
    let launch = f.storage.for_path(&merged_clean, true).await.unwrap();
    let alloc = PathBuf::from(&launch.env["CARGO_BUILD_BUILD_DIR"])
        .parent()
        .unwrap()
        .to_owned();
    fs::write(alloc.join("obj"), vec![2u8; 32_768]).unwrap();
    drop(launch);

    // 2. Unmerged ephemeral worktree with deferred pending_hibernate(allow_unmerged=true) -> swept.
    let (pending_cancel, pending_cancel_branch) = add_eph("pending-cancel");
    let pending_cancel_id = f
        .storage
        .register_ephemeral(&f.repo, &pending_cancel, &pending_cancel_branch, "main")
        .await
        .unwrap();
    fs::write(pending_cancel.join("cancelled.txt"), vec![3u8; 16_384]).unwrap();
    git(&pending_cancel, &["add", "cancelled.txt"]);
    git(&pending_cancel, &["commit", "-m", "cancelled work"]);
    let hold = f.storage.for_path(&pending_cancel, false).await.unwrap();
    assert!(
        !f.storage
            .hibernate_ephemeral(&pending_cancel, true)
            .await
            .unwrap()
    );
    drop(hold);

    // 3. Merged ephemeral worktree with ignored .env secret -> skipped with error.
    let (merged_dirty, merged_dirty_branch) = add_eph("merged-dirty");
    f.storage
        .register_ephemeral(&f.repo, &merged_dirty, &merged_dirty_branch, "main")
        .await
        .unwrap();
    fs::write(merged_dirty.join(".env"), "SECRET=1").unwrap();

    // 4. Clean unmerged ephemeral worktree (no pending_hibernate) -> skipped without error.
    let (unmerged, unmerged_branch) = add_eph("unmerged");
    f.storage
        .register_ephemeral(&f.repo, &unmerged, &unmerged_branch, "main")
        .await
        .unwrap();
    fs::write(unmerged.join("wip.txt"), "work in progress").unwrap();
    git(&unmerged, &["add", "wip.txt"]);
    git(&unmerged, &["commit", "-m", "wip"]);

    // 5. Pinned merged ephemeral worktree -> ignored.
    let (pinned_wt, pinned_branch) = add_eph("pinned-merged");
    let pinned_id = f
        .storage
        .register_ephemeral(&f.repo, &pinned_wt, &pinned_branch, "main")
        .await
        .unwrap();
    f.storage
        .request(
            f.root.join("trees"),
            Request::Pin {
                id: pinned_id,
                pinned: true,
            },
        )
        .await
        .unwrap();

    // 6. Active leased merged ephemeral worktree -> skipped (and NOT marked pending_hibernate).
    let (leased_wt, leased_branch) = add_eph("leased-merged");
    let leased_id = f
        .storage
        .register_ephemeral(&f.repo, &leased_wt, &leased_branch, "main")
        .await
        .unwrap();
    let _active_lease = f.storage.for_path(&leased_wt, false).await.unwrap();

    // Preview reports totalCheckoutBytes, ephemeralSweepCount, and ephemeralSweepBytes.
    let preview = f
        .storage
        .request(f.root.join("trees"), Request::Preview)
        .await
        .unwrap();
    let expected_checkout_sum: u64 = preview["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["checkoutBytes"].as_u64().unwrap_or(0))
        .sum();
    assert_eq!(
        preview["totalCheckoutBytes"].as_u64().unwrap(),
        expected_checkout_sum
    );
    assert_eq!(preview["ephemeralSweepCount"].as_u64().unwrap(), 3);
    assert!(preview["ephemeralSweepBytes"].as_u64().unwrap() >= 65_536);

    // Run Request::SweepEphemeral via JSON deserialization to verify camelCase tag.
    let req: Request = serde_json::from_value(serde_json::json!({"action": "sweepEphemeral"}))
        .expect("sweepEphemeral request deserializes");
    let swept = f.storage.request(f.root.join("trees"), req).await.unwrap();
    assert_eq!(swept["swept"].as_u64().unwrap(), 2, "{swept}");
    assert_eq!(swept["skipped"].as_u64().unwrap(), 3, "{swept}");
    assert!(
        swept["reclaimedBytes"].as_u64().unwrap() >= 65_536,
        "{swept}"
    );
    let errs = swept["errors"].as_array().unwrap();
    assert_eq!(errs.len(), 1, "{swept}");
    assert!(
        errs[0]
            .as_str()
            .unwrap()
            .contains("Ignored non-cache files present"),
        "{errs:?}"
    );
    assert!(swept["settings"].is_object());
    assert!(swept["recovered"].is_null());

    // Verify filesystem & entry states.
    assert!(!merged_clean.exists());
    assert!(!alloc.exists());
    assert_eq!(
        f.storage.get(&merged_clean_id).unwrap().phase,
        Phase::Sleeping
    );
    assert!(f.storage.get(&merged_clean_id).unwrap().branch_pruned);

    assert!(!pending_cancel.exists());
    assert_eq!(
        f.storage.get(&pending_cancel_id).unwrap().phase,
        Phase::Sleeping
    );
    assert!(!f.storage.get(&pending_cancel_id).unwrap().branch_pruned);

    assert!(merged_dirty.join(".env").exists());
    assert!(unmerged.exists());
    assert!(pinned_wt.exists());
    assert!(leased_wt.exists());
    assert_eq!(f.storage.get(&leased_id).unwrap().pending_hibernate, None);
}

#[tokio::test]
async fn pool_slot_acquire_release_warm_reuse_branch_prune_and_reclaim() {
    let f = Fixture::new();
    fs::write(f.repo.join(".gitignore"), ".env\ntarget/\nnode_modules/\n").unwrap();
    git(&f.repo, &["add", ".gitignore"]);
    git(&f.repo, &["commit", "-m", "gitignore caches"]);

    let worktrees_root = f.root.join("trees");

    // 1. First acquire provisions slot-1 (reused == false).
    let slot1 = f
        .storage
        .acquire_pool_slot(
            &f.repo,
            &worktrees_root,
            "main",
            "cielon/task-one",
            "task-one",
        )
        .await
        .unwrap()
        .expect("should acquire slot-1");
    assert!(!slot1.reused);
    assert_eq!(slot1.slot_index, 1);
    assert_eq!(slot1.branch, "cielon/task-one");
    assert_eq!(slot1.name, "task-one");
    assert_eq!(
        slot1.path,
        worktrees_root
            .join("repo/.slots/slot-1")
            .canonicalize()
            .unwrap()
    );
    assert!(f.storage.is_pool_slot(&slot1.path).unwrap());
    assert!(f.storage.is_pool_slot(&slot1.path.join("subdir")).unwrap());
    assert!(f.storage.reserved(&slot1.path).unwrap());
    assert_eq!(
        f.storage.managed_id_for(&slot1.path).unwrap().as_deref(),
        Some(slot1.slot_id.as_str())
    );
    assert_eq!(
        git(&slot1.path, &["branch", "--show-current"]),
        "cielon/task-one"
    );

    // Rename branch updates slot.active_branch transparently.
    git(&slot1.path, &["branch", "-m", "cielon/task-one-renamed"]);
    f.storage
        .renamed(&slot1.path, "cielon/task-one", "cielon/task-one-renamed")
        .unwrap();
    assert_eq!(
        f.storage
            .get_slot(&slot1.slot_id)
            .unwrap()
            .active_branch
            .as_deref(),
        Some("cielon/task-one-renamed")
    );

    // Commit work, merge into main, and create warm in-slot caches.
    fs::write(slot1.path.join("task1.txt"), "landed in slot 1").unwrap();
    git(&slot1.path, &["add", "task1.txt"]);
    git(&slot1.path, &["commit", "-m", "task 1"]);
    let task1_head = git(&slot1.path, &["rev-parse", "HEAD"]);
    git(&f.repo, &["merge", "--ff-only", "cielon/task-one-renamed"]);

    fs::create_dir_all(slot1.path.join("target/debug")).unwrap();
    fs::write(slot1.path.join("target/debug/warm.rlib"), "warm-rust-cache").unwrap();
    fs::create_dir_all(slot1.path.join("node_modules/pkg")).unwrap();
    fs::write(
        slot1.path.join("node_modules/pkg/index.js"),
        "warm-js-cache",
    )
    .unwrap();

    // Release from a subdirectory must return Ok(None) (exact match only).
    assert!(
        f.storage
            .release_pool_slot(&slot1.path.join("target"), false, false)
            .await
            .unwrap()
            .is_none()
    );

    // Release exact slot path: records sleeping virtual entry + recovery ref,
    // prunes merged local branch via -d, and KEEPS target/ & node_modules/ warm!
    let released = f
        .storage
        .release_pool_slot(&slot1.path, false, false)
        .await
        .unwrap()
        .expect("should release slot-1");
    assert!(released.released);
    assert!(!released.deferred);
    assert!(released.branch_pruned);
    assert!(released.quarantine_reason.is_none());
    assert_eq!(released.head_commit.as_deref(), Some(task1_head.as_str()));
    let sleeping_path = released
        .sleeping_path
        .clone()
        .expect("sleeping virtual path");
    let sleeping_id = released
        .sleeping_entry_id
        .clone()
        .expect("sleeping entry id");
    assert_eq!(sleeping_path, worktrees_root.join("repo/task-one"));
    assert!(!sleeping_path.exists());
    assert_eq!(
        git(
            &f.repo,
            &["rev-parse", &format!("refs/cielon/sleep/{sleeping_id}")]
        ),
        task1_head
    );
    let pruned_check = Command::new("git")
        .current_dir(&f.repo)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            "refs/heads/cielon/task-one-renamed",
        ])
        .status()
        .unwrap();
    assert!(!pruned_check.success(), "merged branch must be pruned");
    assert_eq!(
        f.storage.get_slot(&slot1.slot_id).unwrap().phase,
        pool::SlotPhase::Available
    );
    // Warm in-slot caches MUST remain intact!
    assert_eq!(
        fs::read_to_string(slot1.path.join("target/debug/warm.rlib")).unwrap(),
        "warm-rust-cache"
    );
    assert_eq!(
        fs::read_to_string(slot1.path.join("node_modules/pkg/index.js")).unwrap(),
        "warm-js-cache"
    );

    // 2. Second acquire reuses slot-1 at the EXACT same canonical path with warm caches intact.
    let slot1_again = f
        .storage
        .acquire_pool_slot(
            &f.repo,
            &worktrees_root,
            "main",
            "cielon/task-two",
            "task-two",
        )
        .await
        .unwrap()
        .expect("should reuse slot-1");
    assert!(slot1_again.reused);
    assert_eq!(slot1_again.slot_id, slot1.slot_id);
    assert_eq!(slot1_again.slot_index, 1);
    assert_eq!(slot1_again.path, slot1.path);
    assert_eq!(
        git(&slot1_again.path, &["branch", "--show-current"]),
        "cielon/task-two"
    );
    assert_eq!(
        fs::read_to_string(slot1_again.path.join("target/debug/warm.rlib")).unwrap(),
        "warm-rust-cache"
    );
    assert_eq!(
        fs::read_to_string(slot1_again.path.join("node_modules/pkg/index.js")).unwrap(),
        "warm-js-cache"
    );

    // 3. reclaim_pool_slot_by_id: rejects mismatched path & unmerged commits,
    // and cleanly detaches/prunes unused freshly provisioned slot without polluting `tasks`.
    let tasks_before_reclaim = f.storage.entries().unwrap().len();
    assert!(
        f.storage
            .reclaim_pool_slot_by_id(&slot1_again.slot_id, Some(&worktrees_root.join("wrong")))
            .await
            .unwrap()
            .is_none()
    );
    fs::write(slot1_again.path.join("unmerged.txt"), "wip").unwrap();
    git(&slot1_again.path, &["add", "unmerged.txt"]);
    git(&slot1_again.path, &["commit", "-m", "unmerged"]);
    assert!(
        f.storage
            .reclaim_pool_slot_by_id(&slot1_again.slot_id, Some(&slot1_again.path))
            .await
            .is_err(),
        "require_merged=true must fail on unmerged commit without quarantining"
    );
    assert_eq!(
        f.storage.get_slot(&slot1_again.slot_id).unwrap().phase,
        pool::SlotPhase::Leased
    );

    git(&slot1_again.path, &["reset", "--hard", "main"]);
    let reclaimed = f
        .storage
        .reclaim_pool_slot_by_id(&slot1_again.slot_id, Some(&slot1_again.path))
        .await
        .unwrap()
        .expect("reclaim at base should succeed");
    assert!(reclaimed.released);
    assert!(reclaimed.branch_pruned);
    assert!(reclaimed.sleeping_entry_id.is_none());
    assert_eq!(f.storage.entries().unwrap().len(), tasks_before_reclaim);
    assert_eq!(
        f.storage.get_slot(&slot1_again.slot_id).unwrap().phase,
        pool::SlotPhase::Available
    );
}

#[tokio::test]
async fn pool_respects_concurrency_cap_mru_order_and_disabled_setting() {
    let f = Fixture::new();
    let worktrees_root = f.root.join("trees");

    // Disabled pool returns Ok(None) immediately.
    f.storage
        .configure(Settings {
            pool_enabled: false,
            pool_size: 2,
            ..Default::default()
        })
        .unwrap();
    assert!(
        f.storage
            .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/off", "off")
            .await
            .unwrap()
            .is_none()
    );

    // Enable pool with cap = 2.
    f.storage
        .configure(Settings {
            pool_enabled: true,
            pool_size: 2,
            ..Default::default()
        })
        .unwrap();

    let s1 = f
        .storage
        .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/c1", "c1")
        .await
        .unwrap()
        .expect("slot-1");
    let s2 = f
        .storage
        .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/c2", "c2")
        .await
        .unwrap()
        .expect("slot-2");
    assert_eq!(s1.slot_index, 1);
    assert_eq!(s2.slot_index, 2);
    assert!(!s1.reused);
    assert!(!s2.reused);

    // 3rd concurrent acquire hits cap -> returns Ok(None) for overflow fallback.
    assert!(
        f.storage
            .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/c3", "c3")
            .await
            .unwrap()
            .is_none()
    );

    // Release s1 -> immediately reusable.
    let rel1 = f
        .storage
        .release_pool_slot(&s1.path, false, false)
        .await
        .unwrap()
        .unwrap();
    assert!(rel1.released);

    let s3 = f
        .storage
        .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/c3", "c3")
        .await
        .unwrap()
        .expect("reuses slot-1");
    assert!(s3.reused);
    assert_eq!(s3.slot_id, s1.slot_id);

    // Release both slots, make slot-2 strictly more recently used than slot-1,
    // and verify MRU selects slot-2 first.
    f.storage
        .release_pool_slot(&s3.path, false, false)
        .await
        .unwrap()
        .unwrap();
    let mut slot1_row = f.storage.get_slot(&s1.slot_id).unwrap();
    let old_ts = now_ms() - 60_000;
    slot1_row.created = old_ts;
    slot1_row.last_used = old_ts;
    f.storage
        .slot_lease_file(&slot1_row)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_millis(old_ts as u64))
        .unwrap();
    f.storage.save_slot(&mut slot1_row).unwrap();

    f.storage
        .release_pool_slot(&s2.path, false, false)
        .await
        .unwrap()
        .unwrap();

    let mru_pick = f
        .storage
        .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/mru", "mru")
        .await
        .unwrap()
        .expect("MRU should pick slot-2");
    assert!(mru_pick.reused);
    assert_eq!(mru_pick.slot_id, s2.slot_id);
    assert_eq!(mru_pick.slot_index, 2);
}

#[tokio::test]
async fn sleeping_virtual_entry_restores_without_interfering_with_reused_live_slot() {
    let f = Fixture::new();
    let worktrees_root = f.root.join("trees");

    // Task A commits on slot-1, merges into main, and releases slot-1.
    let task_a = f
        .storage
        .acquire_pool_slot(
            &f.repo,
            &worktrees_root,
            "main",
            "cielon/alpha",
            "shared-name",
        )
        .await
        .unwrap()
        .unwrap();
    fs::write(task_a.path.join("alpha.txt"), "alpha commit").unwrap();
    git(&task_a.path, &["add", "alpha.txt"]);
    git(&task_a.path, &["commit", "-m", "alpha"]);
    let alpha_head = git(&task_a.path, &["rev-parse", "HEAD"]);
    git(&f.repo, &["merge", "--ff-only", "cielon/alpha"]);

    let rel_a = f
        .storage
        .release_pool_slot(&task_a.path, false, false)
        .await
        .unwrap()
        .unwrap();
    assert!(rel_a.released);
    assert!(rel_a.branch_pruned);
    let sleeping_a = rel_a.sleeping_path.clone().unwrap();

    // Task B reuses slot-1 with the SAME logical name, commits unmerged work,
    // and holds an active lease on slot-1.
    let task_b = f
        .storage
        .acquire_pool_slot(
            &f.repo,
            &worktrees_root,
            "main",
            "cielon/beta",
            "shared-name",
        )
        .await
        .unwrap()
        .unwrap();
    assert!(task_b.reused);
    assert_eq!(task_b.path, task_a.path);
    let _live_b_lease = f.storage.for_path(&task_b.path, false).await.unwrap();
    fs::write(task_b.path.join("beta.txt"), "live beta work").unwrap();

    // Restore Task A's sleeping virtual entry while Task B is actively running in slot-1!
    let restored_a = f.storage.restore_ephemeral(&sleeping_a).await.unwrap();
    assert_eq!(restored_a, sleeping_a);
    assert_ne!(restored_a, task_b.path);
    assert_eq!(git(&restored_a, &["rev-parse", "HEAD"]), alpha_head);
    assert_eq!(
        git(&restored_a, &["branch", "--show-current"]),
        "cielon/alpha"
    );
    assert_eq!(
        fs::read_to_string(restored_a.join("alpha.txt")).unwrap(),
        "alpha commit"
    );
    // Live slot-1 running Task B is completely untouched!
    assert_eq!(
        git(&task_b.path, &["branch", "--show-current"]),
        "cielon/beta"
    );
    assert_eq!(
        fs::read_to_string(task_b.path.join("beta.txt")).unwrap(),
        "live beta work"
    );

    // Commit Task B's unmerged work, drop lease, release slot-1:
    // colliding logical name `shared-name` gets a `-<short_id>` suffix, branch stays unpruned,
    // and restoring Task B recovers its unmerged commit cleanly.
    git(&task_b.path, &["add", "beta.txt"]);
    git(&task_b.path, &["commit", "-m", "beta unmerged"]);
    let beta_head = git(&task_b.path, &["rev-parse", "HEAD"]);
    drop(_live_b_lease);

    let rel_b = f
        .storage
        .release_pool_slot(&task_b.path, true, false)
        .await
        .unwrap()
        .unwrap();
    assert!(rel_b.released);
    assert!(!rel_b.branch_pruned);
    let sleeping_b = rel_b.sleeping_path.clone().unwrap();
    assert_ne!(sleeping_b, sleeping_a);
    assert!(
        sleeping_b
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("shared-name-")
    );
    let restored_b = f.storage.restore_ephemeral(&sleeping_b).await.unwrap();
    assert_eq!(restored_b, sleeping_b);
    assert_eq!(git(&restored_b, &["rev-parse", "HEAD"]), beta_head);
    assert_eq!(
        git(&restored_b, &["branch", "--show-current"]),
        "cielon/beta"
    );
}

#[tokio::test]
async fn pool_deferred_pending_release_and_releasing_crash_reconciliation() {
    let f = Fixture::new();
    let worktrees_root = f.root.join("trees");

    // Disable automatic global management: pending pool release & crash recovery must still run.
    f.storage
        .configure(Settings {
            enabled: false,
            pool_enabled: true,
            pool_size: 2,
            ..Default::default()
        })
        .unwrap();

    let s1 = f
        .storage
        .acquire_pool_slot(
            &f.repo,
            &worktrees_root,
            "main",
            "cielon/deferred",
            "deferred",
        )
        .await
        .unwrap()
        .unwrap();

    // Hold active lease on slot-1.
    let lease = f.storage.for_path(&s1.path, false).await.unwrap();
    assert!(lease.lease.is_some());

    // Releasing while leased transitions to PendingRelease (deferred == true).
    let deferred = f
        .storage
        .release_pool_slot(&s1.path, false, false)
        .await
        .unwrap()
        .unwrap();
    assert!(!deferred.released);
    assert!(deferred.deferred);
    assert_eq!(
        f.storage.get_slot(&s1.slot_id).unwrap().phase,
        pool::SlotPhase::PendingRelease
    );
    assert!(f.storage.has_pending_hibernate());

    // Automatic maintenance while lease is held keeps it PendingRelease.
    assert_eq!(f.storage.scan(&f.root, true).unwrap(), Value::Null);
    assert_eq!(
        f.storage.get_slot(&s1.slot_id).unwrap().phase,
        pool::SlotPhase::PendingRelease
    );

    // Drop lease: automatic maintenance completes release and prunes merged branch!
    drop(lease);
    assert_eq!(f.storage.scan(&f.root, true).unwrap(), Value::Null);
    let done = f.storage.get_slot(&s1.slot_id).unwrap();
    assert_eq!(done.phase, pool::SlotPhase::Available);
    assert!(done.active_branch.is_none());
    assert!(!f.storage.has_pending_hibernate());

    // Simulate a crash mid-release (`SlotPhase::Releasing` after creating sleeping entry
    // and before detaching HEAD / pruning merged branch).
    let s2 = f
        .storage
        .acquire_pool_slot(
            &f.repo,
            &worktrees_root,
            "main",
            "cielon/crashed",
            "crashed",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s2.slot_id, s1.slot_id);
    let mut crashed = f.storage.get_slot(&s2.slot_id).unwrap();
    crashed.phase = pool::SlotPhase::Releasing;
    f.storage.save_slot(&mut crashed).unwrap();
    assert!(f.storage.has_pending_hibernate());

    // Maintenance reconciles `Releasing` -> detaches HEAD, prunes merged branch, restores Available!
    assert_eq!(f.storage.scan(&f.root, true).unwrap(), Value::Null);
    let recovered = f.storage.get_slot(&s2.slot_id).unwrap();
    assert_eq!(recovered.phase, pool::SlotPhase::Available);
    assert!(recovered.active_branch.is_none());
    let branch_exists = Command::new("git")
        .current_dir(&f.repo)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            "refs/heads/cielon/crashed",
        ])
        .status()
        .unwrap()
        .success();
    assert!(
        !branch_exists,
        "crash reconciliation should prune merged branch"
    );
}

#[tokio::test]
async fn pool_quarantines_dirty_or_secret_slots_and_reset_slot_guards_user_files() {
    let f = Fixture::new();
    let worktrees_root = f.root.join("trees");

    // 1. Secret `.env` during release -> Quarantined, never wiped, never handed to another task.
    let s1 = f
        .storage
        .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/sec", "sec")
        .await
        .unwrap()
        .unwrap();
    fs::create_dir_all(s1.path.join("target/debug")).unwrap();
    fs::write(s1.path.join("target/debug/bin"), "cache").unwrap();
    fs::write(s1.path.join(".env"), "TOP_SECRET=1").unwrap();

    let rel = f
        .storage
        .release_pool_slot(&s1.path, true, false)
        .await
        .unwrap()
        .unwrap();
    assert!(!rel.released);
    assert!(!rel.deferred);
    assert!(
        rel.quarantine_reason
            .as_deref()
            .is_some_and(|r| r.contains(".env")),
        "expected .env quarantine reason: {rel:?}"
    );
    assert_eq!(
        f.storage.get_slot(&s1.slot_id).unwrap().phase,
        pool::SlotPhase::Quarantined
    );
    assert_eq!(
        fs::read_to_string(s1.path.join(".env")).unwrap(),
        "TOP_SECRET=1"
    );

    // Next acquire must NOT hand out the quarantined slot-1 (provisions slot-2 instead).
    let s2 = f
        .storage
        .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/other", "other")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s2.slot_index, 2);
    assert_ne!(s2.slot_id, s1.slot_id);

    // Modified tracked file on s2 also triggers Quarantine and preserves user edit.
    fs::write(s2.path.join("source"), "unsaved user edit").unwrap();
    let rel2 = f
        .storage
        .release_pool_slot(&s2.path, true, false)
        .await
        .unwrap()
        .unwrap();
    assert!(!rel2.released);
    assert!(rel2.quarantine_reason.is_some());
    assert_eq!(
        fs::read_to_string(s2.path.join("source")).unwrap(),
        "unsaved user edit"
    );

    // Request::ResetSlot MUST refuse while `.env` or modified tracked files remain,
    // naming the offending file and leaving edits untouched.
    let reset_req_1: Request =
        serde_json::from_value(serde_json::json!({"action": "resetSlot", "id": s1.slot_id}))
            .unwrap();
    let err1 = f
        .storage
        .request(worktrees_root.clone(), reset_req_1)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err1.contains(".env"),
        "expected .env in reset error: {err1}"
    );
    assert!(s1.path.join(".env").exists());

    let err2 = f
        .storage
        .request(
            worktrees_root.clone(),
            Request::ResetSlot {
                id: s2.slot_id.clone(),
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err2.contains("source"),
        "expected modified tracked file in reset error: {err2}"
    );
    assert_eq!(
        fs::read_to_string(s2.path.join("source")).unwrap(),
        "unsaved user edit"
    );

    // Once the user removes `.env`, ResetSlot removes disposable target/ cache and returns Available!
    fs::remove_file(s1.path.join(".env")).unwrap();
    f.storage
        .request(
            worktrees_root.clone(),
            Request::ResetSlot {
                id: s1.slot_id.clone(),
            },
        )
        .await
        .unwrap();
    let slot1_after = f.storage.get_slot(&s1.slot_id).unwrap();
    assert_eq!(slot1_after.phase, pool::SlotPhase::Available);
    assert!(slot1_after.quarantine_reason.is_none());
    assert!(!s1.path.join("target").exists());

    // If an Available slot is externally dirtied before acquire, acquire quarantines it
    // instead of handing it out!
    fs::write(s1.path.join("external-dirty.txt"), "keep").unwrap();
    let s3 = f
        .storage
        .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/clean3", "clean3")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s3.slot_index, 3);
    assert_eq!(
        f.storage.get_slot(&s1.slot_id).unwrap().phase,
        pool::SlotPhase::Quarantined
    );
    assert!(s1.path.join("external-dirty.txt").exists());
}

#[tokio::test]
async fn pool_idle_and_pressure_trimming_preview_summary_and_trim_pool_rpc() {
    let f = Fixture::new();
    fs::write(f.repo.join(".gitignore"), ".env\ntarget/\nnode_modules/\n").unwrap();
    git(&f.repo, &["add", ".gitignore"]);
    git(&f.repo, &["commit", "-m", "gitignore"]);
    let worktrees_root = f.root.join("trees");

    // Provision two slots with warm in-slot caches AND per-slot CARGO_BUILD_BUILD_DIR allocations.
    let s1 = f
        .storage
        .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/p1", "p1")
        .await
        .unwrap()
        .unwrap();
    let s2 = f
        .storage
        .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/p2", "p2")
        .await
        .unwrap()
        .unwrap();

    let alloc1 = {
        let launch = f.storage.for_path(&s1.path, true).await.unwrap();
        let dir = PathBuf::from(&launch.env["CARGO_BUILD_BUILD_DIR"])
            .parent()
            .unwrap()
            .to_owned();
        fs::write(dir.join("crate1.rmeta"), vec![1u8; 65_536]).unwrap();
        dir
    };
    let alloc2 = {
        let launch = f.storage.for_path(&s2.path, true).await.unwrap();
        let dir = PathBuf::from(&launch.env["CARGO_BUILD_BUILD_DIR"])
            .parent()
            .unwrap()
            .to_owned();
        fs::write(dir.join("crate2.rmeta"), vec![2u8; 65_536]).unwrap();
        dir
    };
    for p in [&s1.path, &s2.path] {
        fs::create_dir_all(p.join("target/debug")).unwrap();
        fs::write(p.join("target/debug/bin"), vec![3u8; 32_768]).unwrap();
        fs::create_dir_all(p.join("node_modules/lib")).unwrap();
        fs::write(p.join("node_modules/lib/a.js"), vec![4u8; 16_384]).unwrap();
    }

    // Release both slots -> both Available with caches still warm.
    f.storage
        .release_pool_slot(&s1.path, false, false)
        .await
        .unwrap()
        .unwrap();
    f.storage
        .release_pool_slot(&s2.path, false, false)
        .await
        .unwrap()
        .unwrap();

    // Preview includes `"pool"` summary, accounts for slot build & checkout bytes,
    // and excludes `.slots` from Unmanaged rows.
    let preview = f
        .storage
        .request(worktrees_root.clone(), Request::Preview)
        .await
        .unwrap();
    assert_eq!(preview["pool"]["enabled"], true);
    assert_eq!(preview["pool"]["size"], 4);
    let pool_slots = preview["pool"]["slots"].as_array().unwrap();
    assert_eq!(pool_slots.len(), 2, "{preview}");
    assert_eq!(pool_slots[0]["index"], 1);
    assert_eq!(pool_slots[1]["index"], 2);
    assert!(pool_slots[0]["bytes"].as_u64().unwrap() >= 65_536);
    assert!(pool_slots[0]["checkoutBytes"].as_u64().unwrap() > 0);
    assert!(
        preview["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| !r["path"].as_str().unwrap_or("").contains(".slots")),
        "`.slots` must never appear as Unmanaged rows: {preview}"
    );
    let total_bytes = preview["bytes"].as_u64().unwrap();
    assert!(total_bytes >= 131_072);

    // Budget pressure scan evicts OLDER slot-1 first and spares newer slot-2!
    let mut slot1_row = f.storage.get_slot(&s1.slot_id).unwrap();
    let older = now_ms() - 2 * HOUR; // within 24h idle_hours, so only budget pressure triggers!
    slot1_row.created = older;
    slot1_row.last_used = older;
    f.storage
        .slot_lease_file(&slot1_row)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_millis(older as u64))
        .unwrap();
    f.storage.save_slot(&mut slot1_row).unwrap();

    let settings = f.storage.settings().unwrap();
    f.storage
        .scan_to(&worktrees_root, true, settings, total_bytes * 3 / 4)
        .unwrap();
    assert!(
        !alloc1.exists(),
        "older slot-1 build dir must be evicted under pressure"
    );
    assert!(
        !s1.path.join("target").exists(),
        "older slot-1 target/ must be trimmed"
    );
    assert!(!s1.path.join("node_modules").exists());
    assert_eq!(
        fs::read_to_string(s1.path.join("source")).unwrap(),
        "first",
        "tracked non-cache files must be preserved"
    );
    assert_eq!(f.storage.get_slot(&s1.slot_id).unwrap().generation, 1);
    assert_eq!(
        f.storage.get_slot(&s1.slot_id).unwrap().phase,
        pool::SlotPhase::Available
    );
    // Newer slot-2 was spared once projected <= target!
    assert!(
        alloc2.exists(),
        "newer slot-2 should be spared once under target"
    );
    assert!(s2.path.join("target/debug/bin").exists());

    // Request::TrimPool trims remaining unlocked Available slot-2 and reports counts/bytes.
    let trim_req: Request =
        serde_json::from_value(serde_json::json!({"action": "trimPool"})).unwrap();
    let trimmed = f
        .storage
        .request(worktrees_root.clone(), trim_req)
        .await
        .unwrap();
    assert_eq!(trimmed["trimmed"].as_u64().unwrap(), 1, "{trimmed}");
    assert!(
        trimmed["reclaimedBytes"].as_u64().unwrap() >= 65_536,
        "{trimmed}"
    );
    assert!(trimmed["settings"].is_object());
    assert!(!alloc2.exists());
    assert!(!s2.path.join("target").exists());
    assert_eq!(fs::read_to_string(s2.path.join("source")).unwrap(), "first");
    assert_eq!(
        f.storage.get_slot(&s2.slot_id).unwrap().phase,
        pool::SlotPhase::Available
    );

    // Idle-hours automatic trimming (without budget pressure) also evicts build dir + in-slot caches.
    let s1_re = f
        .storage
        .acquire_pool_slot(
            &f.repo,
            &worktrees_root,
            "main",
            "cielon/idle-test",
            "idle-test",
        )
        .await
        .unwrap()
        .unwrap();
    let idle_alloc = {
        let launch = f.storage.for_path(&s1_re.path, true).await.unwrap();
        let dir = PathBuf::from(&launch.env["CARGO_BUILD_BUILD_DIR"])
            .parent()
            .unwrap()
            .to_owned();
        fs::write(dir.join("idle.o"), vec![9u8; 8192]).unwrap();
        dir
    };
    fs::create_dir_all(s1_re.path.join("target/debug")).unwrap();
    fs::write(s1_re.path.join("target/debug/idle-bin"), vec![9u8; 8192]).unwrap();
    f.storage
        .release_pool_slot(&s1_re.path, false, false)
        .await
        .unwrap()
        .unwrap();
    let mut idle_row = f.storage.get_slot(&s1_re.slot_id).unwrap();
    let stale = now_ms() - 48 * HOUR; // > default 24h idle_hours
    idle_row.created = stale;
    idle_row.last_used = stale;
    f.storage
        .slot_lease_file(&idle_row)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_millis(stale as u64))
        .unwrap();
    f.storage.save_slot(&mut idle_row).unwrap();
    // Generous budget (30 GB default) — triggers purely via idle_hours!
    f.storage.scan(&worktrees_root, true).unwrap();
    assert!(
        !idle_alloc.exists(),
        "idle slot build dir should be trimmed"
    );
    assert!(
        !s1_re.path.join("target").exists(),
        "idle slot target/ should be trimmed"
    );
    assert_eq!(
        fs::read_to_string(s1_re.path.join("source")).unwrap(),
        "first"
    );
    assert_eq!(
        f.storage.get_slot(&s1_re.slot_id).unwrap().phase,
        pool::SlotPhase::Available
    );
}

#[tokio::test]
async fn pool_enforces_strict_profile_isolation() {
    let f = Fixture::new();
    let worktrees_root = f.root.join("trees");
    let profile_a = f.root.join("profile-a");
    let profile_b = f.root.join("profile-b");
    fs::create_dir_all(&profile_a).unwrap();
    fs::create_dir_all(&profile_b).unwrap();

    let storage_a = Storage::new(&f.root, "device");
    Fixture::attach(
        &storage_a,
        &profile_a,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let storage_b = Storage::new(&f.root, "device");
    Fixture::attach(
        &storage_b,
        &profile_b,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );

    // Profile A acquires and releases slot-1 -> Available, owned by Profile A.
    let a_slot = storage_a
        .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/a1", "a1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a_slot.slot_index, 1);

    // Profile B cannot release Profile A's slot!
    let cross_rel = storage_b
        .release_pool_slot(&a_slot.path, true, false)
        .await
        .unwrap()
        .unwrap();
    assert!(!cross_rel.released);
    assert_eq!(
        storage_a.get_slot(&a_slot.slot_id).unwrap().phase,
        pool::SlotPhase::Leased
    );

    // Profile A releases slot-1 so it is Available.
    assert!(
        storage_a
            .release_pool_slot(&a_slot.path, false, false)
            .await
            .unwrap()
            .unwrap()
            .released
    );

    // Profile B acquiring MUST NOT reuse Profile A's slot-1!
    let b_slot = storage_b
        .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/b1", "b1")
        .await
        .unwrap()
        .unwrap();
    assert!(!b_slot.reused);
    assert_ne!(b_slot.slot_id, a_slot.slot_id);
    assert_ne!(b_slot.path, a_slot.path);

    // Profile B's Preview only lists Profile B's slot, never Profile A's.
    let preview_b = storage_b
        .request(worktrees_root.clone(), Request::Preview)
        .await
        .unwrap();
    let b_ids: Vec<&str> = preview_b["pool"]["slots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(b_ids, vec![b_slot.slot_id.as_str()]);

    // Profile B cannot ResetSlot on Profile A's slot.
    assert!(
        storage_b
            .request(
                worktrees_root.clone(),
                Request::ResetSlot {
                    id: a_slot.slot_id.clone(),
                },
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn pool_slot_persists_cargo_build_dir_and_injects_sccache_incremental_zero_across_tasks() {
    let _lock = COMPILER_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let stub = create_stub_sccache(&root);
    let stub_dir = stub.parent().unwrap();
    let cargo_home = root.join("cargo-home");
    fs::create_dir_all(&cargo_home).unwrap();

    let mut env_guard = EnvGuard::new();
    env_guard.clear_compiler_overrides();
    env_guard.set("CARGO_HOME", &cargo_home);
    let mut new_path = std::ffi::OsString::from(stub_dir);
    if let Some(existing) = std::env::var_os("PATH") {
        new_path.push(":");
        new_path.push(existing);
    }
    env_guard.set("PATH", &new_path);

    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("source"), "first").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let storage = Storage::new(&root, "test");
    Fixture::attach(
        &storage,
        &root,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let worktrees_root = root.join("trees");

    // Task 1 on slot-1 gets persistent builds/slot-<id>-0/{workspace-path-hash} + sccache + CARGO_INCREMENTAL=0.
    let s1 = storage
        .acquire_pool_slot(&repo, &worktrees_root, "main", "cielon/build1", "build1")
        .await
        .unwrap()
        .unwrap();
    let launch1 = storage.for_path(&s1.path, true).await.unwrap();
    let build_dir_1 = launch1.env["CARGO_BUILD_BUILD_DIR"].clone();
    assert!(
        build_dir_1.contains(&format!("builds/slot-{}-0/", s1.slot_id)),
        "expected per-slot persistent build dir, got {build_dir_1}"
    );
    assert!(build_dir_1.ends_with("{workspace-path-hash}"));
    assert_eq!(
        launch1.env.get("RUSTC_WRAPPER").map(String::as_str),
        Some(stub.to_str().unwrap())
    );
    assert_eq!(
        launch1.env.get("CARGO_INCREMENTAL").map(String::as_str),
        Some("0")
    );
    let alloc_root = PathBuf::from(&build_dir_1).parent().unwrap().to_owned();
    fs::write(alloc_root.join("warm.o"), "cached-object").unwrap();
    let sccache_uds = launch1.env["SCCACHE_SERVER_UDS"].clone();
    drop(launch1);

    // Release and reuse slot-1 for Task 2: EXACT same CARGO_BUILD_BUILD_DIR stays warm!
    assert!(
        storage
            .release_pool_slot(&s1.path, false, false)
            .await
            .unwrap()
            .unwrap()
            .released
    );
    let s1_reused = storage
        .acquire_pool_slot(&repo, &worktrees_root, "main", "cielon/build2", "build2")
        .await
        .unwrap()
        .unwrap();
    assert!(s1_reused.reused);
    assert_eq!(s1_reused.slot_id, s1.slot_id);

    let launch2 = storage.for_path(&s1_reused.path, true).await.unwrap();
    assert_eq!(launch2.env["CARGO_BUILD_BUILD_DIR"], build_dir_1);
    assert_eq!(launch2.env["SCCACHE_SERVER_UDS"], sccache_uds);
    assert_eq!(
        launch2.env.get("CARGO_INCREMENTAL").map(String::as_str),
        Some("0")
    );
    assert_eq!(
        fs::read_to_string(alloc_root.join("warm.o")).unwrap(),
        "cached-object"
    );
    drop(launch2);

    // Host env CARGO_INCREMENTAL override prevents injecting CARGO_INCREMENTAL=0.
    env_guard.set("CARGO_INCREMENTAL", "1");
    let launch_override = storage.for_path(&s1_reused.path, true).await.unwrap();
    assert_eq!(
        launch_override.env.get("RUSTC_WRAPPER").map(String::as_str),
        Some(stub.to_str().unwrap())
    );
    assert!(!launch_override.env.contains_key("CARGO_INCREMENTAL"));
}

#[cfg(unix)]
#[tokio::test]
async fn verify_clean_index_accepts_submodules_and_sparse_and_rejects_hidden_entries() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let sub_src = root.join("sub-src");
    let repo = root.join("main-repo");
    fs::create_dir_all(&sub_src).unwrap();
    fs::create_dir_all(&repo).unwrap();

    // Create a local submodule source repo.
    git(&sub_src, &["init", "-b", "main"]);
    fs::write(sub_src.join("lib.txt"), "sub-content\n").unwrap();
    git(&sub_src, &["add", "."]);
    git(&sub_src, &["commit", "-m", "sub init"]);

    // Create main repo with committed gitlink (160000) submodule.
    git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("README.md"), "# Main\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "main init"]);
    git(
        &repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            sub_src.to_str().unwrap(),
            "deps/sub",
        ],
    );
    git(&repo, &["commit", "-m", "add submodule"]);

    // verify_clean_index must accept the gitlink 160000 entry.
    let tracked = checkout::verify_clean_index(&repo).expect("gitlink submodule must pass verify_clean_index");
    assert!(tracked.iter().any(|p| p == Path::new("deps/sub")));

    // Acquiring & releasing a pooled slot in a submodule repo must NOT quarantine the slot!
    let storage_dir = root.join("storage");
    fs::create_dir_all(&storage_dir).unwrap();
    let storage = Storage::new(&storage_dir, "dev-sub");
    Fixture::attach(
        &storage,
        &root,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let worktrees_root = root.join("trees");
    let slot = storage
        .acquire_pool_slot(&repo, &worktrees_root, "main", "cielon/sub-task", "sub-task")
        .await
        .unwrap()
        .unwrap();
    let released = storage
        .release_pool_slot(&slot.path, true, false)
        .await
        .unwrap()
        .unwrap();
    assert!(
        released.released && released.quarantine_reason.is_none(),
        "submodule repo must not quarantine pooled slot: {released:?}"
    );

    // Sparse-checkout skip-worktree (`S`) entries must also pass verify_clean_index.
    let sparse_repo = root.join("sparse-repo");
    fs::create_dir_all(&sparse_repo).unwrap();
    git(&sparse_repo, &["init", "-b", "main"]);
    fs::create_dir_all(sparse_repo.join("a")).unwrap();
    fs::create_dir_all(sparse_repo.join("b")).unwrap();
    fs::write(sparse_repo.join("a/one.txt"), "one\n").unwrap();
    fs::write(sparse_repo.join("b/two.txt"), "two\n").unwrap();
    git(&sparse_repo, &["add", "."]);
    git(&sparse_repo, &["commit", "-m", "init sparse"]);
    git(&sparse_repo, &["sparse-checkout", "init", "--cone"]);
    git(&sparse_repo, &["sparse-checkout", "set", "a"]);
    checkout::verify_clean_index(&sparse_repo)
        .expect("sparse-checkout skip-worktree entries must pass verify_clean_index");

    // Assume-unchanged (`h`) hidden entries MUST still be rejected!
    git(&sparse_repo, &["update-index", "--assume-unchanged", "a/one.txt"]);
    assert!(
        checkout::verify_clean_index(&sparse_repo).is_err(),
        "assume-unchanged hidden index entries must still be rejected"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn release_pool_slot_with_squash_force_prune_cleans_up_unmerged_branch_and_keeps_recovery_ref() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("README.md"), "# Squash\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "init"]);

    let storage_dir = root.join("storage");
    fs::create_dir_all(&storage_dir).unwrap();
    let storage = Storage::new(&storage_dir, "dev-squash");
    Fixture::attach(
        &storage,
        &root,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let worktrees_root = root.join("trees");
    let slot = storage
        .acquire_pool_slot(&repo, &worktrees_root, "main", "cielon/squash-1", "squash-1")
        .await
        .unwrap()
        .unwrap();
    fs::write(slot.path.join("feat.txt"), "squashed\n").unwrap();
    git(&slot.path, &["add", "feat.txt"]);
    git(&slot.path, &["commit", "-m", "feature commit"]);

    // Simulate LandMode::Squash: create a squash commit on main so cielon/squash-1 is NOT an ancestor of main.
    git(&repo, &["merge", "--squash", "cielon/squash-1"]);
    git(&repo, &["commit", "-m", "squash land"]);

    let released = storage
        .release_pool_slot_with_prune(&slot.path, false, false, true)
        .await
        .unwrap()
        .unwrap();
    assert!(released.released);
    assert!(
        released.branch_pruned,
        "squash-landed branch must be pruned cleanly"
    );
    let entry_id = released.sleeping_entry_id.unwrap();
    assert!(storage.get(&entry_id).unwrap().branch_pruned);
    // Local branch is gone, but recovery ref still exists for restore!
    assert!(checkout::hex_head(&repo, "refs/heads/cielon/squash-1").is_err());
    assert!(checkout::hex_head(&repo, &format!("refs/cielon/sleep/{entry_id}")).is_ok());
}

#[cfg(unix)]
#[tokio::test]
async fn warm_pool_reuse_refuses_to_overwrite_existing_branch() {
    let f = Fixture::new();
    let worktrees_root = f.root.join("trees");

    // 1. Provision and release slot-1 so it sits in Available state for warm reuse.
    let slot1 = f
        .storage
        .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/first", "first")
        .await
        .unwrap()
        .expect("should provision slot-1");
    let released = f
        .storage
        .release_pool_slot(&slot1.path, false, false)
        .await
        .unwrap()
        .expect("should release slot-1");
    assert!(released.released);
    assert_eq!(
        f.storage.get_slot(&slot1.slot_id).unwrap().phase,
        pool::SlotPhase::Available
    );

    // 2. Create a pre-existing branch with distinct work in the repository.
    let main_head = git(&f.repo, &["rev-parse", "main"]);
    git(&f.repo, &["checkout", "-b", "cielon/existing", "main"]);
    fs::write(f.repo.join("keep-me.txt"), "do not overwrite\n").unwrap();
    git(&f.repo, &["add", "keep-me.txt"]);
    git(&f.repo, &["commit", "-m", "existing branch commit"]);
    let existing_head = git(&f.repo, &["rev-parse", "refs/heads/cielon/existing"]);
    assert_ne!(existing_head, main_head);
    git(&f.repo, &["checkout", "main"]);

    // 3. Reusing the warm slot with the pre-existing branch name MUST fail without resetting it.
    let err = f
        .storage
        .acquire_pool_slot(
            &f.repo,
            &worktrees_root,
            "main",
            "cielon/existing",
            "existing",
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("already exists"),
        "expected existing-branch error, got: {err}"
    );
    assert_eq!(
        git(&f.repo, &["rev-parse", "refs/heads/cielon/existing"]),
        existing_head,
        "pre-existing branch tip must remain untouched"
    );
    assert_eq!(
        f.storage.get_slot(&slot1.slot_id).unwrap().phase,
        pool::SlotPhase::Available,
        "slot must stay Available after failed branch creation"
    );

    // 4. Reusing the warm slot with a fresh branch name still succeeds.
    let reused = f
        .storage
        .acquire_pool_slot(&f.repo, &worktrees_root, "main", "cielon/fresh", "fresh")
        .await
        .unwrap()
        .expect("should reuse slot-1 with fresh branch");
    assert!(reused.reused);
    assert_eq!(reused.slot_id, slot1.slot_id);
    assert_eq!(
        git(&reused.path, &["branch", "--show-current"]),
        "cielon/fresh"
    );
}
