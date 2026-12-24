# Navigators & Fleets

Give a **Navigator** a goal and it coordinates a **Fleet** of [AI coding agents](agents.md) to get it done. It inspects your repository, splits the work into tasks, and dispatches workers on your devices or in Cloud sandboxes. Follow each worker on the **Mission Board**, approve tool requests, and see what changed before Cielon merges the verified work.

---

## Overview & core concepts

You can use **any connected Cielon harness and model**, including Claude Code, Codex, Antigravity, OpenCode, Pi, and ACP agents. Cielon reuses your existing sign-ins, API keys, and subscriptions.

Every worker has its own chat. You can open it from the Mission Board to inspect its progress or answer a question. Cielon sets `disable_native_subagents` on Navigator turns to keep that work visible.

### Navigator vs. standard Chat

| Aspect | Standard Chat | Navigator |
| --- | --- | --- |
| **Primary role** | Interactive coding session with one agent at a time | Autonomous orchestrator managing a multi-agent Fleet |
| **Execution boundary** | Edits workspace directly (bounded by Access & Sandbox) | Read-only while planning or delegating; unlocks direct writes only when quiescent *(or strictly read-only)* |
| **Task tracking** | Free-form transcript & optional agent todos | Engine-owned **Mission Board** synced to Desktop, Mobile, and CLI |
| **Parallelism & Git** | One checkout per chat unless you manually create worktrees | Adaptive worktree isolation, engine-owned `mission_land`, and automatic reversible worktree hibernation |
| **Companion Panel** | Files / Git / Terminals / Browser | Opens the **Mission Board** tab alongside Files, Git, Terminals, and Browser |

### Core vocabulary

| Term | Meaning in Cielon |
| --- | --- |
| **Navigator** | A dedicated session kind (`ChatKind::Navigator`) with its own circular avatar, sidebar worker rollup, and Mission Board that coordinates work across a Fleet. |
| **Fleet** | A reusable preset mapping roles (*Implementer*, *Reviewer*, *Scout*, *Tester*, *Integrator*, or custom roles) to ordered harness/model/reasoning failover chains, isolation hints, and local or Cloud targets. |
| **Mission Board** | Engine-owned structured state (`MissionBoard`) tracking the goal, current wave, task dependencies, linked worker/reviewer chats, worktrees/branches, diff stats, review verdicts, and landing status. |
| **Wave** | One round of dispatched tasks (for example, initial parallel fan-out, independent review pass, or fix iteration). Workers stay alive in their worktrees across waves so follow-up feedback keeps context. |
| **Land** | Engine-owned Git merge, squash, or remote/Cloud `git bundle` integration (`mission_land`) of verified worker work back into your target checkout, followed by immediate reversible worktree hibernation. |

### Execution boundary (`whenQuiescent` vs. `readOnly`)

You control when a Navigator is allowed to touch the target checkout directly in **Settings → Navigator → Guardrails & Landing → Navigator write access**:

