# Self-Hosted Cielon Installer (macOS & Windows)

This Cloudflare Worker serves the signed-in team install page (`/`) with an OS switcher, verified Ruby (`/install.rb`) and PowerShell (`/install.ps1`) installers, signed update feeds (`/updates/manifest.json` and `/updates/manifest-windows-x86_64.json`), and authenticated DMG/setup/update downloads backed by a private R2 bucket and a service binding to your self-hosted `cielon-edge` Worker.

## Publishing via GitHub Actions

Use `.github/workflows/mac-team-release.yml` (**Team Release**) by either:
- Pushing a stable release tag (`git tag v0.3.37 && git push origin v0.3.37`), or
- Running **Actions → Team Release → Run workflow** (leave `version` blank to auto-bump the patch version from the live releases).

The workflow runs `plan` (`ubuntu-latest`) → `build-macos` (`macos-15`) + `build-windows` (`windows-2022`) in parallel → `publish` (`ubuntu-latest`), reusing the existing `team-release` environment secrets (zero new secrets required).

### Required GitHub Actions Secrets (`team-release` environment)

- `CLOUDFLARE_API_TOKEN` — Scoped Cloudflare API token (`Workers Scripts: Edit`, `Workers R2 Storage: Edit`, `Account Settings: Read`)
- `CLOUDFLARE_ACCOUNT_ID` — Cloudflare account ID
- `CIELON_RELEASE_ED25519_PEM` — Ed25519 private signing key (PEM); the build derives the matching public key automatically and verifies it matches the live manifests before compiling
- `CIELON_INSTALL_ORIGIN` — Live installer Worker origin (`https://...workers.dev`)
- `CIELON_DEFAULT_EDGE_URL` — Self-hosted Edge Worker origin (`https://...workers.dev`)
- `CIELON_DEFAULT_WORKOS_CLIENT_ID` — WorkOS AuthKit client ID
- `CIELON_TEAM_ORG_ID` — WorkOS organization ID required for downloads
- `CIELON_INSTALL_BUCKET` — Private R2 bucket name storing Mac & Windows installers and update archives
- `CIELON_SELFHOST_BUNDLE_ID` — macOS bundle identifier (e.g. `com.example.cielon`)
- `CIELON_SELFHOST_APP_ID` — macOS Application Support folder ID (optional; preserves existing desktop preferences)
- `CIELON_SELFHOST_FRAME_AUTOSAVE` — macOS window frame autosave key (optional)

## Running locally

```sh
node --test edge/cielon-install/download.test.mjs
ruby edge/cielon-install/install_test.rb
pwsh -NoProfile -File edge/cielon-install/install_test.ps1
```
