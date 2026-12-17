# Cielon Community for Mac

Community is a local edition for Apple silicon and macOS 13 or later. You can start a workspace without joining an organization. Projects and history live on this Mac. Coding agents can send requests to their own services and may require an account. Shared teams, other devices and hosted runners require the separate signed-in edition.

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
cargo test --locked -p zeron-cli --features community --lib
cargo test --locked -p zeron-update --features community --lib community::
(cd apps/zgx && cargo test --locked --features community --bin zeron-zgx community_)
(cd apps/zgx && zgx test ui "Community starts local")
node --test community/link-site.test.mjs
```

## Maintainer release process

1. Set `VERSION` to a stable `x.y.z`. Build with `CIELON_COMMUNITY=1` as above, using the Developer ID Application identity in `CODESIGN_IDENTITY`. Supply `NOTARY_KEY_PATH`, `NOTARY_KEY_ID` and `NOTARY_ISSUER_ID` to notarize and staple the application and disk image. Keep these credentials out of Git.
2. Run `node community/sign.mjs` with Node.js 22 or newer. This checks code signing, stapling and the packaged archive before signing the update manifest. It writes `target/package-community/cielon-community-macos-arm64.json`. The private Ed25519 key belongs at `~/.config/cielon-community/release-ed25519.pem` with mode `0600`. Keep an encrypted backup. Only the public key in `crates/update/src/community.pub` is distributed. `init-key.mjs` is a one-time bootstrap for a new fork. Changing the key breaks compatibility with existing installations.
3. Exercise the actual update with the test below. It uses a temporary application, runs a local HTTP server and checks for mismatched edition, rollback and tampering. For an ad hoc build on the maintainer's Mac, use a disposable fixture instead of production metadata.

```sh
receipt_dir="$(mktemp -d)"
node community/sign.mjs --test-receipt "$receipt_dir/test.json"
CIELON_TEST_RECEIPT="$receipt_dir/test.json" cargo test --locked -p zeron-update --features community --lib community::tests::packaged_upgrade -- --ignored
rm "$receipt_dir/test.json"
rmdir "$receipt_dir"
```

4. After release approval, use a GitHub Release tagged `community-v<VERSION>` in `hstephan23/Cielon`. Attach the notarized DMG, the matching `-app.tar.gz`, the signed `cielon-community-macos-arm64.json` and `SHA256SUMS`. Never distribute test receipts or private keys. Mark previews as prereleases. The automatic updater checks GitHub's latest stable release and downloads the versioned archive from the matching tag. It verifies the signed metadata, archive length, digest, bundle identity, version, code directory hash and package contents before installing.
5. Once the installer is public, run `node community/link-site.mjs`. This checks the release tag, asset URL and digest against the signed and stapled DMG before updating the source for [cielon.dev](../apps/cielon-site/README.md). Review the change before deploying the site. These scripts do not create a GitHub release or deploy anything.
