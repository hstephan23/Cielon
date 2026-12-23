# Self-Hosted Cielon Installer (macOS & Windows)

This Cloudflare Worker serves the signed-in team install page (`/`) with an OS switcher, verified Ruby (`/install.rb`) and PowerShell (`/install.ps1`) installers, signed update feeds (`/updates/manifest.json` and `/updates/manifest-windows-x86_64.json`), and authenticated DMG/setup/update downloads backed by a private R2 bucket and a service binding to your self-hosted `cielon-edge` Worker.

## Publishing via GitHub Actions

Run **Actions → Team Release → Run workflow** (`.github/workflows/mac-team-release.yml`) and select `platforms`. A stable tag push such as `v0.3.64` builds both platforms. The workflow runs the selected builds in parallel when both are requested.

- **`both`** (default) builds the same version for both platforms. A blank `version` bumps the patch above the higher live version.
- **`windows`** builds only Windows x64. With a blank version, Windows catches up to a newer live macOS version. For example, Windows 0.3.46 catches up to macOS 0.3.63 in one release. If Windows is already current or ahead, its patch increases by one.
- **`macos`** builds only macOS Apple Silicon with the same catch-up rule in reverse.

An explicit stable `x.y.z` or `vx.y.z` must exceed each selected platform's live version. A single build may stay below or match the other platform. A first Windows build can use the existing macOS version. Use `both` and specify a version when neither feed exists (`CIELON_BOOTSTRAP=1`).

For direct CLI use, set `CIELON_RELEASE_PLATFORMS` consistently for `plan`, `verify-bundle` and `publish-bundle`. Set `CIELON_RELEASE_VERSION` to the planned version for signing. Single-platform bundles require the other platform to be live. The publisher verifies its Ed25519-signed manifest, checks the installer version, artifact hash and download URL, and matches the script's SHA-256 against the live install page. It bundles those files unchanged. The manifest signs artifact metadata. The script checksum comes from the HTTPS page.

Both bundle modes run Worker tests and a Wrangler dry run. Publishing uploads only the selected builds to R2, reads them back to check SHA-256, checks both live feeds again for concurrent changes, deploys the Worker and verifies the live endpoints.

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

Local Mac `prepare` and `publish` refresh the Windows files from the live Worker before testing. If Windows has no live feed yet, the Worker still requires locally signed Windows files for its static imports. Use `sign-windows` to generate them or publish the first bundle with `both`. The standalone `sign-macos` step needs no Windows files.

```sh
node --test edge/cielon-install/release.test.mjs edge/cielon-install/download.test.mjs
ruby edge/cielon-install/install_test.rb
pwsh -NoProfile -File edge/cielon-install/install_test.ps1
```
