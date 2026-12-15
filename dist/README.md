# Packaging

Releases ship the **zgx** desktop app (`apps/zgx`, built with `--features beta`)
alongside `cielon-engine` built from the same commit (`.github/workflows/release.yml`
→ `.github/workflows/zgx-build.yml`). Each platform packages `ui/` and
`plugins-builtin/` beside the binary so templates inherit from Cielon's scripts.
The engine must be built with `LUAU_CXXFLAGS=-DNDEBUG` (release scripts refuse
an engine compiled with Luau asserts).

## Linux

```sh
LUAU_CXXFLAGS=-DNDEBUG cargo build --release --locked -p zeron --bin cielon-engine
ZGX_VERSION="$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')" \
ZGX_ENGINE="$PWD/target/release/cielon-engine" \
  scripts/package-linux.sh
```

Produces `target/package/cielon-<version>-linux-<arch>.tar.gz` containing:

- `cielon` — the ZGX desktop app and CLI dispatcher (`cielon headless` and other
  engine subcommands hand off to `cielon-engine` beside it)
- `cielon-engine` — the background engine binary
- `ui/` and `plugins-builtin/` — Cielon's Luau interface and built-in plugins
- `cielon.desktop` — XDG desktop entry template (`Exec=cielon` for packagers;
  the installers rewrite `Exec`, `TryExec`, and `Icon` to absolute paths under
  `~/.zeron/app/current`, since `~/.local/bin` is often not on a desktop
  session's `PATH`)
- `cielon.png` — 1024×1024 Cielon app icon (`scripts/make-app-icons.py`)
- `install.sh` — installs into `~/.zeron/app/<version>` behind a `current`
  symlink (the curl installer's layout, which the in-app updater manages),
  links `~/.local/bin/cielon` to it, and writes the desktop entry and icon under
  `$XDG_DATA_HOME` (default `~/.local/share`). The curl installer does the same
  from the extracted tarball; `scripts/test-linux-desktop-entry.sh` checks both

Without `ZGX_VERSION` / `ZGX_ENGINE`, `scripts/package-linux.sh` packages the
standalone `apps/zeron` CLI/engine binaries (`PROFILE=debug` for a fast CI
smoke package).

## macOS

Requires a macOS host (Apple silicon, macOS 13+ minimum) and **Zig 0.16**
(`brew install zig@0.16`, for Ghostty terminals in `apps/zgx`):

```sh
LUAU_CXXFLAGS=-DNDEBUG cargo build --release --locked -p zeron --bin cielon-engine
ZGX_VERSION="$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')" \
ZGX_ENGINE="$PWD/target/release/cielon-engine" \
  scripts/package-zgx-macos.sh
```

Produces, under `target/package-zgx/`:

- `Cielon.app` — with `Contents/MacOS/cielon` (the ZGX app),
  `Contents/MacOS/Cielon Engine` (the engine helper), and
  `Contents/Resources/{ui,plugins-builtin,cielon.icns,Assets.car,licenses}`
- `cielon-<version>-macos-<arch>.dmg` — distributable disk image
- `cielon-<version>-macos-<arch>-app.tar.gz` — auto-updater archive

The script runs `scripts/macos-app-icon.sh` (`Assets.car` from
`dist/macos/Cielon.icon` on Xcode 26+, plus `cielon.icns` from
`dist/macos/icon-1024.png`), ad-hoc signs by default, and signs/notarizes when
`CODESIGN_IDENTITY` and `NOTARY_KEY_PATH` / `NOTARY_KEY_ID` / `NOTARY_ISSUER_ID`
are set.

## Windows

Requires Inno Setup 6 (`winget install JRSoftware.InnoSetup`):

```powershell
$env:LUAU_CXXFLAGS = '-DNDEBUG'
cargo build --release --locked -p zeron --bin cielon
$version = (Select-String -Path Cargo.toml -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value
./scripts/package-windows.ps1 `
  -ReleasesUrl https://zeron.sh/releases `
  -ZgxVersion $version `
  -ZgxEngine "$PWD\target\release\cielon.exe"
```

Produces, under `target/package/`:

- `cielon-<version>-windows-<arch>-setup.exe` — the per-user installer built
  from `dist/windows/cielon.iss` with Inno Setup 6
- `cielon-<version>-windows-<arch>.zip` — the portable package containing
  `cielon.exe`, `zeron-update.json`, and `beta\<version>\{ui,plugins-builtin,engine\cielon.exe}`
- `cielon-<version>-windows-<arch>.exe` — the standalone executable for legacy
  in-place updaters (on first run it fetches the matching zip to populate its
  version folder; omitted on beta builds)

Omitting `-ZgxVersion` / `-ZgxEngine` packages the standalone `apps/zeron`
CLI/engine binary (exercised by Windows CI installer/CLI smoke tests via
`scripts/test-windows-installer.ps1`).
