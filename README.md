# Cielon

<img src="dist/icon/cielon-macos-tile.png" alt="" width="96" height="96" align="right">

**Build together. With any agent. From anywhere.**

Cielon is a free, open-source, local-first desktop app for working with AI coding agents. Start a session on your computer without an account, switch agents inside the same thread, track your estimated API spend, and collaborate with teammates through Viewers, Team Notes, Consented Request Control, and Fork & Propose.

Cielon is an independent fork of [Zeron](https://github.com/zeronsh/zeron). Thank you to Wing and the Zeron contributors for making this project possible.

[cielon.dev](https://cielon.dev) · [Documentation](https://cielon.dev/docs) ([in repo](docs/README.md)) · [Install Cielon Community for Mac](https://cielon.dev/community) · [Self-Host Edge](docs/guides/self-hosting.md)

*English | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

## Highlights

- **12 built-in agents + ACP Registry:** Drive Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Oh My Pi, Antigravity, Muse Code, and fx — plus any [Agent Client Protocol (ACP)](docs/guides/agents.md#adding-acp-registry--custom-agents) agent — and switch agents mid-thread with context carried over.
- **Local-first with optional accountless teams:** Start in **Personal (Local)** mode with zero account required. Create or join **accountless Ed25519 teams** via invite links on `edge.cielon.dev` or your own self-hosted Edge, with E2EE device pairing and mobile sync.
- **Safe multiplayer:** Invite teammates as **Viewers** first, keep **Team Notes** out of agent context until you click **Review in composer**, grant **1 turn / 15m / session** control with owner-only approvals on local machines, or **Fork & Propose** changes back privately.
- **Built for power users:** Split chats (up to 6 panes), **Cielon Liquid** glass UI, 19 built-in theme families + VS Code theme import, signed plugins, Ghostty terminals with P2P remote links, embedded browser with element annotations, on-device dictation, and **Settings → Usage** past & future API cost graphs.
- **Headless & Cloud ready:** Run `cielon headless` on a Linux VPS, call `cielon tool` / `cielon mcp` from scripts and agents, or self-host Cloud sandboxes on Boat, GCP GCE, or **GCP Firecracker KVM microVMs**.

## How a shared session works

Invite a teammate as a **Viewer**. They can read the full thread and leave **Team Notes** without sending anything to the agent.

While Claude Code is adding retries to a checkout flow, a teammate spots a risk:

> What if the payment went through and only the response got lost? Could a retry charge the customer twice?

Choose **Review in composer** to copy the note into a draft, refine it into a test request like *“Simulate a lost response and verify that retrying charges the customer only once,”* and send it to Claude Code — or switch to Codex in the same thread.

When you want someone to take a turn driving, grant temporary **Consented Request Control** (1 turn, 15 minutes, or this session) or promote them to **Driver**. On a local computer, prompts run under your AI account, direct peer file/terminal access stays disabled, and **only you can respond to approval requests**.

## Install Cielon Community for Mac

Pre-built **Cielon Community** releases run on Apple silicon Macs (macOS 13+) with no account required and install cleanly alongside Team or source builds:

- Visit **[cielon.dev/community](https://cielon.dev/community)** for the SHA-256 pinned Terminal installer and signed auto-updates.
- Or build a local Community DMG yourself: see [community/README.md](community/README.md#build-a-local-preview).

## Run Cielon from source

Install the [prerequisites for your platform](CONTRIBUTORS.md#setup) (Rust 1.85+; Zig 0.16 on macOS; desktop libs on Linux; MSVC/CMake on Windows), then build the engine and launch the desktop app. The engine’s internal Cargo package is still named `zeron`.

```sh
git clone https://github.com/hstephan23/Cielon.git cielon
cd cielon
cargo build -p zeron --bin cielon-engine
cd apps/zgx
cargo run --release
```

To try a simulated agent without API keys, set `ZERON_ZGX_MOCK=1` before launching. See the [Getting Started guide](docs/guides/getting-started.md) and [desktop guide](apps/zgx/README.md#running-it) for more options.

### Headless mode on Linux

Start the engine without a window using a separate data directory and port so it can run alongside an installed copy:

```sh
CIELON_DATA_DIR="$HOME/.cielon-headless" CIELON_IPC_PORT=27700 cargo run -p zeron --bin cielon -- headless
```

## Documentation

Browse the full documentation at **[cielon.dev/docs](https://cielon.dev/docs)** or directly in [`docs/README.md`](docs/README.md):

- [Getting Started](docs/guides/getting-started.md) — Editions, Mac Community install, and building from source
- [AI Coding Agents](docs/guides/agents.md) — 12 built-in agents, ACP Registry, multi-account slots, and mid-thread switching
- [Workspace & Shortcuts](docs/guides/workspace.md) — Split chats, composer, Ghostty terminals, browser annotations, dictation, and shortcuts
- [Multiplayer & Sharing](docs/guides/multiplayer.md) — Viewers, Team Notes, Consented Request Control, Fork & Propose, and security rules
- [Accountless Teams](docs/guides/accountless-teams.md) — Ed25519 identity, invite links, recovery keys, E2EE pairing, and multi-edge routing
- [Customization](docs/guides/customization.md) — Cielon Liquid, templates, safe mode, VS Code themes, and signed plugins
- [Cloud & API Usage](docs/guides/cloud-and-usage.md) — Past & future API cost graphs, `models.dev` fallback, and Cloud sandboxes
- [CLI, MCP & Headless](docs/guides/cli-and-mcp.md) — `cielon` commands, `cielon tool`/`mcp`, Linux daemon, and iOS/Android companions
- [Self-Hosting Edge & Cloud](docs/guides/self-hosting.md) — Minimal `AUTH_MODE=native` Edge, full WorkOS + Vault, and GCP / Firecracker microVMs

## Contributing

[Report a Cielon issue](https://github.com/hstephan23/Cielon/issues) or suggest an improvement. See the [contributing guide](CONTRIBUTORS.md) and [architecture overview](ARCHITECTURE.md).

[MIT License](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)
