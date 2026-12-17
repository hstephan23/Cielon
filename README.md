# Cielon

<img src="dist/icon/cielon-macos-tile.png" alt="" width="96" height="96" align="right">

**Build together. With any agent. From anywhere.**

Cielon is a free, open-source desktop app for working with AI coding agents. Start a session on your computer, invite a teammate to review it, and switch agents without starting a new thread.

Cielon is an independent fork of [Zeron](https://github.com/zeronsh/zeron). Thank you to Wing and the Zeron contributors for making this project possible.

[cielon.dev](https://cielon.dev) · [Build Cielon Community for Mac](community/README.md#build-a-local-preview)

*English | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

## How a shared session works

If your organization allows sharing, invite a teammate as a **Viewer**. They can read the full thread and leave comments without sending anything to the agent.

While Claude Code is adding retries to a checkout flow, a teammate spots a risk.

> What if the payment went through and only the response got lost? Could a retry charge the customer twice?

Choose **Review in composer** to copy the comment into a draft. You could turn it into a test request like *“Simulate a lost response and verify that retrying charges the customer only once.”* Send it to Claude Code or switch to Codex in the same thread.

If you grant someone **Driver** access to a local session, they can send prompts using your AI account. The agent can run commands and change files on your computer. Only you can respond to approval requests.

## Run Cielon from source

Install the [prerequisites for your platform](CONTRIBUTORS.md#setup), then build the engine and launch the desktop app. The engine’s internal Cargo package is still named `zeron`.

```sh
git clone https://github.com/hstephan23/Cielon.git cielon
cd cielon
cargo build -p zeron --bin cielon-engine
cd apps/zgx
cargo run --release
```

To try a simulated agent, set `ZERON_ZGX_MOCK=1` before launching the app. See the [desktop guide](apps/zgx/README.md#running-it) for more options.

### Headless mode on Linux

From the repository root, start the engine without a window. This example uses a separate data directory and port so it can run alongside an installed copy.

```sh
CIELON_DATA_DIR="$HOME/.cielon-headless" CIELON_IPC_PORT=27700 cargo run -p zeron --bin cielon -- headless
```

## Local use and optional sync

You can work locally without a Cielon account. Your agent may require its own account and internet access. Supported agents include Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Oh My Pi, Antigravity, Muse Code and fx.

With sync enabled, you can follow a session from another device. Only sign in on devices you trust. Devices on the same account can read and write each other's workspace files. Source builds run locally. Sign-in requires a [configured Cielon service](apps/zgx/README.md#running-it).

## Contributing

[Report a Cielon issue](https://github.com/hstephan23/Cielon/issues) or suggest an improvement. See the [contributing guide](CONTRIBUTORS.md) and [architecture overview](ARCHITECTURE.md).

[MIT License](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)
