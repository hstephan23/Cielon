# Getting Started

Cielon is a local-first, open-source desktop workspace for working with AI coding agents. You can start completely locally without creating an account, switch agents inside the same conversation thread, and optionally collaborate with teammates or follow sessions from another device.

## Choose an edition

Cielon is built from the same codebase in four configurations. Installed editions use isolated bundle identifiers, data directories, settings folders, and loopback ports so you can keep them side by side without conflicts.

| Aspect | Community | Standard / Team | Private Self-Hosted | Source / Dev Build |
| --- | --- | --- | --- | --- |
| **Platforms** | Apple silicon Mac (macOS 13+), Windows 10/11 x64 | macOS 13+ (Apple silicon), Linux, Windows | macOS 13+ (Apple silicon), Windows 10/11 x64 | macOS, Linux, Windows |
| **App name & bundle ID** | `Cielon Community.app` / `Cielon Community` (`dev.cielon.community`) | `Cielon.app` (`dev.cielon.app`) | `Cielon.app` (`dev.cielon.selfhost` or custom) | `cielon-zgx` + `cielon-engine` |
| **Profile data directory** | `~/.cielon-community` (`%LOCALAPPDATA%\Cielon Community` on Windows) | `~/.cielon-app` (`%LOCALAPPDATA%\Cielon` on Windows) | `~/.cielon` (`%LOCALAPPDATA%\Cielon Selfhost` on Windows) | `~/.cielon-dev` |
| **Loopback IPC port** | `27674` | `27684` | `27664` | `27881` |
| **Default collaboration** | Personal (Local) + Accountless Ed25519 Teams | WorkOS Team or Accountless Teams | Self-hosted WorkOS Edge | Local-only by default |
| **Hosted Cloud runners** | Not included | Supported | Supported (your Edge & Vault) | Optional (with configured Edge) |
| **Auto-updates** | Signed GitHub Releases (Stable) | Release channels (Stable / Beta) | Private signed origin | Manual rebuild |

> [!NOTE]
> **Community includes multiplayer and mobile sync.** Cielon Community starts in **Personal (Local)** mode with no account, and also includes accountless Ed25519 teams (invite links, Viewer/Driver sharing, Team Notes, Consented Request Control, Fork & Propose, and E2EE device pairing) via password-gated `edge.cielon.dev` or your own self-hosted Cielon Edge. WorkOS sign-in and hosted Cloud runners stay separate in the Team edition.

---

## Install Cielon Community (Mac & Windows x64)

Pre-built **Cielon Community** releases target **Apple silicon Macs (macOS 13+)** and **Windows 10/11 x64**.

