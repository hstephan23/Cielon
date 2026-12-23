# CLI, MCP & Headless Mode

Every packaged Cielon install ships the `cielon` CLI alongside the desktop app, and the standalone `apps/cielon` binary runs the full engine headless with zero windowing dependencies.

---

## `cielon` CLI command reference

Global flag: `--org <ORG_ID>` targets a specific running organization engine daemon. Launch the desktop window in safe mode with `cielon --safe-mode`, or open a deep link with `cielon <cielon://...>`.

### Engine, status & updates

| Command | Purpose |
| --- | --- |
| `cielon headless` | Run the engine without a desktop window (serves localhost IPC; joins Edge rooms when synced or in a native team). |
| `cielon status` | Show active workspace scope (`Local`, `Synced`, `Development`), authentication state, and engine health. |
| `cielon sync` | Live sync diagnostics: per-room connection states, ack ages, and rejoin/probe/resync counters. |
| `cielon login` / `cielon logout` | Sign in or out of WorkOS `session.json` while the engine is stopped *(not available in Community; use `cielon team`)*. |
| `cielon update [--check]` | Check for or apply signed updates (`--check` exits with code `1` if an update is available). |

### Background daemon (`launchd` / `systemd`)

Manage an always-on headless engine on macOS (`~/Library/LaunchAgents/`) or Linux (`~/.config/systemd/user/cielon.service` with optional `~/.cielon-app/env`):

```sh
cielon daemon install
cielon daemon start
cielon daemon status
cielon daemon restart
cielon daemon stop
cielon daemon uninstall
```

*(Windows background service installation is not yet supported; run `cielon headless` directly or via Task Scheduler.)*

### Accountless teams, identity & pairing

```sh
# Local Ed25519 identity
cielon identity show [--json]
cielon identity set-name "Alex" [--title "Staff Engineer"]
cielon identity recovery-key
cielon identity restore <CLN-REC-...>
cielon identity devices [--edge <url>] [--json]
cielon identity revoke-device <device_id> [--edge <url>]

# Accountless teams
cielon team list [--json]
cielon team create "<name>" [--edge <url>] [--server-secret <password>] [--json]
cielon team join <invite-code-or-url> [--edge <url>] [--name "<display>"] [--preview] [--json]
cielon team invite <org_id> [--role member|admin] [--max-uses <n>] [--expires-hours <h> | --never-expires] [--require-approval] [--json]
cielon team invites <org_id> [--json]
cielon team revoke-invite <org_id> <invite_id>
cielon team requests <org_id> [--json]
cielon team approve <org_id> <request_id>
cielon team deny <org_id> <request_id>
cielon team remove <org_id>

# Zero-knowledge E2EE device pairing & team bookmarks
cielon pair start [--edge <url>] [--full] [--yes] [--json]
cielon pair join <code> [--edge <url>] [--name "<device>"] [--json]
cielon pair sync-teams [--edge <url>] [--json]
```

### Plugins & templates

```sh
cielon plugin new <id> [--name "<name>"] [--permission <perm>...]
cielon plugin sign <target>
cielon plugin verify <path>
cielon plugin list
cielon plugin export <id> [--to <path>]

cielon template list
cielon template use <id>             # `cielon template use cielon` restores default UI even while closed
cielon template create <id> [--name "<name>"] [--from <id>]
cielon template status <id>
cielon template delete <id>
```

---

## Running headless on a Linux VPS

Run a headless Cielon engine on a remote server so agents continue working when your laptop sleeps, then drive it from your laptop or phone:

```sh
# From source, using an isolated data dir and port:
CIELON_DATA_DIR="$HOME/.cielon-headless" \
CIELON_IPC_PORT=27700 \
  cargo run -p cielon --bin cielon -- headless
```

For a permanent server setup:

1. Install the `cielon` binary on your Linux host.
2. Pair it with your accountless team identity (`cielon pair join <code> --name "build-box"`) or sign in to your WorkOS deployment (`cielon login`).
3. Install and start the user service with `cielon daemon install && cielon daemon start`.
4. Enable lingering if you want the `systemd --user` service to stay active after SSH logout:
   ```sh
   sudo loginctl enable-linger "$USER"
   ```

---

## Managing external MCP servers

Cielon maintains a unified external MCP server pool that all your coding agents can call without configuring each harness separately:

```sh
cielon mcp list [--json]

# Add a preset, remote HTTP/OAuth server, or local stdio command:
cielon mcp add <preset>
cielon mcp add --url https://mcp.example.com --name my-server --auth oauth
cielon mcp add --command npx --name filesystem -- -y @modelcontextprotocol/server-filesystem /path

# Manage auth & state:
cielon mcp sign-in <server>
cielon mcp sign-out <server>
cielon mcp on <server>
cielon mcp off <server>
cielon mcp remove <server>
```

