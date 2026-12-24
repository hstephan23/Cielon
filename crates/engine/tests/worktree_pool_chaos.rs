//! Worktree Slot Pool concurrency, deferred `PendingRelease` + `MissionBoard` sync,
//! submodule resilience, and `LandMode::Squash` / conflict-preservation chaos tests.
//!
//! All tests run against isolated temporary git repos with deterministic author/committer
//! environment variables and zero network access.

mod support;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::Barrier;

use cielon_engine::repos::LandOutcome;
use cielon_proto::{
    AccessMode, HarnessId, LandMode, MissionBoard, MissionRole, MissionStatus, MissionTask,
    MissionTaskStatus, NavigatorConfig, SandboxLevel, TaskIsolation,
};
use cielon_rpc::methods;

use support::{TestEngine, git_cmd, git_ok, init_git_repo};

#[cfg(unix)]
async fn configure_pool(engine: &TestEngine, pool_size: u32) {
    engine
        .rpc_value(
            methods::WORKTREE_STORAGE,
            json!({
                "action": "configure",
                "settings": {
                    "enabled": true,
                    "budgetGb": 30,
                    "idleHours": 24,
                    "hibernate": true,
                    "archiveDays": 7,
                    "compilerCache": false,
                    "poolEnabled": true,
                    "poolSize": pool_size,
                }
            }),
        )
        .await
        .expect("configure worktree pool");
}

