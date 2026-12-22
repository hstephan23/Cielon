# Managed worktrees

[Worktree storage settings](../reference/worktree-storage.md) are enabled by default on the host (opt-out in Settings). Checkout choice remains independent. The [storage manager](../../crates/engine/src/worktree_storage.rs) coordinates [cleanup planning](../../crates/engine/src/worktree_storage/policy.rs), [Git recovery](../../crates/engine/src/worktree_storage/checkout.rs) and the per-repository [worktree slot pool](../../crates/engine/src/worktree_storage/pool.rs).

## Decision

Give each parallel task an isolated checkout and let the engine reclaim its build files independently. A task can have several chats. Reading a transcript costs no checkout, and a follow-up should find the same files and branch. A user who picks **Local checkout** keeps the existing behavior and stays outside automatic cleanup.

The engine on the machine that holds the repository is the only writer. A client can ask it to explain a storage decision. A chat message, synced path, branch prefix or repository-supplied configuration cannot grant deletion authority.

## Components

```mermaid
flowchart TB
    UI["Desktop · Storage settings"] -->|Preview, pin, sweep, trim, reset, restore| RPC["Host RPC"]
    Chat["Chat · first run or resume"] -->|Durable command| Doc["Doc host"]
    subgraph Host["Engine on the repository device"]
        RPC --> Manager["Worktree manager"]
        Doc --> Manager
        Activity["Runs, terminals, builds and editors"] -->|Acquire and release leases| Manager
        Scheduler["Idle timer and disk pressure"] -->|Request a plan| Manager
        Manager <-->|Ownership, pins, slots, journal| DB[("Device-local SQLite")]
        Manager -->|Recheck under lock| Policy{"Permitted action?"}
        Policy -->|In use or uncertain| Hold["Keep and explain"]
        Policy -->|Rebuildable output| Cache["Build cache adapter"]
        Policy -->|Archived or finished ephemeral| Git["Git worktree adapter"]
        Policy -->|Warm parallel worker| Pool["Worktree slot pool"]
        Git --> Trees["Isolated checkout per task"]
        Git --> Refs["Branch and recovery ref"]
        Pool --> Slots["Fixed .slots/slot-N checkouts"]
        Cache --> Private["Private build output per checkout or slot"]
        Cache --> Shared["Bounded local compiler cache"]
    end
```

| Integration point | Responsibility |
| --- | --- |
| [EngineCore](../../crates/engine/src/lib.rs) | Own one manager, background worker and journal on the device. Keep I/O off the UI thread. |
| [Doc host](../../crates/engine/src/doc_host.rs) and [RPC](../../crates/engine/src/rpc.rs) | Use the same resolve-and-acquire operation for queued runs, forks, direct creation and resumed chats. Handle a sleeping checkout even when a follow-up has no worktree spec. |
| [Sessions](../../crates/engine/src/sessions.rs), [terminals](../../crates/engine/src/terminals.rs) and [Project Actions](../../crates/engine/src/project_actions.rs) | Acquire a lease before using files. Hold it through process exit, including detached terminals and background setup. |
| [Repos](../../crates/engine/src/repos.rs) and [titles](../../crates/engine/src/titles.rs) | Validate physical Git identity, track managed branch renames, and implement reversible hibernation separately from explicit deletion. |
| [General settings](../../apps/zgx/ui/screens/settings/general.luau) and [checkout picker](../../apps/zgx/ui/screens/chat/where.luau) | Keep checkout selection separate from storage policy. Show usage, pool slot configuration and live slot status, pin controls, finished-worker sweep, idle slot cache trimming, quarantine reset and recovery in a Storage view. |

## One task, two independent lifetimes

