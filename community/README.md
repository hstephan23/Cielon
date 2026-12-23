# Cielon Community for Mac

Community is a local-first edition for Apple silicon and macOS 13 or later. You start in Personal (Local) mode without creating an account — projects and history live on this Mac. Whenever you want multiplayer sharing or mobile sync, use the sidebar switcher to create an accountless Ed25519 team on `edge.cielon.dev` (password-gated for new team creation) or your own self-hosted Cielon Edge, or join an existing team with an invite link. Coding agents send requests to their own services and may require an account. WorkOS team sign-in and hosted Cloud runners remain separate in the Team edition.

You can keep both apps installed. Community uses `Cielon Community.app`, bundle ID `dev.cielon.community`, profile `~/.cielon-community`, interface settings in `~/Library/Application Support/cielon-community` and loopback port `27674`. It leaves the existing app's URL handlers in place.

## Build a local preview

Use an Apple silicon Mac with Rust, the Apple command line tools, Python 3 and `dmgbuild`. See the [desktop build instructions](../apps/zgx/README.md#running-it) for the optional terminal dependency. From the repository root, run

```sh
CIELON_COMMUNITY=1 ./scripts/package-zgx-macos.sh
(cd target/package-community && shasum -a 256 -c SHA256SUMS)
"target/package-community/Cielon Community.app/Contents/MacOS/cielon" --verify-package
```

Open the app in `target/package-community` or drag it from the DMG to Applications. Choose **Get started on this Mac**, select an appearance and connect an agent. A local ad hoc build is for testing on the build Mac. The project does not need a release signing key for this step.

## Verification

```sh
cargo test --locked -p cielon-cli --features community --lib
cargo test --locked -p cielon-update --features community --lib community::
(cd apps/zgx && cargo test --locked --features community --bin cielon-zgx community_)
(cd apps/zgx && zgx test ui "Community starts local")
node --test community/link-site.test.mjs
ruby community/install_test.rb
```

## Maintainer release process

### Publishing via GitHub Actions

Use [.github/workflows/mac-community-release.yml](../.github/workflows/mac-community-release.yml) by either:
- Pushing a stable release tag (`git tag community-v0.1.1 && git push origin community-v0.1.1`), or
- Running **Actions → Mac Community Release → Run workflow** (leave `version` blank to auto-bump the patch version from the latest published release).

Required GitHub Actions secrets (`community-release` environment):
- `CIELON_COMMUNITY_ED25519_PEM` — Ed25519 private signing key (PEM) matching `crates/update/src/community.pub`.
- `CIELON_CHANGELOG_KEY` — Shared HMAC key already configured for `cielon.dev`, used to publish the verified Community manifest to `PUT https://cielon.dev/api/community-release` so `cielon.dev/community` updates automatically.
- Optional Apple signing secrets (`MACOS_CERT_P12`, `MACOS_CERT_PASSWORD`, `AC_API_KEY_P8`, `AC_API_KEY_ID`, `AC_API_ISSUER_ID`). When omitted, releases build and sign ad hoc (`notarized: false`) and `cielon.dev/community` serves a SHA-256 pinned Terminal installer that avoids macOS browser quarantine.

### Releasing locally from a Mac

1. Set `VERSION` (or `CIELON_COMMUNITY_VERSION`) to a stable `x.y.z`. Build with `CIELON_COMMUNITY=1 ./scripts/package-zgx-macos.sh`. For notarized builds, also set `CODESIGN_IDENTITY`, `NOTARY_KEY_PATH`, `NOTARY_KEY_ID` and `NOTARY_ISSUER_ID`. Keep credentials out of Git.
2. Run `node community/sign.mjs` (or `node community/sign.mjs --ad-hoc` for ad hoc builds) with Node.js 22 or newer. This checks code signing, DMG integrity and the packaged archive before signing `target/package-community/cielon-community-macos-arm64.json` (including `dmgBytes`, `dmgSha256` and `notarized`). The private Ed25519 key belongs at `~/.config/cielon-community/release-ed25519.pem` with mode `0600`. Keep an encrypted backup. Only the public key in `crates/update/src/community.pub` is distributed. `init-key.mjs` is a one-time bootstrap for a new fork. Changing the key breaks compatibility with existing installations.
3. Exercise the real Ruby installer and automatic upgrade test:

```sh
node community/release.mjs prepare
```

4. Publish a GitHub Release tagged `community-v<VERSION>` in `hstephan23/Cielon` (or run `node community/release.mjs publish`). Attach the DMG, the matching `-app.tar.gz`, the signed `cielon-community-macos-arm64.json` and `SHA256SUMS`. Never distribute test receipts or private keys. Mark previews as prereleases. The automatic updater checks GitHub's latest stable release and downloads the versioned archive from the matching tag. It verifies the signed metadata, archive length, digest, bundle identity, version, code directory hash and package contents before installing.
5. Once the release is public, run `node community/link-site.mjs` (or `node community/link-site.mjs --ad-hoc`) to update `apps/cielon-site/index.html` and the bundled signed fallback in `apps/cielon-site/community/bundled-release.mjs` before deploying [cielon.dev](../apps/cielon-site/README.md). Subsequent CI releases update `cielon.dev/community` live via `PUT /api/community-release` without needing another site deploy.
