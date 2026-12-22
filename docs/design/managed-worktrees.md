# Managed worktrees

[Worktree storage settings](../reference/worktree-storage.md) are enabled by default on the host (opt-out in Settings). Checkout choice remains independent. The [storage manager](../../crates/engine/src/worktree_storage.rs) coordinates [cleanup planning](../../crates/engine/src/worktree_storage/policy.rs) and [Git recovery](../../crates/engine/src/worktree_storage/checkout.rs).

## Decision

Give each parallel task an isolated checkout and let the engine reclaim its build files independently. A task can have several chats. Reading a transcript costs no checkout, and a follow-up should find the same files and branch. A user who picks **Local checkout** keeps the existing behavior and stays outside automatic cleanup.

The engine on the machine that holds the repository is the only writer. A client can ask it to explain a storage decision. A chat message, synced path, branch prefix or repository-supplied configuration cannot grant deletion authority.

## Components

```mermaid
flowchart TB
    UI["Desktop · Storage settings"] -->|Preview, pin, sweep, restore| RPC["Host RPC"]
    Chat["Chat · first run or resume"] -->|Durable command| Doc["Doc host"]
    subgraph Host["Engine on the repository device"]
        RPC --> Manager["Worktree manager"]
        Doc --> Manager
        Activity["Runs, terminals, builds and editors"] -->|Acquire and release leases| Manager
        Scheduler["Idle timer and disk pressure"] -->|Request a plan| Manager
        Manager <-->|Ownership, pins, journal| DB[("Device-local SQLite")]
        Manager -->|Recheck under lock| Policy{"Permitted action?"}
        Policy -->|In use or uncertain| Hold["Keep and explain"]
        Policy -->|Rebuildable output| Cache["Build cache adapter"]
        Policy -->|Archived or finished ephemeral| Git["Git worktree adapter"]
        Git --> Trees["Isolated checkout per task"]
        Git --> Refs["Branch and recovery ref"]
        Cache --> Private["Private build output per checkout"]
        Cache --> Shared["Bounded local compiler cache"]
    end
```

| Integration point | Responsibility |
| --- | --- |
| [EngineCore](../../crates/engine/src/lib.rs) | Own one manager, background worker and journal on the device. Keep I/O off the UI thread. |
| [Doc host](../../crates/engine/src/doc_host.rs) and [RPC](../../crates/engine/src/rpc.rs) | Use the same resolve-and-acquire operation for queued runs, forks, direct creation and resumed chats. Handle a sleeping checkout even when a follow-up has no worktree spec. |
| [Sessions](../../crates/engine/src/sessions.rs), [terminals](../../crates/engine/src/terminals.rs) and [Project Actions](../../crates/engine/src/project_actions.rs) | Acquire a lease before using files. Hold it through process exit, including detached terminals and background setup. |
| [Repos](../../crates/engine/src/repos.rs) and [titles](../../crates/engine/src/titles.rs) | Validate physical Git identity, track managed branch renames, and implement reversible hibernation separately from explicit deletion. |
| [General settings](../../apps/zgx/ui/screens/settings/general.luau) and [checkout picker](../../apps/zgx/ui/screens/chat/where.luau) | Keep checkout selection separate from storage policy. Show usage, pin controls, finished-worker sweep and recovery in a Storage view. |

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
| Chat binding | Profile and chat ID → managed ID, archived time and relative working subdirectory. Multiple bindings can point to one checkout. |
| Lease | A shared kernel lock on the task lease file protects live consumers. Its modification time records last use. Kernel locks are released on process exit. The host also checks queues and external use. |
| Cache allocation | Managed ID or sharing scope, Cargo workspace, adapter, validated storage root, generation, last use and measured bytes |
| Operation | An opaque, single-use preview token binds a revision, settings and activity timestamp. Persistent phase, generation, private staging location and recovery ref record the transition. Volume free space before and after completion goes to engine logs |

The current `checkout_id` depends on the device and Git directory. Recompute it after recreation. The stable managed ID survives a branch rename or a changed Git directory. Use the local clone's identity for mutations because separate clones can share a sidebar repository ID.

## Build storage

Keep writable outputs private. For example, two chats building the same Cielon commit can reuse eligible compiler results while each runs and tests its own binaries.