```mermaid
stateDiagram-v2
    [*] --> Active: First run creates or binds a worktree
    Active --> Idle: Last lease released
    Idle --> Active: Resume
    Idle --> Idle: Evict eligible build files
    Idle --> Staged: All chats archived and safety checks pass
    Staged --> Active: Reopen during grace period
    Staged --> Sleeping: Grace ends and checks still pass
    Idle --> Sleeping: Ephemeral worker landed or discarded
    Sleeping --> Restoring: A user needs files
    Restoring --> Active: Verify and rebind
    Restoring --> Review: Path or branch conflict
    Staged --> Review: Unexpected writes or identity change
    Review --> Active: User resolves conflict
```

**Builds.** An idle checkout can lose its disposable cache while keeping all its source files. The next build regenerates missing outputs. Opening the chat still works immediately.

**Checkouts.** Hibernation releases a clean checkout's files while retaining its exact commit, recovery ref (`refs/cielon/sleep/<id>`) and chat bindings. Opening history is read-only. A run, terminal, file open or explicit Restore wakes the checkout first. A pin blocks both automatic actions.

### Local records

The device data directory holds `worktree-storage/registry.sqlite`. The settings row is device-wide. Each task row stores the checkout, chat bindings, allocation and current journal phase together. The registry contains no transcripts or file contents. Filter returned chat metadata by the caller's profile and project access. Any pin or live use from another profile still protects the physical checkout.

| Record | Key facts |
| --- | --- |
| Managed checkout | Stable random ID, local clone identity, canonical common Git directory, expected checkout path and Git directory, current branch, integration ref, saved HEAD, generation, state, last use, pin, ownership evidence, `ephemeral` marker and `pending_hibernate` flag |
| Pool slot | Stable slot ID and 1-based `slot_index` in the `slots` table, profile owner, canonical `.slots/slot-<N>` path, repository and common Git identity, `SlotPhase` (`Available`, `Leased`, `PendingRelease`, `Releasing`, `Quarantined`), active branch/base/task name, deferred release flags, `quarantine_reason`, persistent build `generation`/`allocation`/`disposing`, last use and optimistic `revision` |
| Chat binding | Profile and chat ID → managed ID, archived time and relative working subdirectory. Multiple bindings can point to one checkout. |
| Lease | A shared kernel lock on the task lease file protects live consumers. Its modification time records last use. Kernel locks are released on process exit. The host also checks queues and external use. |
| Cache allocation | Managed ID or sharing scope, Cargo workspace, adapter, validated storage root, generation, last use and measured bytes |
| Operation | An opaque, single-use preview token binds a revision, settings and activity timestamp. Persistent phase, generation, private staging location and recovery ref record the transition. Volume free space before and after completion goes to engine logs |

The current `checkout_id` depends on the device and Git directory. Recompute it after recreation. The stable managed ID survives a branch rename or a changed Git directory. Use the local clone's identity for mutations because separate clones can share a sidebar repository ID.

## Build storage

Keep writable outputs private. For example, two chats building the same Cielon commit can reuse eligible compiler results while each runs and tests its own binaries.

```text
<device data>/worktree-storage/builds/<managed-id>-<generation>/<workspace-path-hash>/
<device data>/worktree-storage/builds/slot-<slot-id>-<generation>/<workspace-path-hash>/
<device data>/worktree-storage/compiler/<profile-and-clone-hash>/cache/
<device data>/worktree-storage/registry.sqlite
<device data>/worktree-storage/<managed-id>.{gate,lease,disposal}
<device data>/worktree-storage/<slot-id>.{gate,lease,disposal}
<device data>/worktree-storage/<common-dir-hash>.pool-lock
<configured worktree root>/<project>/<checkout>/
<configured worktree root>/<project>/.slots/slot-<N>/
<configured worktree root>/<project>/.cielon-sleep-<managed-id>/checkout/
```