1. Visit **[cielon.dev/community](https://cielon.dev/community)**, select **macOS** or **Windows**, and copy the SHA-256 pinned install command.
2. **macOS:** Paste into Terminal and press Enter. `/community/install.rb` runs without `sudo`, verifies the DMG SHA-256, `CFBundleIdentifier` (`dev.cielon.community`), code signature, `CDHash`, and package manifest, and installs `Cielon Community.app` into `/Applications` (or `~/Applications`).
3. **Windows x64:** Paste into Windows PowerShell or Windows Terminal and press Enter. `/community/install.ps1` runs without Administrator privileges, verifies the setup SHA-256, runs the per-user Inno Setup installer into `%LOCALAPPDATA%\Programs\Cielon Community`, verifies `--verify-package` and `--version`, and launches **Cielon Community**.

> [!TIP]
> **Why the verified shell installer?** Unnotarized macOS builds avoid browser quarantine via Terminal, and unsigned Windows preview builds are SHA-256 verified end-to-end before launching.

### Automatic updates

Cielon Community checks the latest stable GitHub Release (`cielon-community-macos-arm64.json` on Mac, `cielon-community-windows-x86_64.json` on Windows) without account credentials, verifies the Ed25519 signature against the compiled-in public key, validates archive/binary digests and package contents, and swaps the installation atomically on restart or quit.

### Coexistence with Team or dev builds

Community keeps its profile in `~/.cielon-community` (macOS) or `%LOCALAPPDATA%\Cielon Community` (Windows), its AUMID/bundle ID as `dev.cielon.community`, and its loopback engine on port `27674`. It leaves `cielon://` URL handlers registered to the standard/Team app untouched, so you can safely install Community alongside Team or source builds.

---

## Build from source

Source builds run on **macOS (Apple silicon, macOS 13+)**, **Linux (`x86_64`, `aarch64`)**, and **Windows (`x86_64`, `arm64`)**.

### Prerequisites

Install Rust **1.85+** (edition 2024; pinned automatically by `rust-toolchain.toml`), plus your platform dependencies:

- **macOS:** Xcode Command Line Tools and **Zig 0.16** (`brew install zig@0.16`, used to build Ghostty for the companion terminal; cached in `~/Library/Caches/zgx-ghostty` after the first ~6-minute build). Set `ZIG=/path/to/zig` if installed elsewhere.
- **Linux (Debian/Ubuntu):**
  ```sh
  sudo apt-get install -y libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
    libx11-dev libxcb1-dev libx11-xcb-dev libfontconfig1-dev libfreetype-dev \
    libasound2-dev libvulkan-dev pkg-config cmake libwebkit2gtk-4.1-dev libjson-glib-dev
  ```
- **Windows:** MSVC Rust toolchain, Visual Studio C++ Build Tools, Windows SDK, CMake, and Git for Windows (ARM64 also needs LLVM/`clang` on `PATH`). See the [Windows development reference](../reference/windows-development.md).

### Clone, build, and launch

Cielon uses two Cargo workspaces: the root workspace builds the Rust engine (`cielon-engine`, package `cielon`), and `apps/zgx` builds the desktop interface.

```sh
git clone https://github.com/hstephan23/Cielon.git cielon
cd cielon

# 1. Build the background engine
cargo build -p cielon --bin cielon-engine

# 2. Launch the desktop app
cd apps/zgx
cargo run --release
```

Useful launch flags during development:

```sh
cargo run --release -- main        # Jump straight to the main window
cargo run --release -- onboarding  # Open onboarding flow directly
cargo run --release -- gallery     # Component design-system workbench (light + dark)
CIELON_ZGX_MOCK=1 cargo run --release -- main  # Include the simulated Mock agent
```

> [!IMPORTANT]
> Development builds default to `~/.cielon-dev` on port `27881` and refuse to attach to installed production profiles or ports (`27684`, `27674`, `27664`) unless you explicitly pass `CIELON_ZGX_ENGINE_PRODUCTION=1`.

### Build a local Mac Community package

On an Apple silicon Mac with Python 3 and `dmgbuild` installed:

```sh
CIELON_COMMUNITY=1 ./scripts/package-zgx-macos.sh
(cd target/package-community && shasum -a 256 -c SHA256SUMS)
"target/package-community/Cielon Community.app/Contents/MacOS/cielon" --verify-package
```

For Linux and Windows packaging scripts, see `scripts/package-linux.sh` and `scripts/package-windows.ps1`.

---

## First launch & Personal (Local) mode

1. On first launch, choose **Get started on this Mac** (or **Skip sign-in**) to enter **Personal (Local)** mode. Your projects, transcripts, run journals, and uploaded attachments stay in `{data_dir}/profiles/local/` and no online sync transports open.
2. Pick your initial **Appearance** (light/dark, frosted glass or opaque, and template such as **Cielon v3** or **Cielon Liquid**).
3. Connect one or more AI coding agents under **Settings → Providers** (or detect CLIs already installed on your machine).
4. Add a local folder as a **Space** (`⌘⇧N` / `Ctrl+Shift+N`), pick an agent and model (`⌘/` / `Ctrl+/`), and start your first session (`⌘N` / `Ctrl+N`).

> [!NOTE]
> **Engine stays alive when you close the window.** The desktop app connects over localhost IPC to a detached `cielon-engine` process. Closing or quitting the desktop window leaves running agent turns and terminal PTYs alive in the background, and desktop notifications continue to arrive.

---

## Next steps

- Configure your coding agents in **[AI Coding Agents](agents.md)**
- Learn split panes, terminals, dictation, and shortcuts in **[Workspace & Shortcuts](workspace.md)**
- Share a session safely with teammates in **[Multiplayer & Sharing](multiplayer.md)** or **[Accountless Teams](accountless-teams.md)**
- Run Cielon on an always-on Linux server in **[CLI, MCP & Headless](cli-and-mcp.md)**
