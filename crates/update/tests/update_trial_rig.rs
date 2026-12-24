//! 3-Layout Transactional Update & Crash-Window Matrix integration rig.
//!
//! Exercises `cielon_update::transaction` directly against isolated temp dirs simulating
//! all 3 `Layout`s (`Versioned`, `MacBundle`, `WindowsFolder`) — runnable on macOS and
//! Linux without requiring a Windows host.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use cielon_update::UpdateState;
use cielon_update::transaction::{self, BootOptions, Layout, Phase, RestartMode};

const RIG_DATA_ENV: &str = "CIELON_UPDATE_RIG_DATA";
const WINDOWS_VERSION_FILE: &str = "cielon-version";
const WINDOWS_COMMIT_MARKER: &str = ".cielon-version-committing";

const ORIGINAL_ORG_DOCS: &str = "org-docs-v1";
const ORIGINAL_ORG_WAL: &str = "org-wal-v1";
const ORIGINAL_LOCAL_DOCS: &str = "local-docs-v1";
const ORIGINAL_WORKTREE_REG: &str = "worktree-registry-v1";
const ORIGINAL_PRS: &str = "pull-requests-v1";
const UNTRACKED_NOTE: &str = "user-note-must-never-be-touched";

const MIGRATED_ORG_DOCS: &str = "org-docs-v2-migrated";
const MIGRATED_LOCAL_DOCS: &str = "local-docs-v2-migrated";
const MIGRATED_WORKTREE_REG: &str = "worktree-registry-v2-migrated";
const MIGRATED_PRS: &str = "pull-requests-v2-migrated";

fn org_docs(data: &Path) -> PathBuf {
    data.join("orgs/org-rig/user-rig/docs.sqlite3")
}

fn org_wal(data: &Path) -> PathBuf {
    data.join("orgs/org-rig/user-rig/docs.sqlite3-wal")
}

fn org_shm(data: &Path) -> PathBuf {
    data.join("orgs/org-rig/user-rig/docs.sqlite3-shm")
}

fn local_docs(data: &Path) -> PathBuf {
    data.join("profiles/local/docs.sqlite3")
}

fn worktree_registry(data: &Path) -> PathBuf {
    data.join("worktree-storage/registry.sqlite")
}

fn pr_store(data: &Path) -> PathBuf {
    data.join("pull-requests.sqlite3")
}

fn v2_added_store(data: &Path) -> PathBuf {
    data.join("v2-new-store.sqlite3")
}

fn untracked_note(data: &Path) -> PathBuf {
    data.join("orgs/org-rig/user-rig/notes.txt")
}

fn sha256_hex(path: &Path) -> String {
    use std::io::Read as _;
    let mut f = std::fs::File::open(path).expect("open file for sha256");
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).expect("read file for sha256");
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    format!("{:x}", hasher.finalize())
}

fn seed_stores(data: &Path) {
    std::fs::create_dir_all(org_docs(data).parent().unwrap()).unwrap();
    std::fs::create_dir_all(local_docs(data).parent().unwrap()).unwrap();
    std::fs::create_dir_all(worktree_registry(data).parent().unwrap()).unwrap();
    std::fs::write(org_docs(data), ORIGINAL_ORG_DOCS).unwrap();
    std::fs::write(org_wal(data), ORIGINAL_ORG_WAL).unwrap();
    std::fs::write(local_docs(data), ORIGINAL_LOCAL_DOCS).unwrap();
    std::fs::write(worktree_registry(data), ORIGINAL_WORKTREE_REG).unwrap();
    std::fs::write(pr_store(data), ORIGINAL_PRS).unwrap();
    std::fs::write(untracked_note(data), UNTRACKED_NOTE).unwrap();
}

fn migrate_stores(data: &Path) {
    std::fs::write(org_docs(data), MIGRATED_ORG_DOCS).unwrap();
    let _ = std::fs::remove_file(org_wal(data));
    std::fs::write(org_shm(data), "v2-shm").unwrap();
    std::fs::write(local_docs(data), MIGRATED_LOCAL_DOCS).unwrap();
    std::fs::write(worktree_registry(data), MIGRATED_WORKTREE_REG).unwrap();
    std::fs::write(pr_store(data), MIGRATED_PRS).unwrap();
    std::fs::write(v2_added_store(data), "brand-new-v2-store").unwrap();
}