1. The Rust adapter (on by default for new managed worktrees, and **always** active for ephemeral Navigator worker worktrees even if global management is disabled) sets `CARGO_BUILD_BUILD_DIR` with the `{workspace-path-hash}` token on eligible managed launches. Route each Cargo workspace to its own disposable directory. Use the [Cargo build directory controls](https://doc.rust-lang.org/cargo/reference/build-cache.html) where supported. Keep deliverables outside the disposable area. Respect existing wrappers, explicit output paths and toolchain constraints. If ownership is unclear, report usage only.
2. Treat the root workspace and `apps/zgx` separately. The [macOS packaging script](../../scripts/package-zgx-macos.sh) supplies its own target directory and writes packages under `target/package-zgx`. Preserve installers and exports. A folder named `target`, `build` or `node_modules` alone never qualifies for deletion.
3. Reuse compiler results by default when a local [sccache](https://github.com/mozilla/sccache/blob/main/docs/Rust.md) installation is present (opt-out via **Share compiler results**) within one trusted profile-and-clone boundary. Whenever Cielon injects `sccache`, it also sets `CARGO_INCREMENTAL=0` so Cargo emits cacheable compilation units instead of bypassing `sccache`. Its supported cache keys decide compatibility. Linking still runs locally. Use the cache's own size controls. Never sweep an active cache server's files or connect developer builds to CI credentials.
4. Discover old worktrees and external builds as **unmanaged**. Any migration of existing outputs requires separate review. Never infer ownership of old files from their location under a Cielon directory.

## Storage policy

Managed build storage, shared compiler caching (when `sccache` is installed) and hibernation are **on by default** and opt-out in Settings. Cache eviction and checkout hibernation remain independently configurable.

| Control | Default policy |
| --- | --- |
| Managed build storage | On by default (opt-out in Settings). 30 GB soft budget per device, including the shared compiler cache once. Show total checkout size separately alongside managed build cache and shared compiler cache. |
| Idle build files | Expire after 24 hours. Under budget or low-space pressure, evict eligible idle allocations in least-recently-used order until below 90% of budget (and free-space shortfall is cleared). |
| Low-space pressure | 5% of volume capacity, capped at 15 GB. Accelerates eligible cache eviction only; never shortens checkout retention. |
| Shared compiler cache | On by default when local `sccache` is installed (opt-out in Settings). Injects `CARGO_INCREMENTAL=0` alongside `RUSTC_WRAPPER`. |
| Hibernation | On by default (opt-out in Settings). For regular managed worktrees, require every bound chat to be archived and the checkout unused for 7 days, measured from the later event. |
| Undo | Stage regular archived checkouts for 24 hours before final removal. Count staged files as occupied until removal succeeds. |
| Branches | Retain local branches for regular managed worktrees. For ephemeral Navigator worktrees and released pool slots, safely prune merged local `cielon/*` branches (`git branch -d`) while retaining `refs/cielon/sleep/<id>` for full Restore. |
| Worktree slot pool | On by default (`poolEnabled = true`, `poolSize = 4`, configurable `1..=16` per repository). Operates independently of global `enabled`, keeps warm slots bounded to `O(MaxConcurrent)`, and falls back to ephemeral worktrees when all slots are busy or quarantined. |

Run a first scan after 45 seconds, then every 30 minutes. Batch policy changes and lease releases for 60 seconds. Sample free space on the build volume during each scan. Under pressure, only accelerate eligible cache eviction. If protected builds alone exceed budget, show the shortfall. A soft budget cannot guarantee free space during concurrent builds.

### Ephemeral Navigator worktrees

Navigator worker tasks run in ephemeral managed worktrees with tighter lifecycle and cleanup rules so parallel fleets do not accumulate multi-gigabyte checkouts:

1. **Always-on build isolation.** Ephemeral Navigator worktrees always route Cargo intermediates via `CARGO_BUILD_BUILD_DIR` (even when global worktree management is toggled off) and set `CARGO_INCREMENTAL=0` when `sccache` is injected.
2. **Stop before hibernate.** When a worker task is landed or discarded, the engine stops the worker runtime first so active sessions and child processes drop their leases before hibernation runs.
3. **Deferred hibernation (`pending_hibernate`).** If a lease is still held at land or discard time (such as an attached terminal or external process), the entry is marked with `pending_hibernate` rather than losing the cleanup intent. Background maintenance and lease-release notifications retry hibernation automatically once the lease is released.
4. **Allowlisted gitignored cache cleanup.** Before running the strict cleanliness check on an ephemeral checkout, the engine cleans only strictly allowlisted gitignored build caches (verified as gitignored, same-volume, non-symlink directories). Any `.env` or secret files, symlinks, unallowlisted ignored files, untracked files, or dirty tracked edits still block hibernation.
5. **Safe merged branch pruning.** After Git removes the ephemeral checkout, Cielon safely prunes merged local `cielon/*` branches with `git branch -d` (never `-D`) while always keeping `refs/cielon/sleep/<id>` intact so full **Restore** and **Recover** remain available.
6. **One-click sweep.** The `WorktreeStorage` RPC exposes `{ action = "sweepEphemeral" }` (paired with `ephemeralSweepCount` and `ephemeralSweepBytes` in `preview`) so users can reclaim clean, finished Navigator worker worktrees on demand from Storage settings.

### Per-repository Worktree Slot Pool

Creating a brand-new worktree path per worker task causes `O(TotalTasks)` disk churn and invalidates path-sensitive incremental caches (Cargo fingerprints, CMake build trees, `node_modules`, bundler caches). The [worktree slot pool](../../crates/engine/src/worktree_storage/pool.rs) bounds warm checkouts per repository to **`O(MaxConcurrent)`** (`poolSize`, default `4`, range `1..=16`) by reusing a fixed set of canonical directories:

```mermaid
stateDiagram-v2
    [*] --> Leased: Provision .slots/slot-N
    Leased --> PendingRelease: Release requested while lease held
    PendingRelease --> Releasing: Lease drops and cleanliness passes
    Leased --> Releasing: Clean release, record virtual sleeping task
    Releasing --> Available: Detach HEAD and prune merged branch
    Available --> Leased: MRU reuse via git checkout -B
    Leased --> Quarantined: Dirty files, .env/secrets or identity mismatch
    PendingRelease --> Quarantined: Dirty files or unexpected ignored files
    Available --> Quarantined: External edits detected before reuse
    Releasing --> Quarantined: Interrupted release found dirty state
    Quarantined --> Available: User cleans files and runs Reset slot
```

1. **Fixed canonical paths.** Slots live at `<configured worktree root>/<project>/.slots/slot-<N>` (`N` in `1..=poolSize`), outside the repository itself. Because the checkout path never changes across sequential tasks, Cargo fingerprints, CMake caches, `node_modules`, `.next`, `.vite`, `.turbo` and other allowlisted disposable caches stay warm across branch switches (`git checkout -B <branch> <base>`). Unmanaged worktree discovery skips `.slots` so slots appear exclusively in the structured `pool.slots` inventory.
2. **MRU warm reuse.** Selection serializes per repository via `<common-dir-hash>.pool-lock` and picks `Available` slots in **most-recently-used** order (`slot-1` on ties). Keeping recent tasks concentrated on the lowest active slots maximizes incremental build hit rates while allowing higher-numbered burst slots to age out and be trimmed.
3. **Persistent per-slot build directory.** Every build inside a slot receives a persistent per-slot `CARGO_BUILD_BUILD_DIR` at `<device data>/worktree-storage/builds/slot-<slot-id>-<generation>/{workspace-path-hash}` plus shared per-repo `sccache` with `CARGO_INCREMENTAL=0` (respecting existing wrappers and Cargo config). The build directory survives task releases until idle or pressure trimming retires it.
4. **Virtual sleeping task rebinding on release.** Before detaching a released slot's HEAD, the engine creates a `Phase::Sleeping` history entry in `tasks` under a distinct virtual path (`<worktrees_root>/<project>/<logical_name>`, disambiguated on collision) backed by a verified Git recovery ref (`refs/cielon/sleep/<entry-id>`). Finished chats rebind to this virtual sleeping task instead of pointing at `.slots/slot-<N>`, so opening or resuming an older chat can never see or overwrite files from a later task reusing the same physical slot; waking it restores the exact saved commit to its own path.
5. **Quarantine safety on dirty files and `.env`/secrets.** Before both release and reuse, `verify_clean_allowing_caches` verifies slot identity, Git registration, a clean index, zero tracked edits, zero untracked files and zero non-allowlisted ignored files while leaving allowlisted disposable caches in place. Any modified file, untracked file, symlink, `.env` or secret file transitions the slot to **`Quarantined`** with `quarantine_reason` recorded — leaving user files untouched. Resetting via `{ action = "resetSlot", id }` succeeds only after the user removes or saves all uncommitted/non-cache files, clearing any remaining allowlisted caches and returning the slot to `Available`.
6. **Deferred release and crash recovery.** If a kernel lease is still held when release is requested (such as an open terminal or running build), the slot enters `PendingRelease` and background maintenance retries automatically once the lease clears. Journaled `Releasing` transitions reconcile cleanly after an engine restart by finishing `git checkout --detach` and merged branch pruning (`git branch -d`, never `-D`).
7. **Idle and pressure cache trimming.** Background maintenance trims `Available` slots idle past `idleHours` (default 24 hours) or whenever build storage exceeds budget or low-space pressure — removing allowlisted in-slot cache directories and atomically retiring the per-slot `CARGO_BUILD_BUILD_DIR` allocation (bumping `generation`) while leaving the clean checkout ready for immediate reuse. Users can also invoke `{ action = "trimPool" }` on demand from Storage settings.
8. **Overflow fallback.** Whenever `poolEnabled` is false or all `poolSize` slots are non-`Available` (`Leased`, `PendingRelease`, `Releasing` or `Quarantined`), `acquire_pool_slot` returns `None` and callers fall back transparently to creating a regular ephemeral worktree so parallel work is never blocked.

### What blocks an action

| Evidence | Automatic cache eviction | Checkout hibernation |
| --- | --- | --- |
| Active or queued work, open terminal, editor, external process, pin, locked worktree or unknown activity | Block | Block (ephemeral land/discard defers via `pending_hibernate`) |
| Edits, untracked files, unmerged commits, `.env`/secrets, symlinks, or unrecognized ignored files | Only independently owned, disposable outputs outside the source tree | Block (ephemeral hibernation cleans only strictly allowlisted gitignored build caches first) |
| Clean, merged, idle checkout with a live chat binding | Eligible by cache policy | Block until all bindings qualify |
| Clean, merged, archived checkout | Eligible by cache policy | Eligible after the retention period |
| Clean, finished ephemeral Navigator checkout | Reclaimed immediately on land/discard or sweep | Eligible immediately on land/discard (or via one-click sweep) |
| Main checkout, external checkout, identity mismatch or missing ownership record | Block | Block |

### Execution and recovery

1. **Reserve.** Every foreground operation acquires a shared lease before resolving its working directory. Cleanup takes an exclusive per-checkout lock and serializes Git mutations per clone. Re-read the generation, activity, pins and identity under the lock. An arriving run cancels a pending plan or waits for an in-progress transition. After restart, reconcile leases with live processes and queued work. On platforms without reliable evidence of external use, require review.
2. **Evict.** Verify the manager-created allocation and filesystem identity, reject symlinks and nested mounts, then atomically rename the inactive generation into a private disposal directory on the same volume. New builds use a fresh generation. The worker can retry disposal without touching the new build. Record measured free-space change separately from estimates.
3. **Stage.** Check [Git status](https://git-scm.com/docs/git-status) including staged, untracked and ignored files. Reject in-progress Git operations, sparse or hidden index state, submodules and unexpected files. Require the exact tip to be reachable from the recorded integration ref. If history is incomplete or the merge is ambiguous, hold for review. Persist intent, create and verify a recovery ref, then move the linked worktree with Git into private same-volume staging. Recheck after the move and before expiry. If external writes cannot be excluded, keep the staged files for review.
4. **Hibernate.** Use ordinary [Git worktree removal](https://git-scm.com/docs/git-worktree) on the verified checkout only. Never call the current `Repos::delete_worktree` helper for this operation. It can force removal, erase a directory on Git failure and force-delete a managed branch. A refusal stops automation. Record the sleeping state and retain `refs/cielon/sleep/<id>` and the restore mapping. For ephemeral Navigator worktrees whose tip is merged, safely prune the local `cielon/*` branch with `git branch -d`.
5. **Wake.** Move a staged checkout back or recreate a sleeping checkout from its unchanged local branch (or from `refs/cielon/sleep/<id>` when an ephemeral branch was pruned) and verify HEAD against the recovery ref. Revalidate the original path, project and relative subdirectory, refresh checkout IDs and watchers, then release the waiting request. If the path is occupied or the branch moved, disappeared unexpectedly or is checked out elsewhere, offer recovery at a new path with a new branch from the saved commit. Never reset a branch, silently use the main checkout or rerun first-creation setup.
6. **Reconcile.** Journal intent before each filesystem change and completion afterward. On restart compare the journal, Git worktree list, refs and both paths. Finish a proven operation once. Preserve both copies and show Review whenever evidence conflicts. An unexpectedly missing folder is a repair case unless a completed hibernation explains it.

## Storage view and validation

The [storage panel](../../apps/zgx/ui/screens/settings/worktree_storage.luau) shows total checkout size alongside managed build cache and shared compiler cache, **Reuse worktree slots** and **Pool size per repo** settings (hidden automatically when talking to an older engine whose settings payload predates `poolEnabled`), a **Worktree pool slots** list with live phase, active branch, checkout/cache sizes, quarantine reason and **Reset slot** controls, plus each checkout's path, branch, related chats, last activity, managed bytes, checkout size and the reason for the next action. Offer **Pin**, **Preview cleanup**, **Clean up finished worker worktrees** (when clean, finished ephemeral worktrees are ready to reclaim), **Trim idle slot caches** (when `Available` pool slots exist), **Clear build cache**, **Hibernate**, **Restore** and **Reset slot** (for `Quarantined` slots). A preview lists exclusions and approximate savings. An apply request carries an opaque plan ID and expected generations. The owning engine rechecks permissions and safety before acting, even if the preview is recent.

1. **Inventory first.** Report only. Test multiple profiles, remote clients, existing worktrees, nested Cargo workspaces and shared disk blocks.
2. **Bound build storage.** Verify default-on cache eviction, `CARGO_BUILD_BUILD_DIR` routing and `CARGO_INCREMENTAL=0` with `sccache`. Test two parallel builds, cache misses, detached terminals, symlink replacement, a pinned checkout and a restart during disposal.
3. **Reversible hibernation and ephemeral sweep.** Extend [worktree-on-run tests](../../crates/engine/tests/worktree_on_run.rs) through archive, stage, land/discard, `pending_hibernate`, allowlisted cache cleaning, merged branch pruning, `sweepEphemeral`, restart and restore. Cover `.env`/ignored secrets, symlinks, a late write, two simultaneous wake requests, a moved branch and a failed Git command. Verify one checkout, the original commit and no repeated setup.
4. **Worktree slot pool.** Verify in [worktree storage unit tests](../../crates/engine/src/worktree_storage/tests.rs) that `.slots/slot-<N>` paths preserve warm caches and persistent `CARGO_BUILD_BUILD_DIR` across MRU reuse, overflow falls back cleanly when `poolSize` slots are busy or quarantined, release rebinds history to a virtual sleeping task with `refs/cielon/sleep/<id>`, dirty/`.env` files quarantine safely until cleaned and reset via `resetSlot`, and idle/pressure/`trimPool` trimming reclaims caches without removing slots.
5. **Keep checkout choice independent.** Storage management and slot pooling default to on, while new-chat worktree creation remains an independent desktop preference. Regular branch pruning remains user-initiated.
