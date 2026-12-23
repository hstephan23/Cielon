# AI Coding Agents

Cielon gives you one unified workspace for **12 built-in coding agents** plus dynamic **ACP Registry** and custom local ACP agents. You keep your existing agent accounts, CLI configurations, and subscriptions — and you can switch agents mid-thread while carrying earlier conversation context forward.

> [!TIP]
> Want autonomous multi-agent orchestration across these harnesses — with Fleet Presets, parallel Git worktrees, cross-harness Reviewer gates, and a live Mission Board? See [Navigators & Fleets](navigators.md).

## Supported built-in agents

Cielon drives each agent through a dedicated native driver or its shared Agent Client Protocol (ACP) driver.

### Native drivers (7)

| Agent | CLI / Transport | Executable override | Auth & rate-limit probes |
| --- | --- | --- | --- |
| **Claude Code** | `claude` (stream-json) | `CLAUDE_CODE_EXECUTABLE` | Claude OAuth or API key (including custom gateway/base URL). Displays 5h Session & 7d Week meters, or gateway monthly credits. |
| **Codex** | `codex app-server` (JSON-RPC) | `CODEX_EXECUTABLE` | ChatGPT OAuth or OpenAI API key. Displays Session/Week/Month limits, plan label, and speed-tier pricing (`Fast` / `Ultrafast` / `Flex`). |
| **Cursor** | `cursor-agent` via bundled `@cursor/sdk` shim | `CURSOR_SDK_SHIM_EXECUTABLE` | Cursor CLI auth with usage probe. |
| **OpenCode** | `opencode serve` (local HTTP/SSE) | `OPENCODE_EXECUTABLE` | Multi-provider API keys and OAuth (`auth.json`: Anthropic, OpenAI, Copilot, etc.) with keyed usage probes. |
| **Pi** | `pi --mode rpc --no-themes` | `PI_EXECUTABLE` | Multi-provider API keys and OAuth (`auth.json`, including GitHub Copilot) with keyed usage probes. |
| **Oh My Pi** | `omp --mode rpc-ui --allow-home` | `OMP_EXECUTABLE` | CLI-managed authentication. |
| **Muse Code** | `muse serve` (MSP JSON-RPC 2.0) | `MUSE_EXECUTABLE` | Cielon account store; isolates inherited `META_API_KEY` and disables background auto-update. |

### Built-in ACP drivers (5)

