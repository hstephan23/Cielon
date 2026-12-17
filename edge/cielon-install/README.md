# Self-Hosted Cielon Installer for macOS

This Cloudflare Worker serves the signed-in team install page (`/`), verified Ruby installer (`/install.rb`), signed update feed (`/updates/manifest.json`), and authenticated DMG/update downloads backed by a private R2 bucket and a service binding to your self-hosted `zeron-edge` Worker.

## Publishing via GitHub Actions

Use `.github/workflows/mac-team-release.yml` by either:
- Pushing a stable release tag (`git tag v0.3.37 && git push origin v0.3.37`), or
- Running **Actions → Mac Team Release → Run workflow** (leave `version` blank to auto-bump the patch version from the live release).

### Required GitHub Actions Secrets (`team-release` environment)

- `CLOUDFLARE_API_TOKEN` — Scoped Cloudflare API token (`Workers Scripts: Edit`, `Workers R2 Storage: Edit`, `Account Settings: Read`)
- `CLOUDFLARE_ACCOUNT_ID` — Cloudflare account ID
- `CIELON_RELEASE_ED25519_PEM` — Ed25519 private signing key (PEM); the build derives the matching public key automatically and verifies it matches the live manifest before compiling
- `CIELON_INSTALL_ORIGIN` — Live installer Worker origin (`https://...workers.dev`)
- `CIELON_DEFAULT_EDGE_URL` — Self-hosted Edge Worker origin (`https://...workers.dev`)
- `CIELON_DEFAULT_WORKOS_CLIENT_ID` — WorkOS AuthKit client ID
- `CIELON_TEAM_ORG_ID` — WorkOS organization ID required for downloads
- `CIELON_INSTALL_BUCKET` — Private R2 bucket name storing Mac DMGs and update archives
- `CIELON_SELFHOST_BUNDLE_ID` — macOS bundle identifier (e.g. `com.example.cielon`)
- `CIELON_SELFHOST_APP_ID` — macOS Application Support folder ID (optional; preserves existing desktop preferences)
- `CIELON_SELFHOST_FRAME_AUTOSAVE` — macOS window frame autosave key (optional)

## Running locally

```sh
node --test edge/cielon-install/download.test.mjs
ruby edge/cielon-install/install_test.rb
```