#[track_caller]
fn assert_stores_original(data: &Path) {
    assert_eq!(std::fs::read_to_string(org_docs(data)).unwrap(), ORIGINAL_ORG_DOCS);
    assert_eq!(std::fs::read_to_string(org_wal(data)).unwrap(), ORIGINAL_ORG_WAL);
    assert!(!org_shm(data).exists(), "v2 shm file must be removed on rollback");
    assert_eq!(std::fs::read_to_string(local_docs(data)).unwrap(), ORIGINAL_LOCAL_DOCS);
    assert_eq!(
        std::fs::read_to_string(worktree_registry(data)).unwrap(),
        ORIGINAL_WORKTREE_REG
    );
    assert_eq!(std::fs::read_to_string(pr_store(data)).unwrap(), ORIGINAL_PRS);
    assert!(
        !v2_added_store(data).exists(),
        "new v2 store must be removed on rollback"
    );
    assert_eq!(std::fs::read_to_string(untracked_note(data)).unwrap(), UNTRACKED_NOTE);
}

#[track_caller]
fn assert_stores_migrated(data: &Path) {
    assert_eq!(std::fs::read_to_string(org_docs(data)).unwrap(), MIGRATED_ORG_DOCS);
    assert!(!org_wal(data).exists(), "migrated org wal deletion must persist");
    assert_eq!(std::fs::read_to_string(org_shm(data)).unwrap(), "v2-shm");
    assert_eq!(std::fs::read_to_string(local_docs(data)).unwrap(), MIGRATED_LOCAL_DOCS);
    assert_eq!(
        std::fs::read_to_string(worktree_registry(data)).unwrap(),
        MIGRATED_WORKTREE_REG
    );
    assert_eq!(std::fs::read_to_string(pr_store(data)).unwrap(), MIGRATED_PRS);
    assert_eq!(
        std::fs::read_to_string(v2_added_store(data)).unwrap(),
        "brand-new-v2-store"
    );
    assert_eq!(std::fs::read_to_string(untracked_note(data)).unwrap(), UNTRACKED_NOTE);
}

fn current_running_version(exe: &Path) -> String {
    let dir = exe.parent().unwrap();
    if exe.file_name().is_some_and(|n| n == "cielon.exe") {
        if dir.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".cielon-update-")) {
            return "2.0.0".into();
        }
        return std::fs::read_to_string(dir.join(WINDOWS_VERSION_FILE))
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|_| "1.0.0".into());
    }
    if dir.ends_with("Contents/MacOS") {
        return cielon_update::bundle_app_version(dir.parent().unwrap().parent().unwrap())
            .expect("mac bundle Info.plist version");
    }
    dir.file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

