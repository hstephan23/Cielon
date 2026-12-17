# Worktree storage

Use **Settings → General → Worktree storage** on the computer that hosts the repository. **Preview cleanup** shows the build cache, the checkout folders and the reason each action is available or blocked. Opening the preview leaves your files in place. Sizes are estimates. Shared blocks, hard links and filesystem snapshots can make the change in free space different.

## Get started

1. Turn on **Manage new worktrees**. It applies to worktrees that Cielon creates from then on. Existing folders are shown for reference and never adopted automatically.
2. Choose **Branch → Checkout → Worktree** on a new chat. To use a worktree for every new desktop chat, turn on **Settings → General → Git → Create a worktree for each new chat**. Local checkout remains available. Storage preferences do not change which checkout a chat uses.
3. Use **Pin** in the preview to keep a task's checkout and build files. Pin work that needs to stay available to an external editor or tool, especially when the tool closes files between operations.
4. Optionally turn on **Hibernate archived worktrees**. Cache management works independently.

Management and hibernation start off. Turning management off pauses automatic cleanup and new cache routing. You can still restore a sleeping task. Keep the device data directory intact, since it contains the recovery information.

## What uses space

| Storage | Behavior |
| --- | --- |
| Private Cargo intermediates | Each managed checkout has its own directory. Cargo separates workspaces inside that directory. The next build regenerates missing files. |
| Optional compiler cache | **Share compiler results** uses an installed local sccache within one profile and clone. Cielon counts its disk use once. The cache server manages its own files. |
| Source, final binaries, packages and exports | Counted separately from the cache. Build cleanup leaves these files in place. |
| Existing worktrees and local checkouts | Outside automatic management, even when a directory is named `target`, `build` or `node_modules`. |

The **40 GB** device budget is a soft limit on managed build storage. Above the limit, Cielon clears eligible outputs in order of last use until estimated usage reaches 90% of the budget. It also clears idle outputs after **48 hours** and can act earlier when the build volume runs low on space. The low-space threshold is 2% of the volume, capped at 2 GB. In-use, pinned and shared files can keep usage above budget.

The engine checks after startup, every 30 minutes while running and after activity ends. Cleanup pauses when Cielon's engine is stopped. **Clear build cache** lets you request an earlier cleanup for an eligible task. The engine checks activity again before making changes. If a preview expires or the task has changed, refresh it.

## What hibernation does

All chats that use a checkout must be archived. The checkout must also be idle for the retention period, initially **seven days** from the later of archiving and last use. The branch tip must be merged into its recorded base. Modified, untracked or ignored files, including ignored build products and local secrets, prevent hibernation. Other blockers include locks, submodules, incomplete history, queued work and uncertain activity.

Cielon records the exact commit and moves the checkout into private staging on the same volume. **Restore** moves it back during the **24-hour** undo period. Staged files still occupy space. After the grace period Cielon repeats the checks, then asks Git to remove the checkout. The branch, recovery ref and chat history remain.

A follow-up, a terminal, a Project Action or a request for workspace files can restore the checkout. Reading the transcript alone does not require it. Restoration skips first-creation setup. If a branch has moved, is being used elsewhere or the original path is occupied, **Recover a separate copy** creates a new branch and folder from the saved commit. The original binding stays intact for review. Automatic cleanup never deletes branches.

## Compatibility

The first adapter manages Rust builds launched through Cielon on Unix hosts with filesystem identity support and an available `lsof`. An unavailable process check blocks automatic removal. A detached Cielon terminal remains active until its process exits. Outside Cielon, the check can see open files and working directories for the current account. It cannot detect unsaved editor buffers that hold no file open.

Cargo must support the [build directory setting](https://doc.rust-lang.org/cargo/reference/config.html#buildbuild-dir). Existing build-directory overrides and restricted agent launches can keep their usual build locations. Builds started independently of Cielon may also use their own paths. Compiler sharing is optional and requires a version of [sccache](https://github.com/mozilla/sccache) that supports Unix sockets. Existing wrapper or cache configuration can prevent sharing.

See the [engine design](../design/managed-worktrees.md) for ownership checks, restart recovery and the on-disk format.
