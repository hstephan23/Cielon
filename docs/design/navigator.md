# Cielon Navigator — Design Specification

> Synthesized from our interactive design session on 2026-12-21, grounded in Cielon's existing architecture ([ARCHITECTURE.md](../../ARCHITECTURE.md), [delegation.md](../delegation.md), [managed-worktrees.md](./managed-worktrees.md), and [2026-12-20-cielon-visual-and-feature-ideas.md](../plans/2026-12-20-cielon-visual-and-feature-ideas.md)).

## 1. Concept & Vocabulary

**Navigator** is a dedicated session-level chat kind in Cielon where you hand over a goal and an orchestrating agent autonomously investigates, plans, routes work across a **Crew** of worker chats (spanning Cielon's 12+ harnesses, local devices, and Cloud sandboxes), oversees execution, verifies and optionally cross-harness reviews diffs, lands verified code into your target checkout, and cleans up isolated worktrees automatically.

| Term | Meaning in Cielon |
| --- | --- |
| **Navigator** | A dedicated chat kind (distinct sidebar glyph, New Chat option, and default Companion Panel) that coordinates work without editing code directly. |
| **Crew** | A reusable preset (or zero-config dynamic pool) mapping roles such as *Implementer*, *Reviewer*, *Scout*, and *Tester* to preferred harnesses, models, reasoning effort, and local/Cloud targets. |
| **Mission Board** | First-class, engine-owned structured task state synced with the Navigator chat — tracking tasks, dependencies, linked worker chats, worktrees/branches, review verdicts, landing state, and retries. |
| **Wave** | One round of dispatched worker tasks (e.g., initial fan-out, review pass, or fix iteration). Workers stay alive in their worktrees across waves so follow-up feedback retains context. |
| **Land** | Engine-owned merge/cherry-pick/patch-bundle integration of verified worker work back into the target checkout/branch (falling back to a short-lived *Integrator* worker on git conflicts), followed by immediate reversible worktree hibernation. |

---

## 2. Locked Design Decisions

| Axis | Decision |
| --- | --- |
| **Archetype & entry** | Dedicated **Navigator** chat kind chosen at New Chat (own sidebar badge, header, and default Companion Panel layout — separate from standard coding chats). |
| **Underlying runtime** | Runs as a role/overlay on **any existing Cielon harness + model** (Claude Code, Codex, Antigravity, Pi, OpenCode, ACP, etc.) — reusing existing OAuth/subscriptions, `system_instructions`, `disable_native_subagents`, and MCP/CLI hooks with zero new auth. |
| **Execution boundary** | **Read & verify locally, delegate all writes.** Navigator can read files, search code, and inspect git status/diffs, but never edits code directly. Enforced via `system_instructions` + per-harness read-only / disallowed-write constraints. |
| **Autonomy cadence** | **Autonomous from message 1.** Immediately inspects, dispatches workers, iterates, and only interrupts the user for hard tool/command approvals or genuine product ambiguity. |
| **Crew & routing** | **Reusable Crew Presets with dynamic fallback.** Zero-config default picks from connected harnesses while respecting live rate-limit headroom; users can create named Crew Presets pinning roles, models, local/Cloud targets, or provider allow/deny lists. |
| **Git isolation** | **Adaptive worktree isolation.** Read-only scouts/reviewers share the checkout; a single writer can edit the target checkout (or isolate on request); 2+ concurrent writers automatically receive isolated Cielon managed worktrees. |
| **Landing & cleanup** | **Auto-land verified work + immediate reversible hibernation.** Engine merges clean verified worker branches (spawning a focused *Integrator* worker only on conflicts, keeping Navigator read-only). Clean landed/discarded worker worktrees immediately enter [worktree-storage](./managed-worktrees.md) reversible staging/hibernation (retaining recovery refs instead of waiting 7 days); archiving Navigator sweeps remaining clean worker worktrees. |
| **Cross-device / Cloud** | **Same-host writers by default + patch/bundle landing for remote/Cloud writers.** Writing workers default to the Navigator's host device for fast local git merges and shared `sccache`; when a Crew preset or prompt targets Cloud or another device, Cielon transfers the verified commit/patch bundle back to the host (or pushes a remote branch/PR when configured) before landing. |
| **Mid-flight oversight** | **Event-driven wakes + engine anomaly watchdogs.** Zero idle polling tokens; engine wakes Navigator on completion, worker questions, stalls/tool-error loops, and provider rate-limit/auth failures (enabling mid-flight steering or Crew failover). |
| **Verification & review** | **Structured Navigator verification + configurable cross-harness Reviewer gate.** Navigator always checks actual diffs and worker test outcomes before landing; Crew presets or a quick toggle can require an independent read-only Reviewer worker (defaulting to a different harness than the implementer) with automatic fix waves on rejection. |
| **Topology & depth** | **Flat star topology (default depth 1) + stateful worker reuse across waves**, with **configurable max delegation depth in Settings** (allowing depth 2+ nested sub-navigators/delegation when explicitly enabled, with cascaded budgets, stops, and worktree ownership). |
| **Mission state** | **First-class engine-owned Mission Board** stored additively in session state, injected as a compact summary on every wake (surviving engine restarts and mid-thread harness switches), and rendered natively in Desktop & Mobile UI. |
| **Permissions & escalation** | **Separate Worker Access ceiling** (independent of Navigator's read-only constraint) + **split triage**: Navigator answers workers' technical/spec questions via `respond_to_input`, escalates true product ambiguity to the user, and **never** self-approves worker permission prompts (all approvals surface directly to the user). |
| **Runaway guardrails** | **Engine-enforced soft-pause limits**: configurable max concurrent workers (default 4), max retry/fix waves per task (default 3), max delegation depth (default 1), and optional mission USD / rate-limit-headroom cap powered by [api_usage.rs](../../crates/harness/src/api_usage.rs). Hitting a limit pauses new dispatches and asks the user to **Continue (+extend)** or **Stop** without discarding work. |
| **Desktop UX** | **Navigator chat + Mission Board in Companion Panel (open by default, collapsible) + Lane tabs + 1-click "Open crew in Split"** into Cielon's Live Studio Split (never auto-hijacking window layout). |
| **Ecosystem scope** | Designed end-to-end across all Cielon layers: **v1** ships Engine + ZGX Desktop + CLI/headless + additive CRDT/Mobile sync (live status, approve/answer, steer/stop); **v2** adds rich Mobile Mission Board UI, Multiplayer shared Navigator sessions (viewer-only board, owner-only approvals), and Org-shared Crew Presets via `OrgRoom`. |

---

## 3. System Architecture & Lifecycle

```mermaid
flowchart TB
    User["User (ZGX Desktop / iOS / Android / CLI)"] --> NavChat["Navigator Chat (Any Harness, Read-Only)"]
    NavChat --> MCP["Cielon MCP / cielon tool CLI"]
    MCP --> Engine["Engine Navigator Supervisor"]
    Engine <--> Board["Mission Board (Session Doc CRDT + SQLite)"]
    Engine <--> Accounts["Agent Accounts & Live Rate-Limit Probes"]
    Engine <--> WT["Worktree Storage Manager (Leases + Reversible Hibernation)"]
    Engine <--> Usage["API Usage & Subagent Cost Attribution"]

    Engine -->|"Dispatch (Worktree / Shared / Cloud)"| W1["Worker 1 (e.g. Codex, Worktree A)"]
    Engine -->|"Dispatch (Worktree)"| W2["Worker 2 (e.g. Claude, Worktree B)"]
    Engine -->|"Optional Review Gate"| Rev["Reviewer (Cross-Harness, Read-Only)"]
    Engine -->|"Conflict Fallback Only"| Int["Integrator Worker (Short-Lived)"]

    W1 & W2 & Rev -->|"Completion / Question / Stall / Rate-Limit Watchdog"| Engine
    Engine -->|"Compact Wake + Mission Snapshot"| NavChat
    Engine -->|"Hard Approvals / Soft-Pause / Product Escalations"| User
    Engine -->|"Verified Merge / Patch Bundle"| Target["Target Checkout / Branch"]
```

### Worker & Worktree Lifecycle

```mermaid
stateDiagram-v2
    [*] --> Planned: Navigator adds task to Mission Board
    Planned --> Provisioning: Guardrails & concurrency check pass
    Provisioning --> Running: Checkout bound (shared, managed worktree, or remote/Cloud)
    Running --> AwaitingUserApproval: Worker requests hard tool approval (User only)
    AwaitingUserApproval --> Running: User approves / denies
    Running --> AnomalyWake: Stall, error loop, or rate-limit hit
    AnomalyWake --> Running: Navigator steers or fails over to backup Crew harness
    Running --> Verifying: Worker settles with commits/changes
    Verifying --> Reviewing: Cross-harness Reviewer gate enabled
    Reviewing --> FixWave: Reviewer requests changes (retries < max)
    FixWave --> Running: Navigator sends feedback to same worker in worktree
    Reviewing --> Landing: Reviewer approves + checks pass
    Verifying --> Landing: Navigator verifies diff + checks pass (no Reviewer gate)
    Landing --> ConflictResolution: Engine git merge / patch apply conflicts
    ConflictResolution --> Landing: Short-lived Integrator resolves & verifies
    Landing --> Landed: Applied cleanly to target checkout/branch
    Landed --> Hibernating: Leases released -> immediate worktree-storage staging (recovery ref kept)
    Hibernating --> [*]
```

---

## 4. Protocol, CRDT & Persistence Schema

All wire and CRDT additions stay strictly additive (`#[serde(default)]`) and gate cross-device features behind a new capability constant `NAVIGATOR_V1 = "navigator-v1"` in [workspace.rs](../../crates/proto/src/workspace.rs).

### 4.1 Chat Identity & Config (`crates/proto/src/entities.rs`)

Add additive fields to `Chat` ([entities.rs](../../crates/proto/src/entities.rs)) and `ChatConfig`:

```rust
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatKind {
    #[default]
    Standard,
    Navigator,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NavigatorConfig {
    /// Selected Crew Preset ID (None = zero-config dynamic routing across connected harnesses).
    pub crew_preset_id: Option<String>,
    /// Independent access ceiling granted to worker chats (decoupled from Navigator's read-only constraint).
    pub worker_access: AccessMode,
    /// Require an independent cross-harness Reviewer worker before landing code tasks.
    pub require_reviewer: bool,
    /// Optional per-chat guardrail overrides (falls back to user settings defaults).
    pub max_concurrent_workers: Option<u32>,
    pub max_retries_per_task: Option<u32>,
    pub max_depth: Option<u8>,
    pub soft_budget_usd: Option<f64>,
    /// Keep Navigator strictly read-only (true by default for Navigator chats).
    pub read_only_navigator: bool,
}
```

- On `Chat`, add `#[serde(default)] pub kind: ChatKind` and `#[serde(default, skip_serializing_if = "Option::is_none")] pub navigator: Option<NavigatorConfig>`.
- Older desktop/mobile builds safely deserialize `Chat` without failing (unknown fields ignored) and still display the transcript + subagents normally.

### 4.2 Mission Board Schema (`crates/proto/src/navigator.rs` + `crates/doc/src/schema.rs`)

Store the Mission Board as a dedicated additive map (`mission`) inside the Navigator's Loro **Session doc** (`crates/doc/src/schema.rs`) — small structured metadata only (never large diffs or logs) so transcript oplogs remain bounded and mobile/multiplayer clients receive live incremental deltas through existing `chat2` sync.

| Entity | Key Fields |
| --- | --- |
| `MissionBoard` | `mission_id`, `wave`, `goal`, `status` (`Active \| PausedGuardrail \| AwaitingUser \| Completed \| Stopped`), `pause_reason?`, `tasks: Vec<MissionTask>`, `updated_at` |
| `MissionTask` | `id`, `title`, `role` (`Implementer \| Reviewer \| Scout \| Tester \| Integrator \| Custom`), `depends_on: Vec<String>`, `status` (`Planned \| Running \| AwaitingInput \| Reviewing \| FixRequested \| Landing \| Landed \| Failed \| Cancelled`), `worker_chat_id?`, `reviewer_chat_id?`, `target_device_id?`, `harness?`, `model?`, `isolation` (`Shared \| Worktree \| Cloud \| Remote`), `worktree_id?`, `branch?`, `base_commit?`, `landed_commit?`, `attempts`, `max_attempts`, `summary?`, `last_error?` |
| `MissionPauseReason` | `ConcurrencyCap \| RetryLimit { task_id } \| DepthLimit \| SoftBudget { spent_usd, cap_usd } \| RateLimitExhausted` |

- **Writer discipline:** Only the Navigator's **host engine** mutates `mission` (mirroring the host-only command execution invariant in [ARCHITECTURE.md](../../ARCHITECTURE.md)). Client devices mutate via durable `QueueCommand` entries (`NavigatorContinue`, `NavigatorUpdateConfig`, `NavigatorCancelTask`, `NavigatorRetryLand`).

### 4.3 Crew Presets (`crates/proto/src/navigator.rs` + Profile Settings / `OrgRoom`)

```rust
pub struct CrewPreset {
    pub id: String,
    pub name: String,                     // e.g. "Balanced Cross-Review", "Fast Local", "Cloud Scale"
    pub scope: CrewPresetScope,           // ProfileLocal (v1) | OrgShared (v2 via OrgRoom)
    pub default_navigator: Option<AgentTarget>,
    pub roles: Vec<CrewRoleSpec>,         // Implementer, Reviewer, Scout, Tester, Integrator
    pub require_reviewer: bool,
    pub cross_harness_review: bool,       // Enforce reviewer harness != implementer harness when possible
    pub allow_harnesses: Vec<HarnessId>,  // Empty = all connected
    pub deny_harnesses: Vec<HarnessId>,
    pub default_target: ExecutionTarget,  // SameHost (default) | Cloud | NamedDevice(id)
}

pub struct CrewRoleSpec {
    pub role: String,                     // "implementer", "reviewer", "scout", "tester", "integrator"
    pub description: String,
    pub preferred: Vec<AgentTarget>,      // Ordered failover chain: (harness, model?, reasoning?, target?)
    pub default_isolation: IsolationHint, // Auto | Shared | Worktree | Cloud
}
```

Ship 3 curated built-in presets out of the box (zero setup required):
1. **Auto Crew (Default)** — Dynamically selects from connected harnesses with the best available rate-limit headroom; single-writer shared / multi-writer worktree; Reviewer optional.
2. **Cross-Review Crew** — Enables mandatory independent Reviewer gate on a different connected harness than the Implementer (e.g., Codex implements → Claude reviews, or vice versa).
3. **Cloud Parallel Crew** — Routes heavy parallel fan-out tasks to Cloud sandboxes with automatic patch-bundle landing back to host.

---

## 5. Execution Boundary & Harness Integration

Because Navigator runs on top of any of Cielon's 12+ harnesses, **two critical engine invariants** must hold in [runner.rs](../../crates/engine/src/runner.rs) and `crates/harness/src/`:

### 5.1 Enforcing Navigator Read-Only Without Crippling Workers

1. **Navigator turn request construction (`RunRequest` in [agent.rs](../../crates/proto/src/agent.rs)):**
   - Set `disable_native_subagents = true` so Claude Code, Codex, etc. never hide work inside harness-internal subagents; every worker is a real Cielon chat visible on the Mission Board.
   - Set `sandbox = SandboxLevel::ReadOnly` where the harness honors read-only execution (Codex `readOnly`, OpenCode/Pi/ACP read-only policy) AND pass harness-specific write-tool restrictions where supported (e.g., Claude Code `--disallowedTools Edit,Write,NotebookEdit` while keeping read/search/git-inspect + `cielon`).
   - Inject Navigator `system_instructions` containing:
     - The read-only & delegation-first operating contract (never edit source files directly; delegate all writes and mutating builds/tests).
     - The active **Crew Roster** (roles, preferred harnesses/models, live rate-limit headroom tier: `healthy / low / exhausted`, available devices & Cloud capability).
     - The current **Mission Board snapshot** (compact structured digest of open/done tasks, worktrees, retries, and remaining guardrails).
     - Strict escalation rules (answer technical worker questions via `respond_to_input`, never fabricate product requirements, escalate ambiguity cleanly).
2. **Decoupling Worker Access Ceiling ([delegation.rs](../../crates/mcp/src/tools/delegation.rs)):**
   - Today `inherited_access` caps children at their parent chat's `AccessMode`.
   - For `ChatKind::Navigator`, `delegation.rs` MUST read the ceiling from `chat.navigator.worker_access` (never from the Navigator's own read-only sandbox).
   - Read-only roles (`Scout`, `Reviewer`) are automatically clamped to `SandboxLevel::ReadOnly` even when `worker_access` is `FullAccess` or `AutoAcceptEdits`.

### 5.2 Mid-Thread Harness Switching & Context Hygiene

- Switching a Navigator's underlying harness/model mid-thread (e.g., Claude Opus → Gemini Pro or Codex) works cleanly because authoritative mission state lives in the **engine-owned Mission Board**, not solely in prompt history.
- Every wake message delivered by [delegation.rs](../../crates/engine/src/delegation.rs) prepends a compact `<mission-board>` summary (~200–400 tokens: task IDs, statuses, branches, diff stat summaries, retry counts, active guardrails) + quoted, bounded worker results. Full worker transcripts stay out of the Navigator's context unless explicitly read via `read_chat`.

---

## 6. Adaptive Worktree Isolation, Landing & Cleanup

### 6.1 Adaptive Provisioning (`create_chat` / `create_chats`)

Extend [tools.rs](../../crates/mcp/src/tools.rs) so delegated worker chats accept `isolation: "auto" | "shared" | "worktree" | "cloud"` and `role`:

| Worker Role & Concurrency | `isolation: "auto"` Behavior |
| --- | --- |
| `Scout` or `Reviewer` | `Shared` checkout (read-only sandbox; zero worktree overhead). When reviewing a specific worker's unlanded branch, mounts/reads that worker's worktree path read-only. |
| Single active `Implementer` / `Tester` on host | Runs in the target checkout (preserving uncommitted work & warm caches) unless `isolation: "worktree"` is requested or the user's Git setting *"Create a worktree for each new chat"* is enabled. |
| 2+ concurrent writing workers on host | Engine automatically allocates a Cielon **managed worktree** (`WorktreeSpec`) per concurrent writer from the target branch's base commit (`HEAD`), creating a tracked branch `cielon/nav-<short-mission>-<task-slug>` and binding a `worktree-storage` ownership record + lease. |
| Remote device or Cloud worker | Provisions on the target host/Cloud sandbox, recording `base_commit` and `remote_device_id` on the `MissionTask`. |

> If the target checkout has **uncommitted local changes** when 2+ parallel writing workers are dispatched, the engine warns the Navigator in the dispatch result and bases isolated worktrees on clean `HEAD` (never silently clobbering uncommitted local edits).

### 6.2 Engine-Owned Landing (`mission_land`)

Because Navigator is read-only, landing is performed by a deterministic **engine Git/Patch operation** rather than letting the Navigator run ad-hoc `git merge` shell commands:

1. **Pre-land checks (enforced by engine):**
   - Worker turn is settled (`Completed`) and has clean committed changes on its branch (if the worker left unstaged edits in its worktree, the engine stages/commits them to the worker's task branch with a structured message or asks the worker to commit cleanly).
   - If `require_reviewer == true`, the task MUST have a passing `Reviewer` verdict tied to the worker's exact `HEAD` commit SHA (stale approvals on older commits are rejected).
2. **Same-host worktree landing:**
   - Engine attempts a fast-forward or clean three-way merge / squash-cherry-pick of the worker branch into the Navigator's target checkout/branch inside a host Git lock.
   - **Clean merge:** records `landed_commit`, marks task `Landed`, and triggers immediate reversible worktree cleanup.
   - **Merge conflict:** engine aborts the dirty merge cleanly (`git merge --abort`), leaves both the target checkout and worker worktree untouched, and returns the exact conflicting file list + conflict hunks to Navigator so Navigator spawns a short-lived **Integrator** worker (scoped strictly to resolving those conflicts + re-running verification tests).
3. **Cross-device & Cloud worker landing:**
   - Engine requests a verified `git bundle` (preferred, preserving exact commit ancestry) or unified diff patch from the remote/Cloud engine over `DeviceRoom` relay (or fetches a pushed remote branch if the Crew preset specifies PR/remote-branch mode).
   - Host engine verifies the bundle's base commit, imports it into a temporary local ref `refs/cielon/nav-import/<task-id>`, and runs the exact same clean-merge + Integrator-fallback pipeline above.

### 6.3 Immediate Reversible Worktree Cleanup (`crates/engine/src/worktree_storage.rs`)

Today [worktree-storage](./managed-worktrees.md) starts opt-in and waits **7 days after archiving** before hibernating a checkout. For Navigator worker worktrees (which can spawn 4–8 per mission), add a dedicated `OwnershipPolicy::EphemeralWorker` lane in `worktree-storage/registry.sqlite`:

| Trigger | Action | Safety Guarantee |
| --- | --- | --- |
| Task marked `Landed` or `Cancelled`/`Discarded` | Release worker lease → **immediately stage & hibernate** the worktree directory (evicting private Cargo build intermediates right away and removing the working folder after a short grace window, e.g. 5 min idle or immediately under disk pressure). | Retains a Git recovery ref (`refs/cielon/recovery/<managed-id>`) and the branch/commit SHA in `registry.sqlite` so opening or restoring a worker chat can reconstruct the exact tree on demand. Never deletes unmerged commits without explicit Discard/Cancel. |
| Navigator chat archived or stopped | Cascade-stop active workers; sweep all **clean & landed** worker worktrees immediately into hibernation. Any **unlanded dirty** worker worktrees are flagged in the archive prompt (*"2 unlanded worker worktrees — Keep or Discard?"*) rather than silently destroyed. | Zero silent data loss; disk stays lean even across heavy daily Navigator use. |
| Disk pressure during mission | Accelerate private build-cache eviction (`CARGO_BUILD_BUILD_DIR`) for idle/completed workers first while preserving the shared project `sccache`. | Reuses existing `worktree-storage` 40 GB soft budget & lease locks. |

---

## 7. Watchdogs, Guardrails, Depth & Escalations

### 7.1 Engine Anomaly Watchdogs (`crates/engine/src/delegation.rs`)

Extend the existing 5-second supervisor tick in [delegation.rs](../../crates/engine/src/delegation.rs) with deterministic, zero-token anomaly detectors that wake a waiting Navigator with a typed `WakeKind::Anomaly`:

| Anomaly | Detection Signal | Navigator Recovery Action |
| --- | --- | --- |
| **Provider rate-limit / auth failure** | Harness emits quota/429/auth error or account probe hits 0% headroom | Navigator cancels/pauses failed attempt and **fails over** the task (reusing the same worktree) to the next healthy harness/account in the Crew Preset's failover chain. |
| **Stall / silence** | Worker is `Working` with zero assistant/tool/terminal progress for `stall_timeout` (default 5 min, extended for active test/build commands) | Navigator inspects tail via `read_chat`, steers the worker at the next step boundary, or cancels + reassigns. |
| **Tool-error loop** | Same tool fails `N` consecutive times (default 4) or identical edit/test error repeats 3 waves | Navigator wakes to diagnose root cause, adjust instructions, or escalate to user. |
| **Context pressure** | Worker hits >85% context window usage without settling | Navigator wakes with option to ask worker for a handoff summary and continue in a fresh worker bound to the same worktree. |

### 7.2 Soft-Pause Guardrails & Configurable Delegation Depth

All guardrails are enforced deterministically in the **engine** (never relying solely on LLM prompt compliance) and configurable globally in **Settings → Navigator** with per-chat overrides:

| Setting | Default | Behavior When Hit |
| --- | --- | --- |
| **Max concurrent workers** | `4` (range `1–12`) | Excess `create_chats` requests queue automatically inside the engine and launch as slots free up (or pause if explicit fan-out exceeds hard cap). |
| **Max retry / fix waves per task** | `3` | Engine blocks a 4th fix dispatch on the same `MissionTask`, transitions mission to `PausedGuardrail(RetryLimit)`, and prompts user: **Continue (+2 retries)**, **Take over manually**, or **Skip/Stop**. |
| **Max delegation depth** | `1` (configurable `1–3`) | Default depth `1` keeps a flat star topology (only root Navigator spawns workers). Setting depth `>= 2` allows a worker explicitly created with `kind: "navigator"` (a sub-Navigator) to orchestrate its own sub-workers — **sharing the root mission's total concurrency cap, USD budget, and stop cascade** while rejecting cycles. |
| **Optional soft cost / quota cap** | `Off` (optional USD cap or minimum rate-limit % floor) | Aggregates live cost from [api_usage.rs](../../crates/harness/src/api_usage.rs) across root Navigator + full descendant tree. Reaching the cap pauses *new* dispatches (never killing already-running workers mid-edit) and asks user to **Continue (+budget)** or **Stop & summarize**. |

### 7.3 Permissions & Escalation Matrix

| Event | Handled By | Rules |
| --- | --- | --- |
| Worker technical/spec question (e.g., *"Should this helper go in `proto` or `doc`?"*) | **Navigator** (after 5s grace window if user doesn't answer first) | Navigator calls `respond_to_input` grounded in repo/mission context. |
| Genuine product / UX / requirement ambiguity | **User** | Navigator surfaces a crisp `ask_question` in the Navigator chat (with options + recommendation) and pauses dependent tasks. |
| Worker permission / tool approval (shell command, write outside sandbox, network) | **User ONLY** | Strictly inherits Cielon's security rule: **Navigator can never approve a worker's permission request.** Approval cards bubble immediately to the top of the Navigator's Mission Board, Subagents tray, sidebar badge, desktop notification, and mobile push. |
| Stop / Cancel on Navigator | **Cascade** | Interrupts the entire descendant tree across all devices/Cloud, closes open cohorts, disposes pending wakes, and leaves any partial worktrees inspectable or cleanly discardable. |

---

## 8. Navigator MCP / `cielon tool` Contract

Built inside `crates/mcp/src/tools/` (available identically via MCP and stateless `cielon tool` CLI):

| Tool | Purpose |
| --- | --- |
| `list_crew` | Returns active Crew Preset roles, connected harnesses/models per device, live rate-limit headroom (`healthy / low / exhausted`), Cloud availability, and active guardrail budgets. |
| `mission_plan` | Upserts the structured `MissionBoard` (goal + ordered/DAG tasks with roles, dependencies, and isolation hints). Idempotent by `task_id`. |
| `mission_update` | Updates task status, notes, verdict, or links a task to a worker/reviewer chat. |
| `create_chat` / `create_chats` *(extended)* | Adds optional `task_id`, `role`, `isolation` (`auto \| shared \| worktree \| cloud`), `reuse_worktree_of` (for Reviewer / Integrator / failover reuse), and `depth_kind` (when `max_depth > 1`). Respects `navigator.worker_access` instead of Navigator's read-only constraint. |
| `mission_land` | Engine-owned merge / remote-bundle import for one or more verified `task_id`s. Returns `{ status: "landed", commit }` or `{ status: "conflict", files, hunks }` (never leaving the target checkout dirty) and triggers immediate reversible worktree hibernation on success. |
| `mission_discard` | Discards a superseded/rejected task's worktree branch into reversible hibernation (recovery ref preserved). |
| `mission_complete` | Finalizes the current wave/mission with a structured summary (landed commits, verification evidence, remaining follow-ups) and releases any held completion status. |

---

## 9. UX & Product Surface Blueprint

### 9.1 Desktop (`apps/zgx`)

Matches Cielon's quiet Geist & Cielon Liquid aesthetic ([2026-12-20-cielon-visual-and-feature-ideas.md](../plans/2026-12-20-cielon-visual-and-feature-ideas.md)):

- **Creation & Sidebar:**
  - **New Chat / Ribbon Horizon (`apps/zgx/ui/screens/chat/home.luau`):** Clear segmented choice between **Chat** and **Navigator**, Crew Preset & Reviewer controls, and a visual **Navigator Icon** picker over the 16 bundled `navigator_agents/` portraits (**Random** selected by default, seeded per chat UUIDv4, or pick any specific portrait).
  - **Sidebar (`apps/zgx/ui/screens/shell/sidebar.luau`):** Navigator chats display their assigned `navigator_agents/` circular avatar (clickable to change live from the Mission Board header) and roll up child-worker status (running count, pending approval dot, waiting state) on the single Navigator row so parallel workers never flood the sidebar.
- **Navigator Header & Composer (`apps/zgx/ui/screens/chat/composer.luau`):**
  - Compact top/composer pills specific to Navigator: **Driver Model**, **Crew Preset** (e.g., *Auto Crew*, *Cross-Review*), **Worker Access** (e.g., *Auto-accept edits*), and **Reviewer toggle**.
  - Subtle **Read-only Navigator** indicator so the user always knows edits are safely delegated.
- **Mission Board in the Right Companion Panel (`apps/zgx/ui/screens/panel/`):**
  - Opens **by default** when viewing a Navigator chat (collapsible like Files/Git/Previews; sits as the primary tab alongside Files/Git/Terminals/Previews).
  - **Top priority slot — Needs You:** Pinned card for any worker permission approval (*Allow once / Deny*), escalated product question, or soft-pause guardrail (*Continue / Stop*). Zero hunting across hidden tabs.
  - **Task List / Wave Progress:** Each task row displays status glyph, title, role chip, harness + device/Cloud badge, worktree/branch pill, diff stat (`+42 -11`), review badge, and quick actions (**Inspect in Lane**, **View Diff**, **Stop**, **Restore worktree**).
  - **Footer strip:** Live cumulative crew cost/tokens (from `api_usage` subagent rollup), active worker count (`2/4`), and a **1-click "Open crew in Split"** button that arranges Navigator + active workers into Cielon's existing **Live Studio Split** (`1 + 2 Studio` or `2 × 2 Grid`) with per-pane `Chat | Files | Preview` lenses — always opt-in, never auto-hijacking your layout.
- **Settings (`apps/zgx/ui/screens/settings/`):**
  - New **Navigator** section to manage **Crew Presets**, default **Worker Access**, **Max concurrency**, **Max retries**, **Max delegation depth** (default `1`, with clear warning badge above `1`), **Stall watchdog timeout**, and optional **Soft budget / headroom cap**.

### 9.2 Mobile (`apps/ios`, `apps/android`, `crates/mobile`)

- **v1 (Additive Sync):** Exposes `MissionBoard` projection via `cielon-mobile` UniFFI so iOS/Android immediately render Navigator chats with a compact live Mission Banner, progress count, push notifications for escalated approvals/questions, one-tap **Allow / Deny**, **Steer**, and **Stop**.
- **v2 (Rich Mobile Board):** Full interactive Mission Board sheet on iOS (UIKit) and Android (Compose) with per-task diff inspection, Live Activity progress tracking (`CielonLiveActivity`), and Crew Preset selection when starting a Navigator from your phone against your desktop or Cloud engine.

### 9.3 Multiplayer & Organizations (`edge/src/org-room.ts`, `edge/src/chat-room.ts`) — v2

- **Shared Navigator Sessions:**
  - Viewers see the live Mission Board, task diffs, review verdicts, and worker statuses read-only (respecting private worker transcript redaction if a worker touches non-shared spaces).
  - Consented **Drivers** (granted via existing `control_grants.luau`) can steer the Navigator and answer technical escalations.
  - **Hard approvals, landing into the host checkout, and soft-budget increases remain strictly Owner-only.**
- **Org-Shared Crew Presets:**
  - Published via `OrgRoom` alongside org plugins/templates so teams can standardize on e.g. *"Production Cross-Review (Codex + Claude Reviewer)"* while each developer's local accounts/credentials stay private on their own device.

### 9.4 Headless & CLI (`crates/cli`)

- `cielon navigator start --project <id> --crew <preset> "<goal>"`
- `cielon navigator status <chat>` / `cielon navigator approve <request-id>` / `cielon navigator stop <chat>`
- Enables CI/server/SSH workflows and scripts to run full Navigator missions headless on `cielon headless` or Cloud sandboxes.

---

## 10. Phased Implementation Roadmap

### Phase 1 — Core Protocol, Mission Board & Engine Supervisor (v1)
1. **`crates/proto` & `crates/doc`:** Add `ChatKind::Navigator`, `NavigatorConfig`, `MissionBoard`/`MissionTask`, `CrewPreset`, and `NAVIGATOR_V1` capability; add additive `mission` map to session doc + incremental mirror updates.
2. **`crates/harness` & `crates/engine/src/runner.rs`:** Wire Navigator read-only enforcement (disallowed edit tools / `ReadOnly` sandbox + `disable_native_subagents` + dynamic `system_instructions` with Crew roster + Mission Board digest).
3. **`crates/engine/src/delegation.rs` & `crates/mcp/src/tools/`:** Decouple `worker_access` ceiling from Navigator's read-only sandbox; add configurable `max_depth` (default 1); add anomaly watchdogs (stall, tool-error loop, rate-limit failover, context pressure); add soft-pause guardrail engine (concurrency, retries, optional USD/headroom cap); add `list_crew`, `mission_plan`, `mission_update`, `mission_land`, `mission_discard`, `mission_complete`.

### Phase 2 — Adaptive Worktrees, Landing & Cleanup (v1)
4. **`crates/engine/src/repos.rs` & `crates/engine/src/worktree_storage.rs`:** Add `isolation` support to delegated chat creation; implement engine-owned `mission_land` (local merge + conflict detection + Integrator worker handoff) and `OwnershipPolicy::EphemeralWorker` immediate reversible hibernation + archive sweep.
5. **Cross-device / Cloud bundle landing:** Add `git bundle` / patch export RPC over `DeviceRoom` relay so remote/Cloud writing workers land transparently through the same host `mission_land` pipeline.

### Phase 3 — ZGX Desktop UI, Settings & Additive Mobile Sync (v1)
6. **`apps/zgx`:** Add **Navigator** creation flow (`home.luau`), sidebar glyph & worker rollup (`sidebar.luau`), Navigator composer pills (`composer.luau`), Companion Panel **Mission Board** (open by default, pinned *Needs You* approvals, task cards, Lane tab click-through, 1-click *"Open crew in Split"*), and **Settings → Navigator** (Crew Presets + guardrails + depth).
7. **`crates/mobile` & `crates/cli`:** Expose Mission Board summary + approve/steer/stop over UniFFI for iOS/Android; add `cielon navigator` CLI commands.

### Phase 4 — Rich Mobile, Multiplayer & Org Crews (v2)
8. **`apps/ios` & `apps/android`:** Native Mission Board sheet, task diff viewer, Crew Preset picker, and Live Activity progress updates.
9. **`edge/` & `apps/zgx/ui/account/multiplayer.luau`:** Shared Navigator viewer-only Mission Board, owner-only approval/landing gates, and Org-shared Crew Presets in `OrgRoom`.

---

## 11. Verification Strategy

- **Unit & Engine Simulation (`MockHarness`):** Deterministic tests covering adaptive worktree isolation (1 vs 3 writers), `worker_access` decoupling from Navigator read-only mode, Reviewer stale-commit rejection, conflict → Integrator fallback, anomaly watchdog wakes (stall, error loop, 429 failover), soft-pause guardrails, depth 1 vs depth 2 cascade stops, and immediate reversible hibernation + restore recovery refs.
- **Wire & CRDT Compatibility:** Round-trip serde & Loro doc tests confirming older clients safely ignore `kind: "navigator"` and `mission` map fields (`#[serde(default)]`).
- **UI & Live Studio Tests (`apps/zgx`):** Luau design-lint (`ZGX_DESIGN_LINT=error`), gallery verification in light/dark + Cielon Liquid, and end-to-end mock Navigator runs verifying focus preservation, pinned approval cards, and 1-click Studio Split transitions.