/// Child-process fake engine invoked by the rig tests below.
#[test]
fn rig_fake_engine() {
    let Some(data) = std::env::var_os(RIG_DATA_ENV).map(PathBuf::from) else {
        return;
    };
    let exe = std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
    // Capture version BEFORE boot/commit_trial, because committing a MacBundle swaps & prunes
    // the incoming bundle directory that `exe` originally lived in.
    let version = current_running_version(&exe);
    let options = BootOptions {
        watchdog_args: ["--exact", "rig_fake_watchdog", "--test-threads=1", "--nocapture"]
            .map(Into::into)
            .to_vec(),
        engine_args: std::env::args_os().skip(1).collect(),
    };

    if let Err(err) = transaction::boot(&data, &options, || -> anyhow::Result<()> { Ok(()) }) {
        let _ = std::fs::write(data.join("boot-error.txt"), format!("{err:#}"));
        std::process::exit(4);
    }

    if transaction::in_trial() {
        let behavior = std::fs::read_to_string(exe.with_file_name("behavior"))
            .unwrap_or_else(|_| "commit".into());
        match behavior.trim() {
            "commit" => {
                migrate_stores(&data);
                transaction::commit_trial().expect("commit_trial");
            }
            "mac-portable-commit" => {
                // On macOS, commit_trial() runs native swap_mac_bundles; on Linux, simulate
                // the atomic bundle replacement so the same 3-layout matrix runs everywhere.
                migrate_stores(&data);
                if cfg!(target_os = "macos") {
                    transaction::commit_trial().expect("mac commit_trial");
                } else {
                    let tx = transaction::read(&data).expect("read tx");
                    let Layout::MacBundle { bundle, incoming } = tx.layout else {
                        panic!("expected MacBundle layout");
                    };
                    let retired = bundle.with_file_name(".Cielon.app.old-sim");
                    std::fs::rename(&bundle, &retired).unwrap();
                    std::fs::rename(&incoming, &bundle).unwrap();
                    std::process::exit(0);
                }
            }
            "windows-commit" => {
                // Simulate Windows commit_trial on any OS: write commit marker -> swap exe ->
                // atomically update VERSION_FILE -> clear marker. Next boot hits SettleCommitted.
                migrate_stores(&data);
                let tx = transaction::read(&data).expect("read tx");
                let Layout::WindowsFolder {
                    directory,
                    incoming,
                } = tx.layout
                else {
                    panic!("expected WindowsFolder layout");
                };
                let digest = sha256_hex(&incoming);
                let marker = serde_json::json!({
                    "version": tx.target,
                    "sha256": digest,
                });
                std::fs::write(
                    directory.join(WINDOWS_COMMIT_MARKER),
                    serde_json::to_vec(&marker).unwrap(),
                )
                .unwrap();
                std::fs::rename(&incoming, directory.join("cielon.exe")).unwrap();
                std::fs::write(directory.join(WINDOWS_VERSION_FILE), &tx.target).unwrap();
                let _ = std::fs::remove_file(directory.join(WINDOWS_COMMIT_MARKER));
                std::process::exit(0);
            }
            "windows-crash-after-swap" => {
                // Exact crash window: marker written & cielon.exe replaced with 2.0.0,
                // then CRASH BEFORE cielon-version is updated (still says 1.0.0)!
                migrate_stores(&data);
                let tx = transaction::read(&data).expect("read tx");
                let Layout::WindowsFolder {
                    directory,
                    incoming,
                } = tx.layout
                else {
                    panic!("expected WindowsFolder layout");
                };
                let digest = sha256_hex(&incoming);
                let marker = serde_json::json!({
                    "version": tx.target,
                    "sha256": digest,
                });
                std::fs::write(
                    directory.join(WINDOWS_COMMIT_MARKER),
                    serde_json::to_vec(&marker).unwrap(),
                )
                .unwrap();
                std::fs::rename(&incoming, directory.join("cielon.exe")).unwrap();
                // Intentionally do NOT update WINDOWS_VERSION_FILE and do NOT settle_committed!
                std::process::exit(99);
            }
            "windows-crash-before-swap" => {
                // Contrast crash window: marker written for 2.0.0 (different digest),
                // then CRASH BEFORE cielon.exe is replaced (still 1.0.0)!
                migrate_stores(&data);
                let tx = transaction::read(&data).expect("read tx");
                let Layout::WindowsFolder { directory, .. } = tx.layout else {
                    panic!("expected WindowsFolder layout");
                };
                let different_digest = format!("{:x}", Sha256::digest(b"not-installed-2.0.0-exe"));
                let marker = serde_json::json!({
                    "version": tx.target,
                    "sha256": different_digest,
                });
                std::fs::write(
                    directory.join(WINDOWS_COMMIT_MARKER),
                    serde_json::to_vec(&marker).unwrap(),
                )
                .unwrap();
                // Intentionally leave directory/cielon.exe untouched as 1.0.0!
                std::process::exit(99);
            }
            "fail-after-migrate" => {
                migrate_stores(&data);
                transaction::note_trial_failure(&data, "post-migration health check failed");
                std::process::exit(75);
            }
            "crash-after-migrate" => {
                migrate_stores(&data);
                std::process::exit(1);
            }
            other => panic!("unknown rig behavior: {other}"),
        }
    }

    // Refresh version if `boot` recovered WindowsFolder's VERSION_FILE from the commit marker.
    let version = if exe.file_name().is_some_and(|n| n == "cielon.exe") {
        current_running_version(&exe)
    } else {
        version
    };
    use std::io::Write as _;
    let mut ran = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data.join("ran.log"))
        .unwrap();
    writeln!(ran, "{version}").unwrap();
    std::process::exit(0);
}

