# Worktree storage

Use **Settings → General → Worktree storage** on the computer that hosts the repository. **Preview cleanup** shows managed build cache, shared compiler cache, total checkout size, each checkout folder and the reason each action is available or blocked. Opening the preview leaves your files in place. Sizes are estimates. Shared blocks, hard links and filesystem snapshots can make the change in free space different.

## Get started

Managed build storage, shared compiler caching (when `sccache` is installed) and hibernation are **on by default** and opt-out in Settings.

1. **Manage new worktrees** applies to worktrees that Cielon creates going forward. Existing folders created before management are shown for reference and never adopted automatically.
2. Choose **Branch → Checkout → Worktree** on a new chat. To use a worktree for every new desktop chat, turn on **Settings → General → Git → Create a worktree for each new chat**. Local checkout remains available. Storage preferences do not change which checkout a chat uses.
3. Use **Pin** in the preview to keep a task's checkout and build files. Pin work that needs to stay available to an external editor or tool, especially when the tool closes files between operations.
4. Use **Clean up finished worker worktrees** in the preview whenever clean, finished Navigator worker worktrees are ready to reclaim in one click.
5. Turn off **Hibernate archived worktrees** or **Share compiler results** independently if you prefer to adjust only part of the policy.

Turning management off pauses automatic cleanup and new cache routing for regular worktrees (ephemeral Navigator worker worktrees still isolate Cargo intermediates and keep recovery refs). You can still restore a sleeping task. Keep the device data directory intact, since it contains the recovery information.

## What uses space

| Storage | Behavior |
| --- | --- |
| Private Cargo intermediates | Each managed checkout (and every ephemeral Navigator worktree) has its own directory via `CARGO_BUILD_BUILD_DIR`. Cargo separates workspaces inside that directory. The next build regenerates missing files. |
| Shared compiler cache | **Share compiler results** is on by default when a local `sccache` is installed, scoped to one profile and clone. When Cielon injects `sccache`, it also sets `CARGO_INCREMENTAL=0` so Rust compilation units can hit the shared cache. Cielon counts its disk use once. The cache server manages its own files. |
| Source, final binaries, packages and exports | Counted separately as total checkout size in **Disk usage**. Build cleanup leaves these files in place. |
| Existing worktrees and local checkouts | Outside automatic management, even when a directory is named `target`, `build` or `node_modules`. |

The **30 GB** device budget is a soft limit on managed build storage. Above the limit, Cielon clears eligible outputs in order of last use until estimated usage reaches 90% of the budget. It also clears idle outputs after **24 hours** and can act earlier when the build volume runs low on space. The low-space threshold is **5%** of the volume, capped at **15 GB**. In-use, pinned and shared files can keep usage above budget.

The engine checks after startup, every 30 minutes while running and after activity ends. Cleanup pauses when Cielon's engine is stopped. **Clear build cache** lets you request an earlier cleanup for an eligible task. The engine checks activity again before making changes. If a preview expires or the task has changed, refresh it.

## What hibernation does

**Regular archived worktrees.** All chats that use a checkout must be archived. The checkout must also be idle for the retention period, by default **seven days** from the later of archiving and last use. The branch tip must be merged into its recorded base. Modified, untracked or ignored files, including ignored build products and local secrets, prevent hibernation. Other blockers include locks, submodules, incomplete history, queued work and uncertain activity.

Cielon records the exact commit in a recovery ref (`refs/cielon/sleep/<id>`) and moves the checkout into private staging on the same volume. **Restore** moves it back during the **24-hour** undo period. Staged files still occupy space. After the grace period Cielon repeats the checks, then asks Git to remove the checkout. The branch, recovery ref and chat history remain.

**Ephemeral Navigator worker worktrees.** When a Navigator worker task is landed or discarded, Cielon stops the worker runtime first so leases are released, then hibernates the checkout immediately. If a lease is still held (for example, an open terminal), hibernation is deferred (`pending_hibernate`) and retried automatically once the lease clears. Before verifying cleanliness, Cielon removes only strictly allowlisted gitignored build caches — `.env` files, secrets, symlinks, unallowlisted ignored files, untracked files and dirty edits still block hibernation. Once removed, merged local `cielon/*` branches are safely pruned with `git branch -d`, while `refs/cielon/sleep/<id>` stays intact for full **Restore**.

**One-click sweep.** When **Preview cleanup** finds clean, finished Navigator worker worktrees ready to reclaim, **Clean up finished worker worktrees** shows the count and estimated space and reclaims them in one click, reporting how many worktrees were cleaned and how much space was freed.

A follow-up, a terminal, a Project Action or a request for workspace files can restore a sleeping checkout. Reading the transcript alone does not require it. Restoration skips first-creation setup. If a branch has moved, is being used elsewhere or the original path is occupied, **Recover a separate copy** creates a new branch and folder from the saved commit. The original binding stays intact for review. Automatic cleanup never force-deletes branches: regular worktree branches are always kept, and ephemeral Navigator worker branches are pruned only with `git branch -d` after merge while retaining `refs/cielon/sleep/<id>`.

## Compatibility

The first adapter manages Rust builds launched through Cielon on Unix hosts with filesystem identity support and an available `lsof`. An unavailable process check blocks automatic removal. A detached Cielon terminal remains active until its process exits. Outside Cielon, the check can see open files and working directories for the current account. It cannot detect unsaved editor buffers that hold no file open.

Cargo must support the [build directory setting](https://doc.rust-lang.org/cargo/reference/config.html#buildbuild-dir). Existing build-directory overrides and restricted agent launches can keep their usual build locations. Builds started independently of Cielon may also use their own paths. Compiler sharing is enabled by default when a version of [sccache](https://github.com/mozilla/sccache) that supports Unix sockets is installed; Cielon sets `CARGO_INCREMENTAL=0` whenever it injects `sccache`. Existing wrapper or cache configuration takes priority and prevents sharing.

See the [engine design](../design/managed-worktrees.md) for ownership checks, restart recovery and the on-disk format.