- **Writable when quiescent (`whenQuiescent`, default):** The Navigator stays strictly read-only while planning or while any worker or unlanded task is active — it reads files, searches code, and inspects diffs while delegating all edits and mutating builds/tests to workers. Once all mission tasks are landed on the target branch (or the mission is marked completed) with zero active workers and no guardrail pause, direct write access unlocks automatically on the next turn (bounded by the chat's live **Access** pill) for quick final verification checks, tiny 1-file touch-ups, or git commit and push. Any new feature, redesign, or multi-file follow-up starts a new `mission_plan` wave and delegates in parallel via `create_chats`, automatically re-engaging read-only delegation protection while workers run.
- **Always read-only (`readOnly`):** The Navigator never edits files directly, even after all mission tasks are landed. Every edit and mutating command is delegated to Fleet workers.

> [!NOTE]
> Because authoritative mission state lives in the engine-owned Mission Board rather than prompt history alone, you can switch a Navigator's underlying harness or model mid-thread (`⌘/` or `Ctrl+/`) without losing track of open tasks, worktrees, or review verdicts.

---

## Starting a Navigator

On the desktop **Ribbon Horizon** New Chat screen, switch the glass capsule above the floating composer from **Chat** to **Navigator**. Selecting **Navigator** reveals dedicated controls directly beneath the composer:

1. **Fleet Preset:** Pick a built-in fleet (**Auto Fleet**, **Cross-Review Fleet**, **Cloud Parallel Fleet**) or any custom fleet, or click **Configure** to jump straight into the inline Fleet Editor.
2. **Threads:** Leave on **Threads: Auto** (inherits the fleet/global concurrency cap) or override for this mission (`2`, `4`, `6`, `8`, or `12` concurrent threads).
3. **Worker Access ceiling:** Decouples worker permissions from the Navigator's own read-only delegation phase:
   - **Fleet default** — Follows the selected Fleet Preset and global Navigator setting.
   - **Match Navigator** *(default)* — Workers follow the Navigator chat's live **Access** pill dynamically.
   - **Supervised** — Workers ask before commands and file changes.
   - **Auto-accept edits** — Workers apply file edits and ask before commands/other actions.
   - **Auto** — Uses the worker harness's built-in auto-review mode where supported.
   - **Full access** — Workers execute without tool confirmation prompts.
4. **Reviewer gate (`Reviewer: Off` / `Reviewer: On`):** Overrides whether this Navigator requires an independent read-only Reviewer verdict on each worker's exact `HEAD` commit before landing.
5. **Navigator Icon (`Icon: Random`):** Defaults to **Random**, deterministically assigning one of Cielon's **16 bundled Navigator portraits** (`navigator_agents/`) per chat ID, or lets you pin any favorite portrait. You can also change a Navigator's portrait live at any time by clicking its avatar in the Mission Board header.

> [!IMPORTANT]
> Read-only worker roles (`scout` and `reviewer`) are always clamped to a read-only sandbox by the engine — even when **Worker Access** is set to **Auto-accept edits**, **Auto**, or **Full access**.

---

## Mission Control in Cielon Horizon

Choose **Cielon Horizon** in **Settings → Templates**, then open **Mission Control** from the sidebar or search for it with **⌘K** on Mac or **Ctrl+K** on Windows. Mission Control uses your existing sessions. Choose **New Navigator** to start your first mission.

- Swipe horizontally, drag the cards, or use the arrow keys to browse your Navigators. Open **All Navigators** to see the gallery.
- Select a request under **Needs your attention** to review it in the chat that asked. Opening the request leaves the decision to you.
- Open a Navigator and drag the orbit to move its chats around the captain. Click a chat once to inspect it or double-click to open it. Up to eight live tasks can appear on the orbit. The task list keeps the rest accessible.
- Search for **Design Mode** in the command palette to change the accent, sky, and dock shortcuts. The Home button on the dock returns to Mission Control.
- In a regular chat, choose **Promote chat to Navigator** from the command palette to start a Navigator draft with a link to the original conversation. Review the draft before sending.

## Built-in & custom Fleet Presets

All three built-in presets enable cross-harness review. The Reviewer gate determines whether a verdict is required before landing.

| Fleet and preset ID | Target and gate | Default role routing |
| --- | --- | --- |
| **Auto Fleet** (default) `auto-crew` | Local (`sameHost`), Reviewer optional | Picks connected harnesses with available capacity. The Implementer uses `auto` isolation. The Scout, Reviewer, and Integrator use `shared`. |
| **Cross-Review Fleet** `cross-review` | Local (`sameHost`), **Reviewer required** | Implementer (`auto`) prefers Codex → Claude Code. Reviewer (`shared`) prefers Claude Code → Antigravity → Codex. Scout (`shared`) prefers Antigravity → Claude Code. |
| **Cloud Parallel Fleet** `cloud-parallel` | Cloud (`cloud`), Reviewer optional | The Implementer and Tester use isolated Cloud sandboxes and return verified Git bundles. The Reviewer stays local (`shared`). |

### Customizing & building Fleets

Open **Settings → Navigator → Fleet & Presets** (or click **Configure fleet** from the New Chat bar or Mission Board header):

- **Customize built-in fleets:** Click **Configure** on **Auto Fleet**, **Cross-Review Fleet**, or **Cloud Parallel Fleet** to adjust their defaults in place (marked **Customized**; click **Reset** any time to restore factory defaults).
- **Duplicate or create custom fleets:** Click **Duplicate** on any existing fleet to clone it under a new name, or use **+ New Custom Fleet** to start from a clean template pre-populated with `implementer`, `scout`, and `reviewer` roles.
- **Inside the inline Fleet Editor:**
  - **Identity & Fleet Defaults:** Set description, **Default Execution Target** (`Local host`, `Cloud`, or pinned device), **Fleet Max Threads** (`Inherit global` or `1–12`), **Max Delegation Depth** (`Inherit global` or `1–3`), **Worker Access**, **Require Reviewer gate**, and **Cross-harness review**.
  - **Allowed Harnesses (Fleet Pool):** Keep **All connected (Auto)** for dynamic headroom balancing, or toggle specific harnesses to restrict automatic routing. When both allow and deny lists are configured, `denyHarnesses` takes priority over `allowHarnesses`.
  - **Subagent Roles & Threads:** For each standard role (`implementer`, `scout`, `reviewer`, `tester`, `integrator`) or any custom role (such as `docs`, `security`, or `benchmark`), toggle **Enabled**, set a per-role **Max Threads** cap, pick a default isolation mode (**Auto**, **Shared checkout**, **Isolated worktree**, **Cloud sandbox**), optionally override **Worker Access**, and build an ordered **#1 Primary / #2 Fallback** failover chain specifying harness, model, reasoning effort, and execution target.

---

## Mission Board, watchdogs & live oversight

When you open a Navigator chat, its **Mission Board** appears in the right Companion Panel (toggle with `⌘R` / `Ctrl+R`, alongside Files, Git, Terminals, and Browser — see [Workspace & Shortcuts](workspace.md#companion-panel)).

### Mission Board controls

- **Header strip:** Displays the clickable Navigator portrait, current wave (`Mission · Wave N`), active Fleet Preset with a **Configure fleet** shortcut, a clickable **Worker Access** badge to adjust the live policy for this chat, write-phase indicator (**Direct write unlocked** when quiescent, or **Always read-only**), thread cap, **Reviewer gate** badge, and mission goal.
- **Pinned priority slot (Needs You):** Any worker tool approval (**Allow once** / **Deny**), worker question (**Open worker to answer** in a side Lane), or **Guardrail pause** (**Continue (+extend)** / **Stop**) pins directly to the top of the Mission Board so you never have to hunt across tabs.
- **Task cards:** Each task shows its live status (`Planned`, `Running`, `Needs approval`, `Question`, `Reviewing`, `Fix wave`, `Landing`, `Landed`, `Failed`, `Discarded`), role, harness and model, branch or isolation mode (`shared`, `worktree`, `Cloud`, `remote`, `hibernated`), diff stats (`+N -M`), dependency hints (`Waiting on: ...`), Reviewer verdict badge (`Reviewer approved` / `Changes requested`), and error details. Quick actions let you **Inspect** the worker in a side Lane, trigger **Land** on isolated tasks, **Restore worktree** on hibernated tasks, or **Cancel** a task.
- **Footer & 1-click Live Studio Split:** Shows cumulative fleet API cost (rolled up across the Navigator and all child workers; see [Cloud & API Usage](cloud-and-usage.md)), active/total task counts, and **Open fleet in Split**. Clicking **Open fleet in Split** arranges the Navigator and active workers into Cielon's split workspace (`columns` for 2 chats, `studio` for 3, `grid` for 4+) on demand — Cielon never auto-hijacks your window layout.

### Parallel waves, pipelined wakes & anomaly watchdogs

Navigators decompose non-trivial work upfront into disjoint tasks and dispatch the full independent wave in a single `create_chats` call rather than spawning workers one by one. If a wave contains more tasks than **Max concurrent workers**, excess tasks queue automatically in the engine and launch as active slots free up. Independent tasks default to `wake: "each"` so finished workers are verified, reviewed, and landed as soon as they settle — freeing slots and advancing downstream work without waiting on the slowest straggler — while `wake: "all"` is reserved for all-or-nothing synthesis steps.

After dispatching workers, the Navigator ends its turn and sleeps with **zero idle token burn**. The engine wakes the Navigator with a compact `<mission-board>` snapshot whenever a worker finishes, asks a technical question, or triggers a deterministic anomaly watchdog:

| Anomaly watchdog | Detection signal | Navigator recovery |
| --- | --- | --- |
| **Rate-limit / quota / auth failure** | Worker fails with 429, quota, usage-limit, or credit-exhausted error | Navigator fails the task over to the next healthy harness in the Fleet's failover chain, reusing the same worktree (`reuse_worktree_of`). |
| **Stall / silence watchdog** | Running worker shows zero progress for **Stall watchdog timeout** (default **5 minutes**; excludes workers running active background test/build commands or awaiting user input) | Navigator inspects recent output via `read_chat`, steers the worker at the next step boundary, or cancels and reassigns. |
| **Tool-error loop** | Consecutive tool failures hit the engine threshold (default `4`, range `2–12`) | Navigator wakes to diagnose the root cause, refine instructions, or escalate to you. |
| **Context pressure** | Worker hits context window limits before settling | Navigator hands off to a fresh worker reusing the same worktree with a concise summary. |

---

## Adaptive worktree isolation, landing & cleanup

### How `isolation: "auto"` works

When a Navigator dispatches workers without forcing a specific mode, `isolation: "auto"` avoids unnecessary worktree overhead while keeping parallel edits conflict-free:

| Worker role & concurrency | `isolation: "auto"` behavior |
| --- | --- |
| **`scout` or `reviewer`** | Runs on the **shared** checkout in a strictly read-only sandbox (zero worktree overhead). To review an isolated worker's unlanded branch, Navigator passes `reuse_worktree_of` to inspect that worker's worktree read-only. |
| **Single active writer on host** | Runs in the target checkout directly (preserving warm build caches and local context) unless `isolation: "worktree"` is requested or **Settings → General → Git → Create a worktree for each new chat** is enabled. |
| **2+ concurrent writers on host** | Engine automatically allocates an isolated Cielon managed Git worktree per concurrent writer based on clean `HEAD`, keeping uncommitted local edits untouched. |
| **Remote device or Cloud worker** | Provisions on the remote host or Cloud sandbox (`isolation: "cloud"` / `"remote"`) and records `base_commit` and `target_device_id` on the task. |

### Engine-owned landing (`mission_land`)

Landing is executed deterministically by the Cielon engine under a host Git lock rather than by ad-hoc shell commands from the Navigator:

1. **Pre-land verification & warm worker reuse:** On isolated worktrees, the engine commits any unstaged worker edits onto the task branch if needed. Whenever a Reviewer pass runs (always when the **Reviewer gate** is enabled, or selectively for high-risk/cross-cutting tasks when optional), the Reviewer audits the worker's unlanded worktree/branch (`reuse_worktree_of`) *before* `mission_land` so requested fixes can be sent directly to the same warm worker and worktree via `send_message` without cold respawns or redundant rebuilds. When the **Reviewer gate** is enabled, `mission_land` requires an `approved` Reviewer verdict matching the worker's exact `HEAD` commit SHA — stale approvals from older commits are automatically rejected.
2. **Remote & Cloud transfer:** For workers on another device or a Cloud sandbox, the host engine requests an exported `git bundle` over peer relay, imports it into a temporary local ref (`refs/cielon/nav-import/<task-id>`), and runs the exact same host landing pipeline.
3. **Landing commit style:** Configured in **Settings → Navigator → Guardrails & Landing → Git landing commit style**:
   - **Merge commit (`merge`, default):** Preserves the worker branch's commit history.
   - **Squash per task (`squash`):** Integrates the worker's changes as a single clean commit.
   - *(Single-writer tasks that edited the target checkout in place verify any required Reviewer verdict against `HEAD` and mark the task `Landed` directly.)*
4. **Conflict detection & Integrator fallback:** If a merge conflicts, the engine aborts cleanly (`git merge --abort`) so your target checkout is never left dirty, marks the task `FixRequested`, and returns the conflicting files and details. The Navigator then spawns a short-lived **Integrator** worker scoped to resolving those conflicts and re-running verification tests before calling `mission_land` again.

### Immediate reversible worktree hibernation

Standard archived chats wait 7 days before worktree hibernation (see [Managed Worktree Storage](../reference/worktree-storage.md)). Navigator worker worktrees use an ephemeral hibernation path as soon as a task is **Landed** or explicitly **Discarded** (`mission_discard`):

- Provided no active terminal/run lease or manual **Pin** holds the checkout, the engine writes a Git recovery ref (`refs/cielon/sleep/<managed-id>`) pointing to the worktree's exact `HEAD`, verifies the ref, and removes the working directory immediately to keep disk usage lean.
- Need to inspect or continue work from a hibernated task? Click **Restore worktree** on the task card in the Mission Board to reconstruct the checkout on demand from its saved ref.

---

## Guardrails, delegation depth & human-only approvals

### Engine-enforced soft-pause guardrails

Configure global defaults in **Settings → Navigator → Guardrails & Landing** (with per-fleet and per-chat overrides where supported):

| Setting | Default | Range / options | Behavior when hit |
| --- | --- | --- | --- |
| **Max concurrent workers** | `4` | `1–12` (`2`, `4`, `6`, `8`, `12` in dropdown) | Caps simultaneous active workers across the Navigator tree; excess tasks in a `create_chats` batch queue automatically in the engine and launch as slots free up. |
| **Max fix waves per task** | `3` | `2`, `3`, `5`, `8` waves | Blocks further retry attempts on the same task and pauses for confirmation. |
| **Max delegation depth** | `1` | `1` (flat star) · `2` (sub-Navigators) · `3` (deep nested) | Depth `1` keeps a flat fleet. Depth `2–3` allows workers created with `sub_navigator: true` to spawn their own sub-workers — **sharing the root concurrency cap, USD budget, and Stop cascade**. |
| **Stall watchdog timeout** | `5 minutes` | `2`, `5`, `10`, `15` minutes (`60–3600s`) | Wakes Navigator when a running worker shows no progress (excluding active background builds/tests). |
| **Soft mission budget (USD)** | `Off` | Optional USD amount (e.g. `5.00`) | Sums live API usage across Navigator + all descendant workers; pauses *new* dispatches without killing running workers. |
| **Navigator write access** | `Writable when quiescent` | `whenQuiescent` \| `readOnly` | Controls whether direct writes unlock once all tasks are landed and zero workers are active. |
| **Git landing commit style** | `Merge commit` | `merge` \| `squash` | Controls how `mission_land` integrates verified worker branches. |

When any guardrail triggers, the Mission Board transitions to `PausedGuardrail` without discarding any work. Click **Continue (+extend)** on the Mission Board (or run `cielon navigator continue`) to extend limits and resume, or click **Stop**.

### Split-triage permissions & human-only approvals

Cielon enforces a strict trust boundary between orchestration and execution permissions:

| Event | Handled by | Rule |
| --- | --- | --- |
| **Worker technical / spec question** | **Navigator** | Navigator answers via `respond_to_input` grounded in repo and mission context (after a short grace window if you do not answer first). |
| **Genuine product / UX ambiguity** | **You** | Navigator escalates to you with clear options and pauses dependent tasks. |
| **Worker tool / command / sandbox approval** | **You ONLY** | **Navigator can never self-approve a worker's permission prompt.** Approval cards bubble immediately to the pinned **Needs approval** card on the Mission Board, sidebar badge, and mobile notifications. |
| **Stop / Cancel on Navigator** | **Engine cascade** | Interrupts the Navigator and the entire active worker descendant tree across local, remote, and Cloud devices. |

---

## CLI & Navigator tools reference

### `cielon navigator` CLI

Drive Navigators from scripts, SSH terminals, or `cielon headless` (see [CLI, MCP & Headless](cli-and-mcp.md) for daemon setup):

```sh
# Start a new Navigator mission
cielon navigator start \
  --fleet cross-review \
  --worker-access auto-accept-edits \
  --reviewer \
  "Refactor token refresh and test it"

# Check live Mission Board progress
cielon navigator status <chat_id> \
  --json

# Inspect the Fleet and rate limits
cielon navigator fleet --chat <chat_id> \
  --json

# Resume with extended limits
cielon navigator continue <chat_id> \
  --extra-retries 2 \
  --extra-budget 2.00 \
  --note "Fix the integration test"

# Stop the Navigator and its workers
cielon navigator stop <chat_id>
```

| Subcommand | Flags & arguments |
| --- | --- |
| `cielon navigator start` | `[--project <id>] [--cwd <dir>] [--fleet <preset>] [--worker-access <supervised\|auto-accept-edits\|auto\|full-access>] [--reviewer] [--harness <id>] [--model <id>] [--json] <goal>` *(legacy `--crew` alias supported)* |
| `cielon navigator status` | `<chat> [--json]` |
| `cielon navigator continue` | `<chat> [--extra-retries <n>] [--extra-budget <usd>] [--note <text>]` |
| `cielon navigator stop` | `<chat>` |
| `cielon navigator fleet` | `[--chat <id>] [--json]` *(legacy `crew` alias supported)* |

### Navigator `cielon tool` / MCP tools

Inside a Navigator session, the orchestrating agent manages its Fleet and Mission Board through Cielon's built-in tools (invoked via MCP or fast-path `cielon tool call`):

| Tool | Key parameters | Purpose |
| --- | --- | --- |
| `list_crew` | *(none)* | Returns the active Fleet Preset, role failover preferences, connected harnesses with live rate-limit headroom, Cloud availability, and active guardrail limits. |
| `mission_plan` | `goal`, `tasks[]` (`id`, `title`, `role?`, `dependsOn?`, `isolation?`, `maxAttempts?`), `wave?` | Creates or updates the structured Mission Board idempotently by task `id`, preserving existing worker links, worktrees, commits, and review records. |
| `mission_update` | `task_id`, `status?`, `worker_chat_id?`, `reviewer_chat_id?`, `branch?`, `worktree_path?`, `head_commit?`, `summary?`, `last_error?`, `review?` (`reviewer_chat_id`, `harness`, `commit_sha`, `verdict`, `summary?`) | Updates task state, metadata, errors, or Reviewer verdict (`approved` / `changesRequested`). |
| `mission_land` | `task_id`, `commit_message?` | Engine-owned merge/squash or remote/Cloud bundle landing with Reviewer SHA verification, conflict reporting, and automatic reversible worktree hibernation. |
| `mission_discard` | `task_id`, `reason?` | Interrupts the task's worker if running, marks the task cancelled, and immediately hibernates its worktree with a Git recovery ref. |
| `mission_complete` | `summary` | Marks the active Mission Board completed with a final summary of landed commits, verification checks, and follow-ups. |

#### Navigator fields on `create_chat` & `create_chats`

When dispatching workers via `create_chat` or parallel `create_chats`, Navigators use these Navigator-specific parameters alongside standard `harness`, `model`, `reasoning`, `access`, `cloud`, `device`, `prompt`, `wake`, and `wait` (excess tasks in `create_chats` queue automatically past `MaxConcurrent`, and independent waves default to `wake: "each"` for pipelined verification/landing instead of `wake: "all"` barriers):

| Field | Values / type | Purpose |
| --- | --- | --- |
| `task_id` | `string` | Automatically binds the spawned worker (or Reviewer) to the matching Mission Board task. |
| `role` | `implementer \| reviewer \| scout \| tester \| integrator \| custom` | Selects the Fleet role's failover chain, concurrency cap, and isolation defaults (`scout` and `reviewer` clamp to read-only sandbox). |
| `isolation` | `auto \| shared \| worktree \| cloud \| remote` | Controls workspace provisioning (`auto` shares for read-only/single writer and allocates managed worktrees for 2+ concurrent writers). |
| `reuse_worktree_of` | `string` | Reuses another Mission Board task's worktree path and branch — ideal for pre-land Reviewers (keeping the implementer warm for `send_message` fixes), Integrators, or rate-limit failover workers. |
| `sub_navigator` | `boolean` *(default `false`)* | Spawns the worker as a nested sub-Navigator when `max_depth >= 2` is enabled in Navigator settings. |

> [!TIP]
> For the full protocol schema, CRDT persistence model, and multi-phase architecture notes, see the [Navigator Design Specification](../design/navigator.md).