---

## Fast-path agent CLI: `cielon tool` & `cielon mcp`

Inside an agent session, Cielon injects a per-run loopback endpoint (`CIELON_RUN_FILE` pointing to a Unix socket or `127.0.0.1` HTTP server with a per-run bearer token). Agents can invoke Cielon's built-in tools and connected external MCP servers directly from their shell — fast and stateless, without booting a separate MCP process:

### Cielon built-in tools (`cielon tool`)

```sh
cielon tool list [--search <query>] [--json]
cielon tool schema <tool_name> [--json]
cielon tool call <tool_name> '<json>'
cielon tool call <tool_name> --stdin <<'JSON'
{ "title": "System overview", "script": "..." }
JSON
```

### Connected external MCP servers (`cielon mcp`)

```sh
cielon mcp servers [--json]
cielon mcp tools [<server>] [--search <query>] [--refresh] [--json]
cielon mcp schema <server> <tool> [--json]
cielon mcp call <server> <tool> --stdin <<'JSON'
{ "query": "open issues" }
JSON
```

Running bare `cielon mcp` (with no subcommand) starts Cielon's stdio MCP server for traditional MCP clients.

### Built-in Cielon tool categories

| Category | Tools |
| --- | --- |
| **Session & Delegation** | `whoami`, `list_devices`, `device_stats`, `list_projects`, `list_harnesses`, `list_models`, `list_chats`, `get_chat`, `create_chat`, `create_chats`, `read_chat`, `send_message`, `send_messages`, `wait_for_turn`, `interrupt_chat`, `respond_to_input`, `archive_chat`, `wait_on_background`, `task_status`, `cancel_task` |
| **Rich Visuals & Images** | `show_visual` (sandboxed Luau UI, charts, tables, 2D canvas, interactive 3D scenes & GLSL shaders), `show_image` |
| **Remote Commands** | `run_command`, `command_output`, `stop_command`, `list_commands` |
| **Plugins, Templates & Themes** | `create_plugin`, `list_plugins`, `plugin_status`, `install_plugin`, `update_plugin`, `export_plugin`, `list_templates`, `create_template`, `use_template`, `template_status`, `delete_template`, `export_template`, `import_template`, `describe_app`, `describe_elements`, `list_themes`, `get_theme`, `create_theme`, `update_theme`, `delete_theme`, `use_theme` |
| **External MCP & Multiplayer** | `list_mcp_servers`, `request_mcp_change`, `mcp_tools`, `mcp_call`, `list_shared_chats`, `get_org_policies` |

For protocol details, IPC token rotation, and `CIELON_SIDE_CHATS_ONLY`, see [Cielon MCP Server Internals](../mcp.md).

---

## Key environment variables

| Variable | Purpose |
| --- | --- |
| `CIELON_DATA_DIR` | Override profile & store directory (ignored in Community, which pins `~/.cielon-community`) |
| `CIELON_IPC_PORT` | Override loopback IPC port (defaults: `27684` Standard, `27674` Community, `27664` Self-hosted, `27881` Dev) |
| `CIELON_EDGE_URL` | Target Cielon Edge server URL (default `https://edge.cielon.dev`) |
| `CIELON_AUTH_MODE` | Authentication mode (`native`, `workos`, or `dev`) |
| `CIELON_EDGE_TOKEN` | Explicit development bearer token (enables `dev` mode against a local test Edge) |
| `CIELON_MODEL_RATES_URL` | Custom `models.dev` JSON URL, or `off` to disable network rate fetches |
| `CIELON_ZGX_ENGINE_PORT` / `_DATA` / `_HOME` | Run a throwaway engine during desktop development |
| `CIELON_ZGX_MOCK=1` | Enable the simulated Mock agent in the desktop model picker |

---

## Mobile companion apps (iOS & Android)

Cielon includes native **iOS** (Swift / UIKit in `apps/ios/`) and **Android** (Kotlin / Jetpack Compose in `apps/android/`) clients built on a shared Rust mobile core (`crates/mobile` via UniFFI).

- Phones act as **peer devices** over your Cielon Edge: no agent runs on the phone, while Rust handles CRDT sync, markdown layout, virtualization, and terminal emulation (`cielon-term` + `cielon-term-link`).
- From your phone you can browse projects and threads, stream transcripts live, queue prompts or steers, answer approvals/questions, inspect subagents and side chats, and attach to host terminals.
- See [Cielon for iOS](../../apps/ios/README.md) and [Cielon for Android](../../apps/android/README.md) for Xcode and Gradle build steps.
