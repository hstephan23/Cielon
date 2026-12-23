# Cielon Community (macOS & Windows x64)

Community is a local-first edition for Apple silicon Macs (macOS 13+) and Windows 10/11 x64 PCs. You start in Personal (Local) mode without creating an account — projects and history live on your machine. Whenever you want multiplayer sharing or mobile sync, use the sidebar switcher to create an accountless Ed25519 team on `edge.cielon.dev` (password-gated for new team creation) or your own self-hosted Cielon Edge, or join an existing team with an invite link. Coding agents send requests to their own services and may require an account. WorkOS team sign-in and hosted Cloud runners remain separate in the Team edition.

You can keep Community alongside Team or source builds:
- **macOS:** installs as `Cielon Community.app` (`dev.cielon.community`), profile `~/.cielon-community`, UI settings in `~/Library/Application Support/cielon-community`, loopback port `27674`, leaving `cielon://` handlers untouched.
- **Windows x64:** installs per-user into `%LOCALAPPDATA%\Programs\Cielon Community` (AUMID `dev.cielon.community`, separate Uninstall GUID), profile `%LOCALAPPDATA%\Cielon Community`, loopback port `27674`, leaving Team `Cielon` and `HKCU\Software\Classes\cielon` untouched.

## Build a local preview

### macOS (Apple silicon)

Use an Apple silicon Mac with Rust, the Apple command line tools, Python 3 and `dmgbuild`. See the [desktop build instructions](../apps/zgx/README.md#running-it) for the optional terminal dependency. From the repository root, run

```sh
CIELON_COMMUNITY=1 ./scripts/package-zgx-macos.sh
(cd target/package-community && shasum -a 256 -c SHA256SUMS)
"target/package-community/Cielon Community.app/Contents/MacOS/cielon" --verify-package
```

### Windows x64

On Windows 10/11 x64 with MSVC Rust, Visual Studio C++ Build Tools, CMake, and Inno Setup 6 (`winget install JRSoftware.InnoSetup`):

```powershell
./scripts/package-windows.ps1 -Community
```

This builds `apps/cielon` and `apps/zgx` with `--features community`, verifies `--verify-package` and the embedded Community public key (`crates/update/src/community.pub`), and outputs `cielon-community-<version>-windows-x86_64.zip` and `cielon-community-<version>-windows-x86_64-setup.exe` under `target/package-community/`.

Open the app in `target/package-community` (or run the setup installer). Choose **Stay local on this computer**, select an appearance, and connect an agent. Local builds do not need a release signing key.

## Verification

```sh
cargo test --locked -p cielon-cli --features community --lib
cargo test --locked -p cielon-update --features community --lib community::
(cd apps/zgx && cargo test --locked --features community --bin cielon-zgx community_)
(cd apps/zgx && zgx test ui "Community starts local")
node --test community/link-site.test.mjs
node --test apps/cielon-site/changelog/worker.test.mjs
ruby community/install_test.rb
```

On Windows, also run `./community/install_test.ps1` (with `CIELON_SETUP` and `CIELON_WIN_MANIFEST` for full silent install/uninstall + protocol isolation verification).

## Maintainer release process

### Publishing via GitHub Actions

Use [.github/workflows/mac-community-release.yml](../.github/workflows/mac-community-release.yml) (**Community Release (macOS + Windows)**) by either:
- Pushing a stable release tag (`git tag community-v0.1.23 && git push origin community-v0.1.23`), or
- Running **Actions → Community Release (macOS + Windows) → Run workflow** (leave `version` blank to auto-bump the patch version from the latest published release).

The workflow runs `plan`, builds + signs + tests macOS (`macos-15`) and Windows x64 (`windows-2022`) in parallel, then verifies and publishes both platforms under one `community-v<version>` GitHub Release and updates `cielon.dev/community` live (both `/community/install.rb` and `/community/install.ps1`).

Required GitHub Actions secrets (`community-release` environment):
- `CIELON_COMMUNITY_ED25519_PEM` — Ed25519 private signing key (PEM) matching `crates/update/src/community.pub`.
- `CIELON_CHANGELOG_KEY` — Shared HMAC key already configured for `cielon.dev`, used to publish both verified Community manifests to `PUT https://cielon.dev/api/community-release` so `cielon.dev/community` updates automatically.
- Optional Apple signing secrets (`MACOS_CERT_P12`, `MACOS_CERT_PASSWORD`, `AC_API_KEY_P8`, `AC_API_KEY_ID`, `AC_API_ISSUER_ID`). When omitted, macOS releases build and sign ad hoc (`notarized: false`).

### Signing locally

- **macOS:** `node community/sign.mjs` (or `--ad-hoc`) writes `target/package-community/cielon-community-macos-arm64.json`.
- **Windows x64:** `node community/sign.mjs --windows` (pass `--signed` when Authenticode-signed) writes `target/package-community/cielon-community-windows-x86_64.json`.
- The private Ed25519 key belongs at `~/.config/cielon-community/release-ed25519.pem` with mode `0600` on Unix. Keep an encrypted backup. Only the public key in `crates/update/src/community.pub` is distributed.
- Once a release is public, `node community/link-site.mjs` (or `--ad-hoc`) updates `apps/cielon-site/index.html` and the bundled signed fallbacks in `apps/cielon-site/community/bundled-release.mjs` before deploying [cielon.dev](../apps/cielon-site/README.md). Subsequent CI releases update `cielon.dev/community` live via `PUT /api/community-release` without needing another site deploy.