#[cfg(unix)]
async fn pool_slots_preview(engine: &TestEngine) -> Vec<Value> {
    let preview = engine
        .rpc_value(methods::WORKTREE_STORAGE, json!({ "action": "preview" }))
        .await
        .expect("worktree storage preview");
    preview["pool"]["slots"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 1. Concurrent Slot Acquisition & Release Stress
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[tokio::test]
async fn concurrent_slot_acquisition_and_release_stress() {
    let engine = TestEngine::builder().build();
    let repo_dir = engine
        .dir
        .path()
        .canonicalize()
        .unwrap()
        .join("stress-repo");
    init_git_repo(&repo_dir);
    configure_pool(&engine, 4).await;

    let nav_cfg = NavigatorConfig {
        require_reviewer: Some(false),
        ..Default::default()
    };
    engine.create_navigator("nav-stress", &repo_dir, HarnessId::Mock, Some(nav_cfg));
    let worker_cfg = TestEngine::chat_config(
        HarnessId::Mock,
        SandboxLevel::WorkspaceWrite,
        AccessMode::FullAccess,
    );

    // Wave 1: 6 concurrent workers hit a 4-slot pool behind a barrier simultaneously.
    const TOTAL_WORKERS: usize = 6;
    let barrier = Arc::new(Barrier::new(TOTAL_WORKERS));
    let mut handles = Vec::with_capacity(TOTAL_WORKERS);
    for idx in 0..TOTAL_WORKERS {
        let repos = engine.core.repos.clone();
        let repo = repo_dir.clone();
        let barrier = barrier.clone();
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            let (wt, id) = repos
                .create_navigator_worktree(&repo, "main")
                .await
                .unwrap_or_else(|e| panic!("worker {idx} acquire failed: {e}"));
            // Each worker writes and commits a unique marker file on its own checkout/branch.
            let marker = format!("worker-{idx}.txt");
            std::fs::write(Path::new(&wt.path).join(&marker), format!("payload-{idx}\n")).unwrap();
            git_cmd(Path::new(&wt.path), &["add", &marker]);
            git_cmd(Path::new(&wt.path), &["commit", "-m", &format!("worker {idx} work")]);
            let branch = git_cmd(Path::new(&wt.path), &["branch", "--show-current"]);
            (idx, wt, id.expect("managed id"), branch)
        }));
    }

    let mut acquired = Vec::with_capacity(TOTAL_WORKERS);
    for h in handles {
        acquired.push(h.await.expect("worker task joined"));
    }

    // Assert strictly disjoint paths, IDs, and branch names — zero slot/branch clobbering.
    let mut seen_paths = HashSet::new();
    let mut seen_ids = HashSet::new();
    let mut seen_branches = HashSet::new();
    let mut pooled_count = 0usize;
    let mut overflow_count = 0usize;

    for (idx, wt, id, checked_out_branch) in &acquired {
        assert!(
            seen_paths.insert(wt.path.clone()),
            "duplicate worktree path assigned concurrently: {}",
            wt.path
        );
        assert!(
            seen_ids.insert(id.clone()),
            "duplicate managed ID assigned concurrently: {id}"
        );
        assert_eq!(
            wt.branch, *checked_out_branch,
            "worker {idx} branch mismatch"
        );
        assert!(
            seen_branches.insert(wt.branch.clone()),
            "duplicate branch assigned concurrently: {}",
            wt.branch
        );
        // Verify each worker's file wasn't clobbered by any other concurrent worker.
        let marker_path = Path::new(&wt.path).join(format!("worker-{idx}.txt"));
        assert_eq!(
            std::fs::read_to_string(&marker_path).unwrap(),
            format!("payload-{idx}\n"),
            "worker {idx} file clobbered"
        );
        if wt.path.contains(".slots/slot-") {
            pooled_count += 1;
        } else {
            overflow_count += 1;
        }
    }
    assert_eq!(pooled_count, 4, "bounded 4-slot pool must issue exactly 4 pooled slots");
    assert_eq!(overflow_count, 2, "remaining 2 concurrent workers must overflow cleanly");

    // Record all 6 workers on the Mission Board and release them concurrently via DISCARD_MISSION_TASK.
    let mut tasks = Vec::with_capacity(TOTAL_WORKERS);
    for (idx, wt, id, _) in &acquired {
        let chat_id = format!("worker-stress-{idx}");
        engine.create_subagent(
            &chat_id,
            "nav-stress",
            Some(Path::new(&wt.path)),
            Some(worker_cfg.clone()),
        );
        engine
            .core
            .workspace
            .set_chat_branch(&chat_id, &wt.branch)
            .unwrap();
        tasks.push(MissionTask {
            id: format!("t-stress-{idx}"),
            title: format!("Stress worker {idx}"),
            role: MissionRole::Implementer,
            isolation: TaskIsolation::Worktree,
            status: MissionTaskStatus::Running,
            worker_chat_id: Some(chat_id),
            worktree_id: Some(id.clone()),
            worktree_path: Some(wt.path.clone()),
            branch: Some(wt.branch.clone()),
            ..Default::default()
        });
    }
    let board = MissionBoard {
        mission_id: "m-stress".into(),
        status: MissionStatus::Active,
        tasks,
        ..Default::default()
    };
    engine
        .core
        .doc_host
        .set_mission_board("nav-stress", &board)
        .unwrap();

    let release_barrier = Arc::new(Barrier::new(TOTAL_WORKERS));
    let mut release_handles = Vec::with_capacity(TOTAL_WORKERS);
    for idx in 0..TOTAL_WORKERS {
        let rpc = engine.rpc();
        let release_barrier = release_barrier.clone();
        release_handles.push(tokio::spawn(async move {
            use cielon_rpc::{RpcReply, RpcService};
            release_barrier.wait().await;
            let RpcReply::Value(reply) = rpc
                .handle(
                    methods::DISCARD_MISSION_TASK,
                    json!({
                        "chatId": "nav-stress",
                        "taskId": format!("t-stress-{idx}"),
                        "reason": "stress release",
                    }),
                )
                .await
                .unwrap_or_else(|e| panic!("discard t-stress-{idx} failed: {e}"))
            else {
                panic!("expected Value reply");
            };
            assert_eq!(reply["ok"], true, "t-stress-{idx}: {reply}");
            assert_eq!(reply["hibernated"], true, "t-stress-{idx} must hibernate cleanly: {reply}");
        }));
    }
    for h in release_handles {
        h.await.expect("release task joined");
    }

    // Verify all 4 pool slots recovered cleanly to `Available` with zero quarantined slots.
    let slots = pool_slots_preview(&engine).await;
    assert_eq!(slots.len(), 4, "pool must contain exactly 4 slots: {slots:#?}");
    for slot in &slots {
        assert_eq!(
            slot["phase"], "Available",
            "released slot must recover to Available: {slot}"
        );
        assert!(
            slot["quarantineReason"].is_null(),
            "released slot must not be quarantined: {slot}"
        );
    }

    // Wave 2: 4 concurrent acquisitions must immediately reclaim all 4 warm pooled slots (zero overflow).
    let wave2_barrier = Arc::new(Barrier::new(4));
    let mut wave2_handles = Vec::with_capacity(4);
    for idx in 0..4 {
        let repos = engine.core.repos.clone();
        let repo = repo_dir.clone();
        let wave2_barrier = wave2_barrier.clone();
        wave2_handles.push(tokio::spawn(async move {
            wave2_barrier.wait().await;
            repos
                .create_navigator_worktree(&repo, "main")
                .await
                .unwrap_or_else(|e| panic!("wave2 worker {idx} acquire failed: {e}"))
        }));
    }
    let mut wave2_paths = HashSet::new();
    for h in wave2_handles {
        let (wt, _) = h.await.expect("wave2 join");
        assert!(
            wt.path.contains(".slots/slot-"),
            "recovered pool must serve wave 2 without overflowing: {}",
            wt.path
        );
        assert!(
            wave2_paths.insert(wt.path.clone()),
            "wave 2 assigned duplicate slot: {}",
            wt.path
        );
    }
    assert_eq!(wave2_paths.len(), 4);

    engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 2. Deferred PendingRelease & MissionBoard Sync
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[tokio::test]
async fn deferred_pending_release_syncs_mission_board_before_slot_reuse() {
    let engine = TestEngine::builder().build();
    let repo_dir = engine
        .dir
        .path()
        .canonicalize()
        .unwrap()
        .join("pending-release-repo");
    init_git_repo(&repo_dir);

    // Constrain pool to 1 slot so Task B MUST reuse the exact same slot once Task A releases.
    configure_pool(&engine, 1).await;

    let nav_cfg = NavigatorConfig {
        require_reviewer: Some(false),
        ..Default::default()
    };
    engine.create_navigator("nav-pending", &repo_dir, HarnessId::Mock, Some(nav_cfg));
    let worker_cfg = TestEngine::chat_config(
        HarnessId::Mock,
        SandboxLevel::WorkspaceWrite,
        AccessMode::FullAccess,
    );

    // Acquire slot-1 for Task A and commit Task A's work.
    let (wt_a, slot_a_id) = engine
        .core
        .repos
        .create_navigator_worktree(&repo_dir, "main")
        .await
        .unwrap();
    let slot_a_id = slot_a_id.expect("slot-1 managed id");
    assert!(
        Path::new(&wt_a.path).ends_with(".slots/slot-1"),
        "expected slot-1, got {}",
        wt_a.path
    );
    std::fs::write(Path::new(&wt_a.path).join("task-a.txt"), "task-a-payload\n").unwrap();
    git_cmd(Path::new(&wt_a.path), &["add", "task-a.txt"]);
    git_cmd(Path::new(&wt_a.path), &["commit", "-m", "task A commit"]);

    engine.create_subagent(
        "worker-task-a",
        "nav-pending",
        Some(Path::new(&wt_a.path)),
        Some(worker_cfg.clone()),
    );
    engine
        .core
        .workspace
        .set_chat_branch("worker-task-a", &wt_a.branch)
        .unwrap();

    let board = MissionBoard {
        mission_id: "m-pending".into(),
        status: MissionStatus::Active,
        tasks: vec![MissionTask {
            id: "task-a".into(),
            title: "Task A".into(),
            role: MissionRole::Implementer,
            isolation: TaskIsolation::Worktree,
            status: MissionTaskStatus::Running,
            worker_chat_id: Some("worker-task-a".into()),
            worktree_id: Some(slot_a_id.clone()),
            worktree_path: Some(wt_a.path.clone()),
            branch: Some(wt_a.branch.clone()),
            ..Default::default()
        }],
        ..Default::default()
    };
    engine
        .core
        .doc_host
        .set_mission_board("nav-pending", &board)
        .unwrap();

    // Hold a REAL active worktree lease on slot-1 via a running command in wt_a.path.
    let active_cmd = engine
        .core
        .commands
        .start(&wt_a.path, "sleep 30", None)
        .expect("start lease-holding command");

    // Land Task A while the lease is held -> landing succeeds, but slot release MUST defer!
    let land_reply = engine
        .rpc_value(
            methods::LAND_MISSION_TASK,
            json!({
                "chatId": "nav-pending",
                "taskId": "task-a",
                "skipReviewCheck": true,
            }),
        )
        .await
        .expect("land task A while leased");
    assert_eq!(land_reply["status"], "landed", "{land_reply}");
    assert_eq!(land_reply["hibernated"], false, "{land_reply}");
    assert!(
        land_reply["hibernationReason"]
            .as_str()
            .is_some_and(|s| s.contains("deferred release")),
        "expected deferred release reason, got {land_reply}"
    );

    // Slot-1 must be in PendingRelease while the lease is still held.
    let slots_while_held = pool_slots_preview(&engine).await;
    assert_eq!(slots_while_held.len(), 1);
    assert_eq!(slots_while_held[0]["phase"], "PendingRelease");

    // Drop the lease by stopping the command -> background maintenance drains PendingRelease
    // and syncs both worker-task-a's cwd AND Task A's MissionBoard entry!
    engine
        .core
        .commands
        .stop(&active_cmd.id)
        .await
        .expect("stop lease-holding command");

    engine
        .wait_until(
            Duration::from_secs(15),
            "background maintenance completes PendingRelease and syncs MissionBoard",
            || {
                engine
                    .core
                    .doc_host
                    .mission_board("nav-pending")
                    .ok()
                    .flatten()
                    .and_then(|b| b.task("task-a").cloned())
                    .is_some_and(|t| {
                        t.worktree_hibernated
                            && t.worktree_path.as_deref() != Some(wt_a.path.as_str())
                    })
            },
        )
        .await;

    let board_after_sync = engine
        .core
        .doc_host
        .mission_board("nav-pending")
        .unwrap()
        .unwrap();
    let task_a_synced = board_after_sync.task("task-a").unwrap();
    assert!(
        task_a_synced.worktree_hibernated,
        "Task A must be marked worktree_hibernated=true after PendingRelease drains"
    );
    let task_a_sleeping_path = task_a_synced
        .worktree_path
        .clone()
        .expect("Task A sleeping virtual path");
    assert_ne!(task_a_sleeping_path, wt_a.path);
    assert!(
        !task_a_sleeping_path.contains(".slots"),
        "Task A must point at its sleeping virtual path, not .slots: {task_a_sleeping_path}"
    );
    assert_ne!(
        task_a_synced.worktree_id.as_deref(),
        Some(slot_a_id.as_str()),
        "Task A worktree_id must switch to sleeping entry ID"
    );
    assert_eq!(
        engine
            .core
            .workspace
            .chat("worker-task-a")
            .unwrap()
            .unwrap()
            .cwd
            .as_deref(),
        Some(task_a_sleeping_path.as_str()),
        "worker-task-a cwd must also be rebound away from slot-1"
    );

    // Now acquire the EXACT SAME slot-1 for Task B and write Task B's files.
    let (wt_b, slot_b_id) = engine
        .core
        .repos
        .create_navigator_worktree(&repo_dir, "main")
        .await
        .unwrap();
    assert_eq!(
        wt_b.path, wt_a.path,
        "Task B must reuse the exact same slot-1 checkout"
    );
    assert_eq!(slot_b_id.as_deref(), Some(slot_a_id.as_str()));
    assert_ne!(wt_b.branch, wt_a.branch);

    std::fs::write(Path::new(&wt_b.path).join("task-b.txt"), "task-b-live\n").unwrap();
    git_cmd(Path::new(&wt_b.path), &["add", "task-b.txt"]);
    git_cmd(Path::new(&wt_b.path), &["commit", "-m", "task B commit"]);

    // Verify Task A's MissionBoard entry STILL points to Task A's hibernated path —
    // NEVER at Task B's live slot-1 checkout!
    let board_during_b = engine
        .core
        .doc_host
        .mission_board("nav-pending")
        .unwrap()
        .unwrap();
    let task_a_during_b = board_during_b.task("task-a").unwrap();
    assert!(task_a_during_b.worktree_hibernated);
    assert_eq!(
        task_a_during_b.worktree_path.as_deref(),
        Some(task_a_sleeping_path.as_str())
    );
    assert_ne!(
        task_a_during_b.worktree_path.as_deref(),
        Some(wt_b.path.as_str())
    );

    // Restoring Task A brings back Task A's checkout at its separate path without disturbing Task B!
    let restore_reply = engine
        .rpc_value(
            methods::RESTORE_MISSION_WORKTREE,
            json!({
                "chatId": "nav-pending",
                "taskId": "task-a",
            }),
        )
        .await
        .expect("restore hibernated Task A");
    let restored_a_path = PathBuf::from(restore_reply["path"].as_str().unwrap());
    assert_ne!(restored_a_path, PathBuf::from(&wt_b.path));
    assert!(restored_a_path.join("task-a.txt").is_file());
    assert!(
        !restored_a_path.join("task-b.txt").exists(),
        "restored Task A must not contain Task B's uncommitted/branch files"
    );
    assert_eq!(
        std::fs::read_to_string(Path::new(&wt_b.path).join("task-b.txt")).unwrap(),
        "task-b-live\n",
        "Task B's live slot-1 checkout must remain untouched"
    );

    engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 3. Submodule Repo Resilience
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[tokio::test]
async fn submodule_repo_cycles_through_pool_without_quarantine_or_exhaustion() {
    let engine = TestEngine::builder().build();
    let root = engine.dir.path().canonicalize().unwrap();
    let sub_src = root.join("local-sub-src");
    let main_repo = root.join("main-with-submodule");

    // 1. Create a local file-protocol submodule source repo.
    init_git_repo(&sub_src);
    std::fs::write(sub_src.join("sublib.rs"), "pub fn sub() -> u32 { 42 }\n").unwrap();
    git_cmd(&sub_src, &["add", "sublib.rs"]);
    git_cmd(&sub_src, &["commit", "-m", "add sublib"]);

    // 2. Create main repo and add local file-protocol submodule (160000 gitlink).
    init_git_repo(&main_repo);
    git_cmd(
        &main_repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            sub_src.to_str().unwrap(),
            "deps/sub",
        ],
    );
    git_cmd(&main_repo, &["commit", "-m", "add local file submodule"]);

    // Verify 160000 gitlink entry exists in the index.
    let staged = git_cmd(&main_repo, &["ls-files", "--stage", "deps/sub"]);
    assert!(
        staged.starts_with("160000 "),
        "expected 160000 gitlink entry for deps/sub, got: {staged}"
    );

    configure_pool(&engine, 4).await;
    let nav_cfg = NavigatorConfig {
        require_reviewer: Some(false),
        ..Default::default()
    };
    engine.create_navigator("nav-sub", &main_repo, HarnessId::Mock, Some(nav_cfg));

    // 3. Cycle 7 sequential acquisitions/releases (>4!) through the 4-slot pool:
    //    ZERO slots may be quarantined and every single acquisition must stay inside `.slots/`.
    for cycle in 1..=7u32 {
        let (wt, slot_id) = engine
            .core
            .repos
            .create_navigator_worktree(&main_repo, "main")
            .await
            .unwrap_or_else(|e| panic!("cycle {cycle} acquire failed: {e}"));
        let slot_id = slot_id.expect("pooled slot id");
        assert!(
            wt.path.contains(".slots/slot-"),
            "cycle {cycle} must reuse pooled slot (pool must never exhaust): {}",
            wt.path
        );

        // Commit a unique file in the slot.
        let file = format!("cycle-{cycle}.txt");
        std::fs::write(Path::new(&wt.path).join(&file), format!("cycle {cycle}\n")).unwrap();
        git_cmd(Path::new(&wt.path), &["add", &file]);
        git_cmd(Path::new(&wt.path), &["commit", "-m", &format!("cycle {cycle}")]);

        let task_id = format!("t-sub-{cycle}");
        let board = MissionBoard {
            mission_id: format!("m-sub-{cycle}"),
            status: MissionStatus::Active,
            tasks: vec![MissionTask {
                id: task_id.clone(),
                title: format!("Submodule cycle {cycle}"),
                role: MissionRole::Implementer,
                isolation: TaskIsolation::Worktree,
                status: MissionTaskStatus::Running,
                worktree_id: Some(slot_id),
                worktree_path: Some(wt.path.clone()),
                branch: Some(wt.branch.clone()),
                ..Default::default()
            }],
            ..Default::default()
        };
        engine
            .core
            .doc_host
            .set_mission_board("nav-sub", &board)
            .unwrap();

        // Alternate between landing and discarding to exercise both release paths.
        let reply = if cycle % 2 == 1 {
            engine
                .rpc_value(
                    methods::LAND_MISSION_TASK,
                    json!({
                        "chatId": "nav-sub",
                        "taskId": task_id,
                        "skipReviewCheck": true,
                    }),
                )
                .await
                .unwrap_or_else(|e| panic!("cycle {cycle} land failed: {e}"))
        } else {
            engine
                .rpc_value(
                    methods::DISCARD_MISSION_TASK,
                    json!({
                        "chatId": "nav-sub",
                        "taskId": task_id,
                        "reason": "cycle discard",
                    }),
                )
                .await
                .unwrap_or_else(|e| panic!("cycle {cycle} discard failed: {e}"))
        };
        assert_eq!(
            reply["hibernated"], true,
            "cycle {cycle} must release/hibernate cleanly without quarantine: {reply}"
        );

        let slots = pool_slots_preview(&engine).await;
        for slot in &slots {
            assert_ne!(
                slot["phase"], "Quarantined",
                "cycle {cycle}: submodule repo must NEVER quarantine a slot: {slot}"
            );
            assert!(
                slot["quarantineReason"].is_null(),
                "cycle {cycle}: unexpected quarantineReason: {slot}"
            );
        }
    }

    // 4. Also burst all 4 slots simultaneously, release all 4, and burst 4 more (8 total across 4 slots).
    for burst in 1..=2u32 {
        let mut burst_wts = Vec::new();
        let mut tasks = Vec::new();
        for s in 0..4u32 {
            let (wt, id) = engine
                .core
                .repos
                .create_navigator_worktree(&main_repo, "main")
                .await
                .unwrap();
            assert!(
                wt.path.contains(".slots/slot-"),
                "burst {burst} slot {s} overflowed unexpectedly: {}",
                wt.path
            );
            let tid = format!("t-burst-{burst}-{s}");
            tasks.push(MissionTask {
                id: tid,
                title: format!("Burst {burst}-{s}"),
                role: MissionRole::Implementer,
                isolation: TaskIsolation::Worktree,
                status: MissionTaskStatus::Running,
                worktree_id: id,
                worktree_path: Some(wt.path.clone()),
                branch: Some(wt.branch.clone()),
                ..Default::default()
            });
            burst_wts.push(wt);
        }
        let board = MissionBoard {
            mission_id: format!("m-burst-{burst}"),
            status: MissionStatus::Active,
            tasks,
            ..Default::default()
        };
        engine
            .core
            .doc_host
            .set_mission_board("nav-sub", &board)
            .unwrap();
        for s in 0..4u32 {
            let r = engine
                .rpc_value(
                    methods::DISCARD_MISSION_TASK,
                    json!({
                        "chatId": "nav-sub",
                        "taskId": format!("t-burst-{burst}-{s}"),
                    }),
                )
                .await
                .unwrap();
            assert_eq!(r["hibernated"], true, "burst {burst}-{s}: {r}");
        }
        let slots = pool_slots_preview(&engine).await;
        assert_eq!(slots.len(), 4);
        assert!(
            slots.iter().all(|s| s["phase"] == "Available"),
            "burst {burst}: all 4 slots must return to Available: {slots:#?}"
        );
    }

    engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 4. LandMode::Squash Branch Pruning & Conflict Preservation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn land_mode_squash_prunes_branch_and_conflict_preserves_staged_user_changes() {
    let engine = TestEngine::builder().build();
    let repo_dir = engine
        .dir
        .path()
        .canonicalize()
        .unwrap()
        .join("squash-conflict-repo");
    init_git_repo(&repo_dir);

    // Configure Navigator with LandMode::Squash.
    let mut nav_settings = engine.core.navigator.settings();
    nav_settings.land_mode = LandMode::Squash;
    engine.core.navigator.set_settings(nav_settings).unwrap();

    let nav_cfg = NavigatorConfig {
        require_reviewer: Some(false),
        ..Default::default()
    };
    engine.create_navigator("nav-squash", &repo_dir, HarnessId::Mock, Some(nav_cfg));

    // --- Part A: Land worker branch via LandMode::Squash & verify branch pruning ---
    let (wt_squash, wt_squash_id) = engine
        .core
        .repos
        .create_navigator_worktree(&repo_dir, "main")
        .await
        .unwrap();
    let squash_branch = wt_squash.branch.clone();
    std::fs::write(Path::new(&wt_squash.path).join("feature_a.txt"), "part 1\n").unwrap();
    git_cmd(Path::new(&wt_squash.path), &["add", "feature_a.txt"]);
    git_cmd(Path::new(&wt_squash.path), &["commit", "-m", "wip 1"]);
    std::fs::write(Path::new(&wt_squash.path).join("feature_b.txt"), "part 2\n").unwrap();
    git_cmd(Path::new(&wt_squash.path), &["add", "feature_b.txt"]);
    git_cmd(Path::new(&wt_squash.path), &["commit", "-m", "wip 2"]);

    let board = MissionBoard {
        mission_id: "m-squash".into(),
        status: MissionStatus::Active,
        tasks: vec![MissionTask {
            id: "t-squash".into(),
            title: "Squash feature".into(),
            role: MissionRole::Implementer,
            isolation: TaskIsolation::Worktree,
            status: MissionTaskStatus::Running,
            worktree_id: wt_squash_id,
            worktree_path: Some(wt_squash.path.clone()),
            branch: Some(squash_branch.clone()),
            ..Default::default()
        }],
        ..Default::default()
    };
    engine
        .core
        .doc_host
        .set_mission_board("nav-squash", &board)
        .unwrap();

    let land_reply = engine
        .rpc_value(
            methods::LAND_MISSION_TASK,
            json!({
                "chatId": "nav-squash",
                "taskId": "t-squash",
                "commitMessage": "squash: land feature A + B",
                "skipReviewCheck": true,
            }),
        )
        .await
        .expect("LandMode::Squash via LAND_MISSION_TASK");
    assert_eq!(land_reply["status"], "landed", "{land_reply}");
    assert_eq!(
        std::fs::read_to_string(repo_dir.join("feature_a.txt")).unwrap(),
        "part 1\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo_dir.join("feature_b.txt")).unwrap(),
        "part 2\n"
    );
    #[cfg(unix)]
    {
        assert_eq!(land_reply["hibernated"], true, "{land_reply}");
        assert!(
            !git_ok(
                &repo_dir,
                &["show-ref", "--verify", "--quiet", &format!("refs/heads/{squash_branch}")],
            ),
            "LandMode::Squash must prune worker branch {squash_branch} on release"
        );
    }

    // Also verify unattached branch squash pruning via direct Repos::land_branch.
    git_cmd(&repo_dir, &["checkout", "-b", "feat/direct-squash"]);
    std::fs::write(repo_dir.join("direct.txt"), "direct squash\n").unwrap();
    git_cmd(&repo_dir, &["add", "direct.txt"]);
    git_cmd(&repo_dir, &["commit", "-m", "direct squash work"]);
    git_cmd(&repo_dir, &["checkout", "main"]);

    let direct_out = engine
        .core
        .repos
        .land_branch(&repo_dir, "feat/direct-squash", LandMode::Squash, "squash direct")
        .await
        .unwrap();
    assert!(matches!(direct_out, LandOutcome::Landed { .. }), "{direct_out:?}");
    assert!(
        !git_ok(
            &repo_dir,
            &["show-ref", "--verify", "--quiet", "refs/heads/feat/direct-squash"],
        ),
        "direct LandMode::Squash must prune unattached branch"
    );

    // --- Part B: Pre-existing staged user edit in target_cwd + conflicting worker branch ---
    let (wt_conflict, wt_conflict_id) = engine
        .core
        .repos
        .create_navigator_worktree(&repo_dir, "main")
        .await
        .unwrap();
    let conflict_branch = wt_conflict.branch.clone();
    std::fs::write(
        Path::new(&wt_conflict.path).join("shared.txt"),
        "worker-conflicting-edit\n",
    )
    .unwrap();
    git_cmd(Path::new(&wt_conflict.path), &["add", "shared.txt"]);
    git_cmd(
        Path::new(&wt_conflict.path),
        &["commit", "-m", "worker conflicting edit"],
    );

    // Advance main on the same line of `shared.txt` to guarantee a real 3-way merge conflict.
    std::fs::write(repo_dir.join("shared.txt"), "main-diverged-edit\n").unwrap();
    git_cmd(&repo_dir, &["add", "shared.txt"]);
    git_cmd(&repo_dir, &["commit", "-m", "main diverged edit"]);

    // Stage an UNRELATED user edit in `target_cwd` BEFORE attempting to land the conflicting branch!
    std::fs::write(repo_dir.join("user_staged.txt"), "precious-user-work\n").unwrap();
    git_cmd(&repo_dir, &["add", "user_staged.txt"]);

    // Attempt landing in BOTH Squash and Merge modes: MUST fail cleanly WITHOUT wiping `user_staged.txt`!
    for mode in [LandMode::Squash, LandMode::Merge] {
        let err = engine
            .core
            .repos
            .land_branch(&repo_dir, &conflict_branch, mode, "attempt over staged")
            .await
            .expect_err("landing over pre-existing staged user edits must fail");
        assert!(
            err.to_string().to_ascii_lowercase().contains("staged"),
            "{mode:?}: expected staged-changes refusal, got: {err}"
        );
        // Pre-existing staged file MUST still be staged in the index AND intact on disk!
        let cached = git_cmd(&repo_dir, &["diff", "--cached", "--name-only"]);
        assert_eq!(
            cached, "user_staged.txt",
            "{mode:?}: pre-existing staged user edit was altered or dropped!"
        );
        assert_eq!(
            std::fs::read_to_string(repo_dir.join("user_staged.txt")).unwrap(),
            "precious-user-work\n",
            "{mode:?}: staged file content corrupted"
        );
        assert_eq!(
            std::fs::read_to_string(repo_dir.join("shared.txt")).unwrap(),
            "main-diverged-edit\n",
            "{mode:?}: target checkout shared.txt must stay untouched"
        );
    }

    // Also test via LAND_MISSION_TASK RPC while user edit is staged.
    let conflict_board = MissionBoard {
        mission_id: "m-conflict".into(),
        status: MissionStatus::Active,
        tasks: vec![MissionTask {
            id: "t-conflict".into(),
            title: "Conflicting worker".into(),
            role: MissionRole::Implementer,
            isolation: TaskIsolation::Worktree,
            status: MissionTaskStatus::Running,
            worktree_id: wt_conflict_id,
            worktree_path: Some(wt_conflict.path.clone()),
            branch: Some(conflict_branch.clone()),
            ..Default::default()
        }],
        ..Default::default()
    };
    engine
        .core
        .doc_host
        .set_mission_board("nav-squash", &conflict_board)
        .unwrap();

    let rpc_err = engine
        .rpc_value(
            methods::LAND_MISSION_TASK,
            json!({
                "chatId": "nav-squash",
                "taskId": "t-conflict",
                "skipReviewCheck": true,
            }),
        )
        .await
        .expect_err("LAND_MISSION_TASK must fail cleanly with pre-existing staged edits");
    assert!(
        rpc_err.to_string().to_ascii_lowercase().contains("staged"),
        "expected staged-changes error, got: {rpc_err}"
    );
    assert_eq!(
        git_cmd(&repo_dir, &["diff", "--cached", "--name-only"]),
        "user_staged.txt",
        "LAND_MISSION_TASK failure must preserve pre-existing staged user edit"
    );

    // Unstage and remove user_staged.txt, then trigger the actual merge conflict via LAND_MISSION_TASK
    // and direct land_branch (both Squash & Merge) -> clean Conflict outcome with clean target_cwd!
    git_cmd(&repo_dir, &["reset", "HEAD", "--", "user_staged.txt"]);
    std::fs::remove_file(repo_dir.join("user_staged.txt")).unwrap();

    for mode in [LandMode::Squash, LandMode::Merge] {
        let outcome = engine
            .core
            .repos
            .land_branch(&repo_dir, &conflict_branch, mode, "conflict check")
            .await
            .unwrap();
        assert!(
            matches!(outcome, LandOutcome::Conflict { ref files, .. } if files.iter().any(|f| f == "shared.txt")),
            "{mode:?}: expected Conflict on shared.txt, got {outcome:?}"
        );
        assert!(
            git_cmd(&repo_dir, &["status", "--porcelain"]).is_empty(),
            "{mode:?}: target checkout must be completely clean after conflict abort"
        );
    }

    let conflict_reply = engine
        .rpc_value(
            methods::LAND_MISSION_TASK,
            json!({
                "chatId": "nav-squash",
                "taskId": "t-conflict",
                "skipReviewCheck": true,
            }),
        )
        .await
        .expect("LAND_MISSION_TASK conflict returns structured conflict reply");
    assert_eq!(conflict_reply["status"], "conflict", "{conflict_reply}");
    assert!(
        conflict_reply["files"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|f| f == "shared.txt")),
        "{conflict_reply}"
    );
    let post_conflict_board = engine
        .core
        .doc_host
        .mission_board("nav-squash")
        .unwrap()
        .unwrap();
    assert_eq!(
        post_conflict_board.task("t-conflict").unwrap().status,
        MissionTaskStatus::FixRequested
    );
    assert!(
        git_cmd(&repo_dir, &["status", "--porcelain"]).is_empty(),
        "target_cwd must remain clean after RPC merge conflict"
    );

    engine.shutdown().await;
}