| Agent | Command | Executable override | Auth & rate-limit probes |
| --- | --- | --- | --- |
| **Devin** | `devin acp` | `DEVIN_EXECUTABLE` | Devin login or API key; seat and credit usage probe. |
| **Grok** | `grok --no-auto-update agent --no-leader stdio` | `GROK_EXECUTABLE` | xAI OIDC OAuth with token refresh; credit usage probe. |
| **Hermes** | `hermes acp` | `HERMES_EXECUTABLE` | Nous Portal / multi-provider API keys; keyed usage probe. *(May require Hermes' ACP Python extra.)* |
| **fx** | `fx acp` | `FX_EXECUTABLE` | CLI-managed (`fx login` / `fx setup`). *(Unix one-click installer; manual setup on Windows.)* |
| **Antigravity** | `agy acp` | `ANTIGRAVITY_ACP_EXECUTABLE` | Native `agy` CLI auth locally (Google OAuth, `GEMINI_API_KEY`, or enterprise `agent-platform`) with usage meters via `agy usage --json`; `GEMINI_API_KEY` on Cloud. |

---

## Installing and updating agent CLIs

Cielon **never** downloads or installs an agent CLI automatically when detecting what is on your computer.

1. Open **Settings → Providers** (choose the target device at the top if you are connected to multiple devices or Cloud).
2. Click **Install** next to any built-in agent to run that vendor's official installer on the selected device.
   - Installers run non-interactively (`CI=1`, `NONINTERACTIVE=1`, 15-minute timeout, redacted output, no `sudo` elevation).
   - For Antigravity, Cielon installs the official Google-published release from the [ACP Registry](https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json) (verifying the registry digest when published).
   - For the full command table across Unix and Windows, see [Explicit agent installation](../../crates/harness/README.md).
3. Sign in to the agent from **Settings → Providers** or via the agent's own CLI.

> [!NOTE]
> **Antigravity authentication & Cloud posture:** Locally, Antigravity manages its own authentication through the native `agy` CLI and reports rate-limit windows via `agy usage --json`. Cloud sandboxes authenticate Antigravity with `GEMINI_API_KEY` rather than syncing personal Google OAuth tokens, and consumer OAuth sessions stay owner-driven in [Multiplayer & Sharing](multiplayer.md#provider-account-sharing-rules-antigravity).

### Update policies

Each installed agent can be configured with an individual update policy in **Settings → Providers**:

- **Notify** *(default)* — Alerts you when a newer CLI version is available.
- **Auto when idle** — Updates automatically once no turns are active (or in the background when the vendor installer preserves running binaries).
- **Off** — Never checks or applies CLI updates automatically.

---

## Multi-account switching & provider options

Many harnesses support multiple saved credential slots in **Settings → Providers** (for example, switching between a personal subscription and a work API key or gateway). Additional per-agent options where supported include:

- **Native subagents toggle** (e.g., Claude Code) — Turn off an agent's built-in subagent tools to route delegation through Cielon's `create_chats` side-chat workflow instead.
- **Only Cielon's MCP servers** (Claude Code, Codex, Pi) — Prevents the harness from loading external machine-wide MCP servers outside those managed by Cielon.
- **Code / Plan mode & Reasoning effort** — Select directly from the composer pickers before or between turns.

---

## Switching agents mid-thread

You do not need to open a new thread to get a second opinion or switch strengths — for example, drafting an implementation with Claude Code and reviewing or testing edge cases with Codex or Antigravity.

1. Open the model picker (`⌘/` on macOS, `Ctrl+/` on Linux/Windows) in the composer.
2. Choose any available agent and model.
3. Send your next prompt. Cielon passes the earlier conversation context to the newly selected agent so work continues seamlessly in the same thread.

> [!NOTE]
> Live background processes or agent-internal tool connections opened by the previous agent do not transfer across harnesses and may need to be reopened by the new agent.

---

## Adding ACP Registry & custom agents

Beyond the 12 built-in drivers, Cielon supports any agent speaking the **Agent Client Protocol (ACP)**:

### From the ACP Registry

1. Go to **Settings → Providers → Add another agent**.
2. Browse the live [ACP Registry](https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json) (built-in agents are automatically deduplicated).
3. Install supported distributions:
   - **Binary archives** (verified against the registry SHA-256 digest when published)
   - **`npx`** packages (pinned to an exact version with `--ignore-scripts`)
   - **`uvx`** packages (pinned to an exact PyPI version)

Registry agents appear in the picker under `acp.<registry_id>` on the devices where you installed them.

### Run your own custom ACP agent

In **Settings → Providers → Add another agent → Run your own agent**, specify:

- **Name** — Display label in the model picker
- **Command & arguments** — Any local executable that speaks ACP over stdio
- **Environment variables** — Stored strictly locally on this device and never synced to other devices or Edge

---

## Testing offline with the Mock agent

To test Cielon's interface, streaming markdown, subagents, todos, or multiplayer flows without consuming real tokens or connecting to the internet, launch with the simulated Mock harness:

```sh
CIELON_ZGX_MOCK=1 cargo run --release -- main
```

Optional engine knobs for shaping simulated runs:

| Environment variable | Effect |
| --- | --- |
| `CIELON_HARNESS=mock` | Enables the Mock harness directly on a standalone/headless engine |
| `CIELON_MOCK_DELAY_MS=900` | Slows streaming output to inspect live transitions |
| `CIELON_MOCK_THINKING=1` | Emits markdown-heavy thinking blocks |
| `CIELON_MOCK_SUBAGENT=1` | Spawns simulated subagent transcripts |
| `CIELON_MOCK_TODO=1` | Works through an 8-item checklist in the todo panel |
| `CIELON_MOCK_BACKGROUND=1` | Leaves 3 simulated background processes running in the composer tray |