```text
<device data>/worktree-storage/builds/<managed-id>-<generation>/<workspace-path-hash>/
<device data>/worktree-storage/compiler/<profile-and-clone-hash>/cache/
<device data>/worktree-storage/registry.sqlite
<device data>/worktree-storage/<managed-id>.{gate,lease,disposal}
<configured worktree root>/<project>/<checkout>/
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
| Branches | Retain local branches for regular managed worktrees. For ephemeral Navigator worktrees, safely prune merged local `cielon/*` branches (`git branch -d`) while retaining `refs/cielon/sleep/<id>` for full Restore. |

Run a first scan after 45 seconds, then every 30 minutes. Batch policy changes and lease releases for 60 seconds. Sample free space on the build volume during each scan. Under pressure, only accelerate eligible cache eviction. If protected builds alone exceed budget, show the shortfall. A soft budget cannot guarantee free space during concurrent builds.

### Ephemeral Navigator worktrees

Navigator worker tasks run in ephemeral managed worktrees with tighter lifecycle and cleanup rules so parallel fleets do not accumulate multi-gigabyte checkouts:

1. **Always-on build isolation.** Ephemeral Navigator worktrees always route Cargo intermediates via `CARGO_BUILD_BUILD_DIR` (even when global worktree management is toggled off) and set `CARGO_INCREMENTAL=0` when `sccache` is injected.
2. **Stop before hibernate.** When a worker task is landed or discarded, the engine stops the worker runtime first so active sessions and child processes drop their leases before hibernation runs.
3. **Deferred hibernation (`pending_hibernate`).** If a lease is still held at land or discard time (such as an attached terminal or external process), the entry is marked with `pending_hibernate` rather than losing the cleanup intent. Background maintenance and lease-release notifications retry hibernation automatically once the lease is released.
4. **Allowlisted gitignored cache cleanup.** Before running the strict cleanliness check on an ephemeral checkout, the engine cleans only strictly allowlisted gitignored build caches (verified as gitignored, same-volume, non-symlink directories). Any `.env` or secret files, symlinks, unallowlisted ignored files, untracked files, or dirty tracked edits still block hibernation.
5. **Safe merged branch pruning.** After Git removes the ephemeral checkout, Cielon safely prunes merged local `cielon/*` branches with `git branch -d` (never `-D`) while always keeping `refs/cielon/sleep/<id>` intact so full **Restore** and **Recover** remain available.
6. **One-click sweep.** The `WorktreeStorage` RPC exposes `{ action = "sweepEphemeral" }` (paired with `ephemeralSweepCount` and `ephemeralSweepBytes` in `preview`) so users can reclaim clean, finished Navigator worker worktrees on demand from Storage settings.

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

The [storage panel](../../apps/zgx/ui/screens/settings/worktree_storage.luau) shows total checkout size alongside managed build cache and shared compiler cache, plus each checkout's path, branch, related chats, last activity, managed bytes, checkout size and the reason for the next action. Offer **Pin**, **Preview cleanup**, **Clean up finished worker worktrees** (when clean, finished ephemeral worktrees are ready to reclaim), **Clear build cache**, **Hibernate** and **Restore**. A preview lists exclusions and approximate savings. An apply request carries an opaque plan ID and expected generations. The owning engine rechecks permissions and safety before acting, even if the preview is recent.

1. **Inventory first.** Report only. Test multiple profiles, remote clients, existing worktrees, nested Cargo workspaces and shared disk blocks.
2. **Bound build storage.** Verify default-on cache eviction, `CARGO_BUILD_BUILD_DIR` routing and `CARGO_INCREMENTAL=0` with `sccache`. Test two parallel builds, cache misses, detached terminals, symlink replacement, a pinned checkout and a restart during disposal.
3. **Reversible hibernation and ephemeral sweep.** Extend [worktree-on-run tests](../../crates/engine/tests/worktree_on_run.rs) through archive, stage, land/discard, `pending_hibernate`, allowlisted cache cleaning, merged branch pruning, `sweepEphemeral`, restart and restore. Cover `.env`/ignored secrets, symlinks, a late write, two simultaneous wake requests, a moved branch and a failed Git command. Verify one checkout, the original commit and no repeated setup.
4. **Keep checkout choice independent.** Storage management defaults to on, while new-chat worktree creation remains an independent desktop preference. Regular branch pruning remains user-initiated.