/// Child-process watchdog invoked during trials.
#[test]
fn rig_fake_watchdog() {
    if std::env::var_os("CIELON_UPDATE_WATCH_ID").is_none()
        && std::env::var_os("ZERON_UPDATE_WATCH_ID").is_none()
    {
        return;
    }
    let _ = transaction::run_watchdog();
    std::process::exit(0);
}

#[cfg(unix)]
mod unix_matrix {
    use super::*;

    #[derive(Clone, Copy, Debug)]
    enum LayoutKind {
        Versioned,
        MacBundle,
        WindowsFolder,
    }

    struct UpdateRig {
        _tmp: tempfile::TempDir,
        data: PathBuf,
        layout: Layout,
        installed_exe: PathBuf,
    }

    impl UpdateRig {
        fn new(kind: LayoutKind, v2_behavior: &str) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(tmp.path()).unwrap();
            let data = root.join("data");
            seed_stores(&data);
            let this_exe = std::env::current_exe().unwrap();

            match kind {
                LayoutKind::Versioned => {
                    let app_root = root.join("app");
                    for (ver, behavior) in [("1.0.0", "commit"), ("2.0.0", v2_behavior)] {
                        let dir = app_root.join(ver);
                        std::fs::create_dir_all(&dir).unwrap();
                        std::fs::copy(&this_exe, dir.join("cielon")).unwrap();
                        std::fs::write(dir.join("behavior"), behavior).unwrap();
                    }
                    std::os::unix::fs::symlink(app_root.join("1.0.0"), app_root.join("current"))
                        .unwrap();
                    Self {
                        _tmp: tmp,
                        data,
                        layout: Layout::Versioned {
                            app_root: app_root.clone(),
                        },
                        installed_exe: app_root.join("current/cielon"),
                    }
                }
                LayoutKind::MacBundle => {
                    let apps = root.join("Applications");
                    let bundle = apps.join("Cielon.app");
                    let incoming = apps.join(".Cielon.app.new-rig");
                    for (b, ver, behavior) in [
                        (&bundle, "1.0.0", "commit"),
                        (&incoming, "2.0.0", v2_behavior),
                    ] {
                        let macos = b.join("Contents/MacOS");
                        std::fs::create_dir_all(&macos).unwrap();
                        std::fs::copy(&this_exe, macos.join("cielon")).unwrap();
                        std::fs::write(macos.join("behavior"), behavior).unwrap();
                        std::fs::write(
                            b.join("Contents/Info.plist"),
                            format!(
                                "<plist><dict><key>CFBundleShortVersionString</key>\n<string>{ver}</string></dict></plist>"
                            ),
                        )
                        .unwrap();
                    }
                    Self {
                        _tmp: tmp,
                        data,
                        layout: Layout::MacBundle {
                            bundle: bundle.clone(),
                            incoming,
                        },
                        installed_exe: bundle.join("Contents/MacOS/cielon"),
                    }
                }
                LayoutKind::WindowsFolder => {
                    let directory = root.join("CielonWin");
                    let stage_dir = directory.join(".cielon-update-rig");
                    std::fs::create_dir_all(&stage_dir).unwrap();
                    let installed = directory.join("cielon.exe");
                    let incoming = stage_dir.join("cielon.exe");
                    std::fs::copy(&this_exe, &installed).unwrap();
                    std::fs::copy(&this_exe, &incoming).unwrap();
                    std::fs::write(directory.join("behavior"), "commit").unwrap();
                    std::fs::write(stage_dir.join("behavior"), v2_behavior).unwrap();
                    std::fs::write(directory.join(WINDOWS_VERSION_FILE), "1.0.0").unwrap();
                    Self {
                        _tmp: tmp,
                        data,
                        layout: Layout::WindowsFolder {
                            directory,
                            incoming,
                        },
                        installed_exe: installed,
                    }
                }
            }
        }

        fn request(&self) -> transaction::Transaction {
            transaction::request(
                &self.data,
                self.layout.clone(),
                "1.0.0",
                "2.0.0",
                RestartMode::Service {
                    unit: "no-such-unit-for-rig.service".into(),
                },
            )
            .expect("request update transaction")
        }

        fn start_once(&self) -> std::process::ExitStatus {
            Command::new(&self.installed_exe)
                .args(["--exact", "rig_fake_engine", "--test-threads=1", "--nocapture"])
                .env(RIG_DATA_ENV, &self.data)
                .env_remove("CIELON_UPDATE_CRASH_AT")
                .env_remove("ZERON_UPDATE_CRASH_AT")
                .env_remove("CIELON_UPDATE_WATCH_ID")
                .env_remove("ZERON_UPDATE_WATCH_ID")
                .stdout(std::process::Stdio::null())
                .status()
                .expect("spawn fake engine")
        }

        fn run_until_settled(&self) {
            for _ in 0..8 {
                let _ = self.start_once();
                if self.record().is_some_and(|r| !r.in_progress()) && self.last_ran().is_some() {
                    return;
                }
            }
            panic!(
                "update never settled: record={:?}, ran={:?}",
                self.record(),
                self.last_ran()
            );
        }

        fn record(&self) -> Option<transaction::Transaction> {
            transaction::read(&self.data)
        }

        fn last_ran(&self) -> Option<String> {
            std::fs::read_to_string(self.data.join("ran.log"))
                .ok()?
                .lines()
                .last()
                .map(str::to_owned)
        }

        fn installed_version(&self) -> String {
            match &self.layout {
                Layout::Versioned { app_root } => std::fs::read_link(app_root.join("current"))
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned(),
                Layout::MacBundle { bundle, .. } => {
                    cielon_update::bundle_app_version(bundle).unwrap()
                }
                Layout::WindowsFolder { directory, .. } => {
                    std::fs::read_to_string(directory.join(WINDOWS_VERSION_FILE))
                        .unwrap()
                        .trim()
                        .to_owned()
                }
            }
        }

        fn wait_watchdog_exit_margin(&self) {
            // Once the transaction leaves Phase::Trial, the background watchdog exits on its
            // next 250ms tick. Give it a brief margin before dropping the temp directory.
            let deadline = Instant::now() + Duration::from_millis(350);
            while Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    // -----------------------------------------------------------------------
    // 1. Full Lifecycle Matrix across all 3 Layouts (Commit & Rollback)
    // -----------------------------------------------------------------------

    #[test]
    fn full_lifecycle_matrix_commit_and_rollback_across_all_three_layouts() {
        let layouts = [
            (LayoutKind::Versioned, "commit"),
            (LayoutKind::MacBundle, "mac-portable-commit"),
            (LayoutKind::WindowsFolder, "windows-commit"),
        ];

        // --- A. Requested -> Trial -> Updated (all 3 layouts) ---
        for (kind, commit_behavior) in layouts {
            let rig = UpdateRig::new(kind, commit_behavior);
            let requested = rig.request();
            assert_eq!(requested.phase, Phase::Requested, "{kind:?}");
            assert_eq!(
                transaction::report(&rig.data).unwrap().state,
                UpdateState::InProgress,
                "{kind:?}"
            );
            assert!(
                transaction::starts_from(&rig.data, &rig.installed_exe),
                "{kind:?}: installed 1.0.0 must recognize StartTrial"
            );

            rig.run_until_settled();

            let settled = rig.record().expect("settled record");
            assert_eq!(settled.id, requested.id, "{kind:?}");
            assert_eq!(settled.phase, Phase::Updated, "{kind:?}: {:?}", settled.reason);
            assert_eq!(settled.report().state, UpdateState::Updated, "{kind:?}");
            assert_eq!(rig.installed_version(), "2.0.0", "{kind:?}");
            assert_eq!(rig.last_ran().as_deref(), Some("2.0.0"), "{kind:?}");
            assert_stores_migrated(&rig.data);
            assert!(
                !rig.data.join("update-snapshots").exists(),
                "{kind:?}: snapshots must be discarded after commit"
            );
            rig.wait_watchdog_exit_margin();
        }

        // --- B. Requested -> Trial -> RolledBack (all 3 layouts) ---
        for (kind, _) in layouts {
            let rig = UpdateRig::new(kind, "fail-after-migrate");
            let requested = rig.request();
            assert_eq!(requested.phase, Phase::Requested, "{kind:?}");

            // First start enters Trial, takes SQLite snapshots, runs 2.0.0 migration, then fails (exit 75).
            let trial_status = rig.start_once();
            assert_eq!(trial_status.code(), Some(75), "{kind:?}: trial should exit 75");
            assert_eq!(
                rig.record().unwrap().phase,
                Phase::Trial,
                "{kind:?}: transaction should be in Phase::Trial after failed trial"
            );
            assert_stores_migrated(&rig.data);
            assert!(
                rig.data.join("update-snapshots").join(&requested.id).is_dir(),
                "{kind:?}: snapshot must exist after entering Trial"
            );

            // Second start boots 1.0.0 -> detects failed Trial -> restores SQLite snapshots -> RolledBack!
            rig.run_until_settled();

            let settled = rig.record().expect("rolled back record");
            assert_eq!(settled.id, requested.id, "{kind:?}");
            assert_eq!(settled.phase, Phase::RolledBack, "{kind:?}");
            assert_eq!(settled.report().state, UpdateState::RolledBack, "{kind:?}");
            assert!(
                settled
                    .reason
                    .as_deref()
                    .is_some_and(|r| r.contains("post-migration health check failed")),
                "{kind:?}: trial failure note must propagate to rollback reason: {:?}",
                settled.reason
            );
            assert_eq!(rig.installed_version(), "1.0.0", "{kind:?}");
            assert_eq!(rig.last_ran().as_deref(), Some("1.0.0"), "{kind:?}");
            assert_stores_original(&rig.data);
            assert!(
                !rig.data.join("update-snapshots").exists(),
                "{kind:?}: snapshots must be cleaned up after rollback"
            );
            rig.wait_watchdog_exit_margin();
        }
    }

    // -----------------------------------------------------------------------
    // 2. Windows commit_trial Crash-Window Recovery
    // -----------------------------------------------------------------------

    #[test]
    fn windows_commit_trial_crash_window_recovery_preserves_committed_v2_and_migrated_stores() {
        let rig = UpdateRig::new(LayoutKind::WindowsFolder, "windows-crash-after-swap");
        let requested = rig.request();

        // Step 1: Trial runs, snapshots 1.0.0 SQLite stores, migrates them to 2.0.0,
        // writes `.cielon-version-committing`, atomically swaps `cielon.exe` to 2.0.0,
        // and CRASHES BEFORE updating `cielon-version`!
        let crashed = rig.start_once();
        assert_eq!(crashed.code(), Some(99), "expected simulated crash exit 99");

        let Layout::WindowsFolder { ref directory, .. } = rig.layout else {
            unreachable!();
        };
        assert_eq!(
            rig.record().unwrap().phase,
            Phase::Trial,
            "transaction must still be Phase::Trial right after crash"
        );
        assert_eq!(
            std::fs::read_to_string(directory.join(WINDOWS_VERSION_FILE))
                .unwrap()
                .trim(),
            "1.0.0",
            "VERSION_FILE must still say 1.0.0 before recovery boot"
        );
        assert!(
            directory.join(WINDOWS_COMMIT_MARKER).is_file(),
            "pre-swap commit marker must exist on disk after crash"
        );
        assert!(
            rig.data.join("update-snapshots").join(&requested.id).is_dir(),
            "1.0.0 SQLite snapshot must still exist on disk before recovery boot"
        );
        assert_stores_migrated(&rig.data);

        // Step 2: Reboot the committed `cielon.exe`!
        // `transaction::boot` MUST recognize via commit marker SHA-256 that `cielon.exe` IS 2.0.0,
        // settle `Phase::Updated` (NEVER `Phase::RolledBack`), repair `cielon-version` to 2.0.0,
        // clear the commit marker, and preserve 2.0.0's migrated SQLite stores intact!
        let recovered = rig.start_once();
        assert!(
            recovered.success(),
            "post-crash boot of committed 2.0.0 must succeed: {recovered:?}"
        );

        let settled = rig.record().expect("settled record");
        assert_eq!(settled.id, requested.id);
        assert_eq!(
            settled.phase,
            Phase::Updated,
            "committed 2.0.0 must settle as Updated, NEVER RolledBack: {:?}",
            settled.reason
        );
        assert_eq!(settled.report().state, UpdateState::Updated);
        assert_eq!(rig.installed_version(), "2.0.0");
        assert_eq!(rig.last_ran().as_deref(), Some("2.0.0"));
        assert!(
            !directory.join(WINDOWS_COMMIT_MARKER).exists(),
            "commit marker must be cleared after atomic VERSION_FILE repair"
        );
        assert!(
            !rig.data.join("update-snapshots").exists(),
            "snapshots must be discarded after settling committed update"
        );
        assert_stores_migrated(&rig.data);
        rig.wait_watchdog_exit_margin();
    }

    #[test]
    fn windows_crash_before_exe_swap_rolls_back_and_restores_v1_sqlite_snapshot() {
        let rig = UpdateRig::new(LayoutKind::WindowsFolder, "windows-crash-before-swap");
        let requested = rig.request();

        // Trial writes `.cielon-version-committing` for 2.0.0 but crashes BEFORE replacing `cielon.exe`.
        let crashed = rig.start_once();
        assert_eq!(crashed.code(), Some(99));
        assert_eq!(rig.record().unwrap().phase, Phase::Trial);
        assert_stores_migrated(&rig.data);

        // Next boot: `cielon.exe` digest does NOT match the commit marker -> identifies as 1.0.0 ->
        // rolls back cleanly and restores 1.0.0's SQLite snapshot!
        rig.run_until_settled();

        let settled = rig.record().expect("rolled back record");
        assert_eq!(settled.id, requested.id);
        assert_eq!(settled.phase, Phase::RolledBack);
        assert_eq!(settled.report().state, UpdateState::RolledBack);
        assert_eq!(rig.installed_version(), "1.0.0");
        assert_eq!(rig.last_ran().as_deref(), Some("1.0.0"));
        assert_stores_original(&rig.data);
        assert!(!rig.data.join("update-snapshots").exists());
        rig.wait_watchdog_exit_margin();
    }

    // -----------------------------------------------------------------------
    // 3. Missing Snapshot / Corrupt State Fail-Safe
    // -----------------------------------------------------------------------

    #[test]
    fn missing_snapshot_dir_rollback_handles_gracefully_without_panic_or_corruption() {
        let rig = UpdateRig::new(LayoutKind::Versioned, "crash-after-migrate");
        let requested = rig.request();

        // Enter Trial & mutate SQLite stores, then crash trial.
        let trial_exit = rig.start_once();
        assert_eq!(trial_exit.code(), Some(1));
        assert_eq!(rig.record().unwrap().phase, Phase::Trial);
        assert_stores_migrated(&rig.data);

        // Delete the entire snapshot directory before rollback boots!
        let snaps = rig.data.join("update-snapshots");
        assert!(snaps.is_dir());
        std::fs::remove_dir_all(&snaps).unwrap();
        assert!(!snaps.exists());

        // Reboot 1.0.0: rollback must NOT panic and must NOT silently corrupt/truncate live stores.
        let boot_exit = rig.start_once();
        assert!(
            boot_exit.success(),
            "rollback with missing snapshot dir must still boot cleanly: {boot_exit:?}"
        );

        let settled = rig.record().expect("record after missing-snapshot rollback");
        assert_eq!(settled.id, requested.id);
        assert_eq!(settled.phase, Phase::RolledBack);
        assert_eq!(settled.report().state, UpdateState::RolledBack);
        assert!(settled.reason.is_some());
        assert_eq!(rig.installed_version(), "1.0.0");
        assert_eq!(rig.last_ran().as_deref(), Some("1.0.0"));
        // Live data remains completely intact (not zeroed, corrupted, or deleted).
        assert_stores_migrated(&rig.data);
        rig.wait_watchdog_exit_margin();
    }

    #[test]
    fn corrupt_snapshot_manifest_and_missing_backup_file_fail_closed_without_panic_or_corruption() {
        // Subcase A: Corrupt snapshot `files.json` manifest.
        {
            let rig = UpdateRig::new(LayoutKind::Versioned, "crash-after-migrate");
            let requested = rig.request();
            assert_eq!(rig.start_once().code(), Some(1));
            assert_eq!(rig.record().unwrap().phase, Phase::Trial);

            let manifest = rig
                .data
                .join("update-snapshots")
                .join(&requested.id)
                .join("files.json");
            assert!(manifest.is_file());
            std::fs::write(&manifest, "{corrupt json").unwrap();

            // Reboot 1.0.0: must return an explicit Err (exit 4), NOT panic, and NOT corrupt stores!
            let boot_exit = rig.start_once();
            assert_eq!(
                boot_exit.code(),
                Some(4),
                "corrupt snapshot manifest must fail boot cleanly with exit 4 (not panic)"
            );
            let err_text = std::fs::read_to_string(rig.data.join("boot-error.txt")).unwrap();
            assert!(
                err_text.contains("restoring the databases") || err_text.contains("backup's list"),
                "unexpected boot error: {err_text}"
            );
            assert_eq!(
                rig.record().unwrap().phase,
                Phase::Restoring,
                "failed restore leaves transaction explicitly in Phase::Restoring"
            );
            assert_stores_migrated(&rig.data);
            rig.wait_watchdog_exit_margin();
        }

        // Subcase B: Missing backed-up store file inside snapshot `files/`.
        {
            let rig = UpdateRig::new(LayoutKind::Versioned, "crash-after-migrate");
            let requested = rig.request();
            assert_eq!(rig.start_once().code(), Some(1));
            assert_eq!(rig.record().unwrap().phase, Phase::Trial);

            let backed_up = rig
                .data
                .join("update-snapshots")
                .join(&requested.id)
                .join("files/pull-requests.sqlite3");
            assert!(backed_up.is_file());
            std::fs::remove_file(&backed_up).unwrap();

            let boot_exit = rig.start_once();
            assert_eq!(
                boot_exit.code(),
                Some(4),
                "missing file in snapshot must fail boot cleanly with exit 4 (not panic)"
            );
            let err_text = std::fs::read_to_string(rig.data.join("boot-error.txt")).unwrap();
            assert!(
                err_text.contains("restoring"),
                "unexpected boot error for missing backup file: {err_text}"
            );
            assert_eq!(rig.record().unwrap().phase, Phase::Restoring);
            // pull-requests.sqlite3 on disk must remain untouched (no truncated partial overwrite).
            assert_eq!(
                std::fs::read_to_string(pr_store(&rig.data)).unwrap(),
                MIGRATED_PRS
            );
            rig.wait_watchdog_exit_margin();
        }
    }

    #[test]
    fn corrupt_transaction_record_is_set_aside_and_boot_recovers_cleanly() {
        let rig = UpdateRig::new(LayoutKind::Versioned, "commit");
        std::fs::write(rig.data.join("update-transaction.json"), b"{not valid json!!!").unwrap();

        // Reading corrupt record must not panic; it sets the file aside and returns None.
        assert_eq!(transaction::read(&rig.data), None);
        assert!(!rig.data.join("update-transaction.json").exists());
        assert!(rig.data.join("update-transaction.json.unreadable").is_file());

        // Write corrupt record again and verify a full child boot sets it aside and starts 1.0.0 cleanly.
        std::fs::write(rig.data.join("update-transaction.json"), b"truncated").unwrap();
        let exit = rig.start_once();
        assert!(exit.success(), "boot with corrupt transaction record must succeed: {exit:?}");
        assert_eq!(rig.last_ran().as_deref(), Some("1.0.0"));
        assert!(rig.data.join("update-transaction.json.unreadable").is_file());
        assert_stores_original(&rig.data);
    }
}
