//! Signed, stable-only releases for self-hosted Mac and Windows x64 apps. The
//! anonymous check exposes the same version as the install page. Only the
//! pinned Worker can receive an access token, and only when a newer build is
//! needed.
use super::*;
use anyhow::ensure;
use ring::signature::{ED25519, UnparsedPublicKey};

const ORIGIN: &str = match option_env!("CIELON_SELFHOST_INSTALL_ORIGIN") {
    Some(url) => url,
    None => "",
};
const KEY: &str = match option_env!("CIELON_SELFHOST_UPDATE_PUBKEY") {
    Some(key) => key,
    None => "",
};
#[cfg(target_os = "macos")]
const BUNDLE_ID: &str = super::LAUNCHD_LABEL;
#[cfg(any(windows, test))]
const WINDOWS_EDITION: &str = "selfhost-windows-x86_64";
#[cfg(windows)]
const WINDOWS_MANIFEST: &str = "manifest-windows-x86_64.json";
const RECEIPT: &str = "release.json";
#[cfg(windows)]
const MAX_ZIP_ENTRIES: usize = 50_000;
#[cfg(windows)]
const MAX_ZIP_EXTRACTED_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Deserialize)]
struct Envelope {
    payload: String,
    signature: String,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Deserialize)]
struct Release {
    #[serde(flatten)]
    manifest: Manifest,
    bytes: u64,
    sha256: String,
    cdhash: String,
}

#[cfg(any(windows, test))]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WindowsRelease {
    edition: String,
    #[serde(flatten)]
    manifest: Manifest,
    minimum_windows: String,
    bytes: u64,
    sha256: String,
    setup_bytes: u64,
    setup_sha256: String,
    exe_sha256: String,
    manifest_sha256: String,
    #[allow(dead_code)]
    signed: bool,
}

pub(super) fn is_desktop_install(install: &InstallKind) -> bool {
    match install {
        InstallKind::MacApp { .. } => cfg!(target_os = "macos"),
        #[cfg(windows)]
        InstallKind::WindowsPortable { .. } => true,
        _ => false,
    }
}

pub fn windows_zip_artifact(version: &str) -> String {
    format!("cielon-{version}-windows-x86_64.zip")
}

fn updates_base() -> anyhow::Result<String> {
    let origin = ORIGIN.trim().trim_end_matches('/');
    ensure!(
        origin.starts_with("https://"),
        "self-hosted update origin is not configured"
    );
    Ok(format!("{origin}/updates"))
}

fn verify_envelope(body: &[u8], key: &str) -> anyhow::Result<String> {
    let envelope: Envelope = serde_json::from_slice(body)?;
    let key_bytes = hex::decode(key.trim())?;
    ensure!(key_bytes.len() == 32, "invalid Cielon release verification key");
    UnparsedPublicKey::new(&ED25519, key_bytes)
        .verify(
            envelope.payload.as_bytes(),
            &hex::decode(envelope.signature)?,
        )
        .map_err(|_| anyhow::anyhow!("invalid Cielon release signature"))?;
    Ok(envelope.payload)
}

fn valid_stable_semver(version: &str) -> bool {
    version.split('.').count() == 3
        && version
            .split('.')
            .all(|part| part.parse::<u32>().is_ok_and(|n| n.to_string() == part))
}

#[cfg(any(target_os = "macos", test))]
fn verify(body: &[u8], key: &str) -> anyhow::Result<Release> {
    let payload = verify_envelope(body, key)?;
    let release: Release = serde_json::from_str(&payload)?;
    let version = &release.manifest.version;
    ensure!(
        valid_stable_semver(version)
            && release.manifest.engine_version.as_ref() == Some(version)
            && release.manifest.minimum_macos.is_some()
            && (1..=1024 * 1024 * 1024).contains(&release.bytes)
            && hex::decode(&release.sha256)?.len() == 32
            && hex::decode(&release.cdhash)?.len() == 20,
        "invalid Cielon Mac release"
    );
    Ok(release)
}

#[cfg(any(windows, test))]
fn valid_minimum_windows(value: &str) -> bool {
    let mut parts = value.trim().split('.');
    let first = parts.next();
    first.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && parts.all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(any(windows, test))]
fn valid_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(any(windows, test))]
fn verify_windows(body: &[u8], key: &str) -> anyhow::Result<WindowsRelease> {
    let payload = verify_envelope(body, key)?;
    let release: WindowsRelease = serde_json::from_str(&payload)?;
    let version = &release.manifest.version;
    ensure!(
        release.edition == WINDOWS_EDITION
            && valid_stable_semver(version)
            && release.manifest.engine_version.as_ref() == Some(version)
            && valid_minimum_windows(&release.minimum_windows)
            && (1..=1024 * 1024 * 1024).contains(&release.bytes)
            && valid_sha256_hex(&release.sha256)
            && (1..=1024 * 1024 * 1024).contains(&release.setup_bytes)
            && valid_sha256_hex(&release.setup_sha256)
            && valid_sha256_hex(&release.exe_sha256)
            && valid_sha256_hex(&release.manifest_sha256),
        "invalid Cielon Windows release"
    );
    Ok(release)
}

#[cfg(any(windows, test))]
fn sha256_file_handle(file: &mut std::fs::File) -> anyhow::Result<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buf)?;
        if count == 0 {
            break;
        }
        hasher.update(&buf[..count]);
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(any(windows, test))]
fn file_contains_key(file: &mut std::fs::File, key: &str) -> anyhow::Result<bool> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let needle = key.trim().as_bytes();
    ensure!(
        !needle.is_empty(),
        "self-hosted release verification key is not configured"
    );
    file.seek(SeekFrom::Start(0))?;
    let mut chunk = vec![0u8; 64 * 1024];
    let mut tail: Vec<u8> = Vec::with_capacity(needle.len());
    let mut buf: Vec<u8> = Vec::with_capacity(chunk.len() + needle.len());
    let mut found = false;
    loop {
        let count = file.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        buf.clear();
        buf.extend_from_slice(&tail);
        buf.extend_from_slice(&chunk[..count]);
        if buf.windows(needle.len()).any(|window| window == needle) {
            found = true;
            break;
        }
        tail.clear();
        let keep = needle.len().saturating_sub(1).min(buf.len());
        tail.extend_from_slice(&buf[buf.len() - keep..]);
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(found)
}

#[cfg(windows)]
fn verify_embedded_key(path: &Path, key: &str) -> anyhow::Result<()> {
    let mut file = std::fs::File::open(path)
        .with_context(|| format!("opening {} to verify embedded key", path.display()))?;
    ensure!(
        file_contains_key(&mut file, key)?,
        "{} does not embed the configured Cielon release verification key",
        path.display()
    );
    Ok(())
}

fn client() -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

#[cfg(target_os = "macos")]
async fn fetch(client: &reqwest::Client) -> anyhow::Result<(Release, Vec<u8>)> {
    let base = updates_base()?;
    let response = fetch_release_metadata(client, &format!("{base}/manifest.json")).await?;
    ensure!(
        response.status == reqwest::StatusCode::OK,
        "Cielon update check failed ({})",
        response.status
    );
    Ok((verify(&response.body, KEY)?, response.body))
}

#[cfg(windows)]
async fn fetch_windows(client: &reqwest::Client) -> anyhow::Result<(WindowsRelease, Vec<u8>)> {
    let base = updates_base()?;
    let response = fetch_release_metadata(client, &format!("{base}/{WINDOWS_MANIFEST}")).await?;
    ensure!(
        response.status == reqwest::StatusCode::OK,
        "Cielon update check failed ({})",
        response.status
    );
    Ok((verify_windows(&response.body, KEY)?, response.body))
}

pub(super) async fn latest() -> anyhow::Result<Manifest> {
    #[cfg(target_os = "macos")]
    {
        Ok(fetch(&client()?).await?.0.manifest)
    }
    #[cfg(windows)]
    {
        Ok(fetch_windows(&client()?).await?.0.manifest)
    }
}

#[cfg(target_os = "macos")]
fn validate_bundle(app: &Path, release: &Release) -> anyhow::Result<()> {
    let version = release.manifest.version.as_str();
    ensure!(
        bundle_app_version(app).as_deref() == Some(version)
            && bundle_engine_version(app).as_deref() == Some(version),
        "unexpected Cielon version"
    );
    let path = app.to_str().context("invalid Cielon path")?;
    run(
        "/usr/bin/codesign",
        &["--verify", "--deep", "--strict", path],
    )?;
    let details = std::process::Command::new("/usr/bin/codesign")
        .args(["--display", "--verbose=4", path])
        .output()?;
    let matches = |field: &str, expected: &str| {
        String::from_utf8_lossy(&details.stderr)
            .lines()
            .any(|line| line.strip_prefix(field) == Some(expected))
    };
    ensure!(
        details.status.success()
            && matches("Identifier=", BUNDLE_ID)
            && matches("CDHash=", &release.cdhash),
        "unexpected Cielon signature or bundle identity"
    );
    Ok(())
}

// Repeat the check on the exact copy about to replace the installed app. An
// update can have been sitting on disk for hours before the user quits.
#[cfg(target_os = "macos")]
pub(super) fn verify_swap(staged: &Path, fresh: &Path, installed: &Path) -> anyhow::Result<()> {
    let receipt = staged
        .parent()
        .context("missing staging directory")?
        .join(RECEIPT);
    ensure!(
        receipt.metadata()?.len() <= RELEASE_METADATA_MAX_BYTES as u64,
        "oversized update receipt"
    );
    let release = verify(&std::fs::read(receipt)?, KEY)?;
    let plist = std::fs::read_to_string(installed.join("Contents/Info.plist"))?;
    ensure!(
        plist_string(&plist, "CFBundleIdentifier").as_deref() == Some(BUNDLE_ID),
        "only a self-hosted Cielon app can be replaced"
    );
    let on_disk = bundle_app_version(installed).context("missing installed version")?;
    ensure!(
        version_newer(&release.manifest.version, &on_disk),
        "the installed app is already as new or newer"
    );
    validate_bundle(fresh, &release)
}

#[cfg(windows)]
pub(super) fn verify_windows_swap(
    staged: &Path,
    directory: &Path,
    verified_version: &str,
    exe_file: &mut std::fs::File,
) -> anyhow::Result<()> {
    let receipt = staged
        .parent()
        .context("missing staging directory")?
        .join(RECEIPT);
    ensure!(
        receipt.metadata()?.len() <= RELEASE_METADATA_MAX_BYTES as u64,
        "oversized update receipt"
    );
    let release = verify_windows(&std::fs::read(receipt)?, KEY)?;
    ensure!(
        release.manifest.version == verified_version,
        "update receipt version does not match staged executable"
    );
    if let Some(on_disk) = windows::installed_version(directory) {
        ensure!(
            version_newer(&release.manifest.version, &on_disk),
            "the installed app is already as new or newer"
        );
    }
    ensure!(
        version_newer(&release.manifest.version, app_version()),
        "the installed app is already as new or newer"
    );
    ensure!(
        sha256_file_handle(exe_file)? == release.exe_sha256,
        "staged cielon.exe digest does not match signed release receipt"
    );
    ensure!(
        file_contains_key(exe_file, KEY)?,
        "staged cielon.exe does not embed the configured Cielon release verification key"
    );
    let version_dir = staged
        .with_file_name("package")
        .join("beta")
        .join(verified_version);
    let pkg_manifest = verify_windows_version_files(&version_dir, ManifestPolicy::Required)
        .map_err(|err| anyhow::anyhow!("staged package validation failed: {err}"))?
        .context("missing package-manifest.json in staged update")?;
    let manifest_sha = sha256_real_file_hex_checked(&version_dir.join(PACKAGE_MANIFEST_FILE))
        .map_err(|err| anyhow::anyhow!("hashing staged package-manifest.json failed: {err}"))?;
    ensure!(
        manifest_sha == release.manifest_sha256,
        "staged package-manifest.json digest does not match signed release receipt"
    );
    ensure!(
        pkg_manifest.engine_version.trim() == verified_version,
        "staged package-manifest.json engine_version does not match release version"
    );
    verify_embedded_key(&version_dir.join("engine").join("cielon.exe"), KEY)?;
    Ok(())
}

#[cfg(windows)]
fn extract_windows_zip(archive: &Path, dest: &Path) -> anyhow::Result<()> {
    use std::io::Read as _;
    std::fs::create_dir_all(dest)?;
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).context("reading Windows update archive")?;
    ensure!(
        zip.len() <= MAX_ZIP_ENTRIES,
        "update archive has too many entries"
    );
    let mut total = 0_u64;
    for index in 0..zip.len() {
        let entry = zip.by_index(index).context("reading update archive entry")?;
        let rel = entry
            .enclosed_name()
            .context("update archive contains an unsafe path")?;
        ensure!(
            rel.components().all(|c| !c.as_os_str().to_string_lossy().contains(':')),
            "update archive contains an invalid path component"
        );
        if let Some(mode) = entry.unix_mode() {
            ensure!(
                matches!(mode & 0o170000, 0 | 0o040000 | 0o100000),
                "update archive contains a symlink or special file"
            );
        }
        let target = dest.join(&rel);
        if entry.is_dir() {
            if let Ok(meta) = std::fs::symlink_metadata(&target) {
                ensure!(
                    meta.is_dir() && !is_reparse_point(&meta),
                    "refusing to extract directory over existing non-directory or link"
                );
            } else {
                std::fs::create_dir_all(&target)?;
            }
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
            ensure!(
                is_real_dir(parent),
                "refusing to extract file through a non-real directory"
            );
        }
        let remaining = MAX_ZIP_EXTRACTED_BYTES.saturating_sub(total);
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .with_context(|| format!("creating {}", target.display()))?;
        let copied = std::io::copy(&mut entry.take(remaining.saturating_add(1)), &mut out)?;
        total = total.saturating_add(copied);
        ensure!(
            total <= MAX_ZIP_EXTRACTED_BYTES,
            "update archive exceeds maximum extracted size"
        );
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub async fn stage_offer(
    data_dir: &Path,
    install: &InstallKind,
    token: &str,
) -> anyhow::Result<(String, PathBuf)> {
    let InstallKind::MacApp { bundle } = install else {
        bail!("expected an installed Cielon app")
    };
    ensure!(!token.trim().is_empty(), "sign in to download Cielon");
    let base = updates_base()?;
    let client = client()?;
    let (release, receipt) = fetch(&client).await?;
    let manifest = &release.manifest;
    match offer(
        manifest,
        app_version(),
        Channel::Stable,
        bundle_engine_version(bundle).as_deref(),
        channel::macos_version(),
    ) {
        Offer::Newer => {}
        Offer::Held(why) => bail!(why),
        _ => bail!("the private feed no longer offers a newer version"),
    }
    let version = &manifest.version;
    let name = mac_app_artifact(version);
    let request = client
        .get(format!("{base}/{name}"))
        .bearer_auth(token)
        .timeout(Duration::from_secs(600));
    let updates = data_dir.join("updates").join("private");
    std::fs::create_dir_all(&updates)?;
    // A crash may have left a partial download. Never reuse unverified files.
    prune_stale_stages(&updates, "");
    let dir = updates.join(format!("{version}-{}", transaction::new_id()));
    std::fs::create_dir(&dir)?;
    let result = stage_in(&dir, &release, &receipt, request).await;
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    Ok((version.clone(), result?))
}

#[cfg(windows)]
pub async fn stage_offer(
    data_dir: &Path,
    install: &InstallKind,
    token: &str,
) -> anyhow::Result<(String, PathBuf)> {
    let InstallKind::WindowsPortable { directory } = install else {
        bail!("expected an installed Cielon app")
    };
    ensure!(!token.trim().is_empty(), "sign in to download Cielon");
    let base = updates_base()?;
    let client = client()?;
    let (release, receipt) = fetch_windows(&client).await?;
    let manifest = &release.manifest;
    match offer(manifest, app_version(), Channel::Stable, None, None) {
        Offer::Newer => {}
        Offer::Held(why) => bail!(why),
        _ => bail!("the private feed no longer offers a newer version"),
    }
    if let Err(why) = transaction::ensure_room(data_dir, directory, release.bytes) {
        bail!(why);
    }
    let version = &manifest.version;
    let name = windows_zip_artifact(version);
    let request = client
        .get(format!("{base}/{name}"))
        .bearer_auth(token)
        .timeout(Duration::from_secs(600));
    windows::prune_stale_stages(directory);
    let temporary = tempfile::Builder::new()
        .prefix(".cielon-update-")
        .tempdir_in(directory)?;
    let staged = stage_windows_in(temporary.path(), &release, &receipt, request).await?;
    let _ = temporary.keep();
    Ok((version.clone(), staged))
}

#[cfg(target_os = "macos")]
async fn stage_in(
    dir: &Path,
    release: &Release,
    receipt: &[u8],
    request: reqwest::RequestBuilder,
) -> anyhow::Result<PathBuf> {
    let archive = dir.join("app.tar.gz");
    save_download(
        request,
        &archive,
        Some(&release.sha256),
        Some(release.bytes),
    )
    .await?;
    // Authenticate the whole archive before extracting or executing anything.
    let app = dir.join("Cielon.app");
    let destination = dir.to_owned();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        run(
            "/usr/bin/tar",
            &[
                "-xzf",
                &archive.to_string_lossy(),
                "-C",
                &destination.to_string_lossy(),
            ],
        )?;
        std::fs::remove_file(archive)?;
        Ok(())
    })
    .await??;
    validate_bundle(&app, release)?;
    let gui = app.join("Contents/MacOS/cielon");
    verify_staged_binary(&gui, &release.manifest.version).await?;
    let result = tokio::time::timeout(
        STAGED_VERSION_TIMEOUT,
        tokio::process::Command::new(gui)
            .arg("--verify-package")
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    ensure!(result.status.success(), "Cielon package validation failed");
    std::fs::write(dir.join(RECEIPT), receipt)?;
    Ok(app)
}

#[cfg(windows)]
async fn stage_windows_in(
    dir: &Path,
    release: &WindowsRelease,
    receipt: &[u8],
    request: reqwest::RequestBuilder,
) -> anyhow::Result<PathBuf> {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let version = &release.manifest.version;
    let archive = dir.join("app.zip");
    save_download(
        request,
        &archive,
        Some(&release.sha256),
        Some(release.bytes),
    )
    .await?;
    // Authenticate the whole archive before extracting or executing anything.
    let unpacked = dir.join("package");
    let archive_path = archive.clone();
    let unpacked_path = unpacked.clone();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        extract_windows_zip(&archive_path, &unpacked_path)?;
        std::fs::remove_file(archive_path)?;
        Ok(())
    })
    .await??;
    let version_dir = unpacked.join("beta").join(version);
    let pkg_manifest = verify_windows_version_files(&version_dir, ManifestPolicy::Required)
        .map_err(|err| anyhow::anyhow!("the package's beta\\{version} folder is incomplete: {err}"))?
        .context("missing package-manifest.json in downloaded update")?;
    let manifest_sha = sha256_real_file_hex_checked(&version_dir.join(PACKAGE_MANIFEST_FILE))
        .map_err(|err| anyhow::anyhow!("hashing package-manifest.json failed: {err}"))?;
    ensure!(
        manifest_sha == release.manifest_sha256,
        "package-manifest.json digest does not match signed release metadata"
    );
    ensure!(
        pkg_manifest.engine_version.trim() == version,
        "package-manifest.json engine_version ({}) does not match release version ({version})",
        pkg_manifest.engine_version
    );
    let unpacked_gui = unpacked.join("cielon.exe");
    ensure!(unpacked_gui.is_file(), "the package has no cielon.exe");
    let exe_sha = sha256_real_file_hex_checked(&unpacked_gui)
        .map_err(|err| anyhow::anyhow!("hashing cielon.exe failed: {err}"))?;
    ensure!(
        exe_sha == release.exe_sha256,
        "extracted cielon.exe digest does not match signed release metadata"
    );
    verify_embedded_key(&unpacked_gui, KEY)?;
    verify_embedded_key(&version_dir.join("engine").join("cielon.exe"), KEY)?;
    // Probe version and `--verify-package` while `cielon.exe` still sits beside
    // `package\beta\<version>` so `--verify-package` resolves the staged tree.
    verify_staged_binary(&unpacked_gui, version).await?;
    let result = tokio::time::timeout(
        STAGED_VERSION_TIMEOUT,
        tokio::process::Command::new(&unpacked_gui)
            .arg("--verify-package")
            .stdin(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("staged package validation timed out")?
    .context("running staged --verify-package")?;
    ensure!(result.status.success(), "Cielon package validation failed");
    let staged = dir.join("cielon.exe");
    std::fs::rename(&unpacked_gui, &staged).context("moving staged cielon.exe into place")?;
    std::fs::write(dir.join("sha256"), exe_sha)?;
    std::fs::write(dir.join("version"), version)?;
    std::fs::write(
        dir.join(WINDOWS_STAGE_KIND_FILE),
        WindowsStageKind::Packaged.as_str(),
    )?;
    std::fs::write(dir.join(RECEIPT), receipt)?;
    Ok(staged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::json;
    use std::io::{Read, Write};

    fn signed(payload: serde_json::Value) -> (Vec<u8>, String) {
        let key = Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap();
        let text = payload.to_string();
        let signature = key.sign(text.as_bytes());
        let body = json!({"payload":text, "signature":hex::encode(signature.as_ref())});
        (body.to_string().into_bytes(), hex::encode(key.public_key()))
    }

    fn valid() -> serde_json::Value {
        json!({"version":"0.3.34","engineVersion":"0.3.34","minimumMacOS":"13.0",
            "bytes":5,"sha256": "a1".repeat(32), "cdhash":"ff".repeat(20)})
    }

    fn valid_windows() -> serde_json::Value {
        json!({
            "edition": WINDOWS_EDITION,
            "version": "0.3.34",
            "engineVersion": "0.3.34",
            "minimumWindows": "10.0",
            "bytes": 1024,
            "sha256": "a1".repeat(32),
            "setupBytes": 2048,
            "setupSha256": "b2".repeat(32),
            "exeSha256": "c3".repeat(32),
            "manifestSha256": "d4".repeat(32),
            "signed": true
        })
    }

    #[test]
    fn signature_covers_the_exact_release_and_archive() {
        let (body, key) = signed(valid());
        let release = verify(&body, &key).unwrap();
        assert_eq!(release.manifest.version, "0.3.34");
        assert!(verify(&body, KEY).is_err());
        for (from, to) in [("0.3.34", "9.9.99"), ("a1a1", "b1b1")] {
            let changed = String::from_utf8_lossy(&body).replace(from, to);
            assert!(verify(changed.as_bytes(), &key).is_err());
        }
        assert!(verify(valid().to_string().as_bytes(), &key).is_err());
    }

    #[test]
    fn malformed_releases_are_refused_even_when_signed() {
        for (field, value) in [
            ("bytes", json!(0)),
            ("sha256", json!("")),
            ("cdhash", json!("broken")),
            ("engineVersion", json!("0.1.0")),
            ("minimumMacOS", json!(null)),
        ] {
            let mut payload = valid();
            payload[field] = value;
            let (body, key) = signed(payload);
            assert!(verify(&body, &key).is_err(), "{field}");
        }
        for v in ["1.2.3-beta.1", "1.2.3/../file", "1.2", "01.2.3"] {
            let mut payload = valid();
            payload["version"] = json!(v);
            payload["engineVersion"] = json!(v);
            let (body, key) = signed(payload);
            assert!(verify(&body, &key).is_err(), "{v}");
        }
    }

    #[test]
    fn windows_signature_covers_exact_release_and_archive() {
        let (body, key) = signed(valid_windows());
        let release = verify_windows(&body, &key).unwrap();
        assert_eq!(release.manifest.version, "0.3.34");
        assert_eq!(release.edition, WINDOWS_EDITION);
        assert!(verify_windows(&body, KEY).is_err());
        for (from, to) in [
            ("0.3.34", "9.9.99"),
            ("a1a1", "e1e1"),
            ("b2b2", "f2f2"),
            ("c3c3", "0303"),
            ("d4d4", "1414"),
        ] {
            let changed = String::from_utf8_lossy(&body).replace(from, to);
            assert!(verify_windows(changed.as_bytes(), &key).is_err());
        }
        assert!(verify_windows(valid_windows().to_string().as_bytes(), &key).is_err());
    }

    #[test]
    fn windows_malformed_releases_are_refused_even_when_signed() {
        for (field, value) in [
            ("edition", json!("selfhost-macos-arm64")),
            ("bytes", json!(0)),
            ("setupBytes", json!(0)),
            ("sha256", json!("")),
            ("sha256", json!("A1".repeat(32))),
            ("setupSha256", json!("short")),
            ("setupSha256", json!("B2".repeat(32))),
            ("exeSha256", json!("")),
            ("exeSha256", json!("C3".repeat(32))),
            ("manifestSha256", json!("short")),
            ("manifestSha256", json!("D4".repeat(32))),
            ("engineVersion", json!("0.1.0")),
            ("minimumWindows", json!(null)),
            ("minimumWindows", json!("win10")),
        ] {
            let mut payload = valid_windows();
            payload[field] = value;
            let (body, key) = signed(payload);
            assert!(verify_windows(&body, &key).is_err(), "{field}");
        }
        for v in ["1.2.3-beta.1", "1.2.3/../file", "1.2", "01.2.3"] {
            let mut payload = valid_windows();
            payload["version"] = json!(v);
            payload["engineVersion"] = json!(v);
            let (body, key) = signed(payload);
            assert!(verify_windows(&body, &key).is_err(), "{v}");
        }
    }

    #[test]
    fn embed_key_check_handles_chunk_boundaries() {
        use std::io::Seek as _;
        let key = "0123456789abcdef".repeat(4);
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("bin.exe");
        let mut content = vec![b'x'; 64 * 1024 - 10];
        content.extend_from_slice(key.as_bytes());
        content.extend_from_slice(b"tail");
        std::fs::write(&path, &content).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        assert_eq!(
            sha256_file_handle(&mut file).unwrap(),
            hex::encode(Sha256::digest(&content))
        );
        assert_eq!(file.stream_position().unwrap(), 0);
        assert!(file_contains_key(&mut file, &key).unwrap());
        assert_eq!(file.stream_position().unwrap(), 0);
        assert!(!file_contains_key(&mut file, &"f".repeat(64)).unwrap());
        assert!(file_contains_key(&mut file, "").is_err());
    }

    #[tokio::test]
    async fn only_exact_authenticated_bytes_reach_the_archive() {
        for (status, body, ok) in [
            ("200 OK", "photo", true),
            ("200 OK", "wrong", false),
            ("200 OK", "cut", false),
            ("200 OK", "longer", false),
            ("302 Found", "photo", false),
            ("403 Forbidden", "photo", false),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let worker = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0; 4096];
                let len = stream.read(&mut buf).unwrap();
                assert!(
                    String::from_utf8_lossy(&buf[..len])
                        .to_lowercase()
                        .contains("authorization: bearer fixture")
                );
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            let tmp = tempfile::tempdir().unwrap();
            let dest = tmp.path().join("app.tar.gz");
            let request = reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(format!("http://{address}/archive"))
                .bearer_auth("fixture");
            let hash = hex::encode(Sha256::digest(b"photo"));
            let answer = save_download(request, &dest, Some(&hash), Some(5)).await;
            worker.join().unwrap();
            assert_eq!(answer.is_ok(), ok);
            assert_eq!(dest.is_file(), ok);
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "requires the signed release and an earlier CIELON_OLD_APP"]
    async fn packaged_upgrade() -> anyhow::Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let receipt_path = std::env::var_os("CIELON_SELFHOST_RELEASE_JSON")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("edge/cielon-install/release.json"));
        let receipt = std::fs::read(&receipt_path)?;
        let release = verify(&receipt, KEY)?;
        let archive = root
            .join("target/package-zgx-selfhost")
            .join(mac_app_artifact(&release.manifest.version));
        let tmp = tempfile::tempdir()?;
        let bundle = tmp.path().join("Cielon.app");
        run(
            "/usr/bin/ditto",
            &[&std::env::var("CIELON_OLD_APP")?, &bundle.to_string_lossy()],
        )?;
        let before = bundle_app_version(&bundle);
        let listen = std::net::TcpListener::bind("127.0.0.1:0")?;
        let address = listen.local_addr()?;
        let worker = std::thread::spawn(move || -> std::io::Result<()> {
            let (mut stream, _) = listen.accept()?;
            let mut buf = [0; 4096];
            let count = stream.read(&mut buf)?;
            assert!(
                String::from_utf8_lossy(&buf[..count])
                    .to_lowercase()
                    .contains("authorization: bearer fixture")
            );
            let mut file = std::fs::File::open(archive)?;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                file.metadata()?.len()
            )?;
            std::io::copy(&mut file, &mut stream)?;
            Ok(())
        });
        let dir = tmp.path().join("stage");
        std::fs::create_dir(&dir)?;
        let request = reqwest::Client::builder()
            .no_proxy()
            .build()?
            .get(format!("http://{address}/update"))
            .bearer_auth("fixture");
        let staged = stage_in(&dir, &release, &receipt, request).await?;
        worker.join().unwrap()?;
        // Tampering after the background download must leave the installed copy unchanged.
        std::fs::write(dir.join(RECEIPT), b"{}")?;
        assert!(apply_mac_app(&staged, &bundle).is_err());
        assert_eq!(bundle_app_version(&bundle), before);
        std::fs::write(dir.join(RECEIPT), &receipt)?;
        let install = InstallKind::MacApp {
            bundle: bundle.clone(),
        };
        install.apply_desktop(&staged, false)?;
        validate_bundle(&bundle, &release)?;
        assert_eq!(
            bundle_app_version(&bundle).as_deref(),
            Some(release.manifest.version.as_str())
        );
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires the signed Windows release and an earlier CIELON_OLD_WINDOWS_DIR"]
    async fn packaged_windows_upgrade() -> anyhow::Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let receipt_path = std::env::var_os("CIELON_SELFHOST_WINDOWS_RELEASE_JSON")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("edge/cielon-install/release-windows-x86_64.json"));
        let receipt = std::fs::read(&receipt_path)?;
        let release = verify_windows(&receipt, KEY)?;
        let archive = root
            .join("target/package-zgx-selfhost")
            .join(windows_zip_artifact(&release.manifest.version));
        let tmp = tempfile::tempdir()?;
        let install_dir = tmp.path().join("Cielon");
        let old_dir = PathBuf::from(std::env::var("CIELON_OLD_WINDOWS_DIR")?);
        let status = std::process::Command::new("robocopy")
            .args([
                old_dir.as_os_str(),
                install_dir.as_os_str(),
                std::ffi::OsStr::new("/E"),
                std::ffi::OsStr::new("/NFL"),
                std::ffi::OsStr::new("/NDL"),
                std::ffi::OsStr::new("/NJH"),
                std::ffi::OsStr::new("/NJS"),
            ])
            .status()?;
        ensure!(status.code().is_some_and(|c| c < 8), "robocopy failed");
        let before = windows::installed_version(&install_dir);
        let listen = std::net::TcpListener::bind("127.0.0.1:0")?;
        let address = listen.local_addr()?;
        let worker = std::thread::spawn(move || -> std::io::Result<()> {
            let (mut stream, _) = listen.accept()?;
            let mut buf = [0; 4096];
            let count = stream.read(&mut buf)?;
            assert!(
                String::from_utf8_lossy(&buf[..count])
                    .to_lowercase()
                    .contains("authorization: bearer fixture")
            );
            let mut file = std::fs::File::open(archive)?;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                file.metadata()?.len()
            )?;
            std::io::copy(&mut file, &mut stream)?;
            Ok(())
        });
        let stage = tempfile::Builder::new()
            .prefix(".cielon-update-")
            .tempdir_in(&install_dir)?;
        let request = reqwest::Client::builder()
            .no_proxy()
            .build()?
            .get(format!("http://{address}/update"))
            .bearer_auth("fixture");
        let staged = stage_windows_in(stage.path(), &release, &receipt, request).await?;
        worker.join().unwrap()?;
        // Tampering with the receipt after staging must leave the installed copy unchanged.
        std::fs::write(stage.path().join(RECEIPT), b"{}")?;
        let receipt_err = windows::apply_from_test(&staged, &install_dir).unwrap_err();
        assert!(
            format!("{receipt_err:#}").contains("missing field"),
            "unexpected receipt tamper error: {receipt_err:#}"
        );
        assert_eq!(windows::installed_version(&install_dir), before);
        std::fs::write(stage.path().join(RECEIPT), &receipt)?;
        // Tampering with staged cielon.exe (even if updating the unsigned sha256 sidecar)
        // must be rejected by the signed exeSha256 digest in release.json.
        let orig_exe = std::fs::read(&staged)?;
        let orig_sha = std::fs::read(stage.path().join("sha256"))?;
        let mut tampered_exe = orig_exe.clone();
        tampered_exe.push(0);
        std::fs::write(&staged, &tampered_exe)?;
        std::fs::write(
            stage.path().join("sha256"),
            hex::encode(Sha256::digest(&tampered_exe)),
        )?;
        let exe_err = windows::apply_from_test(&staged, &install_dir).unwrap_err();
        assert!(
            format!("{exe_err:#}").contains("digest does not match signed release receipt"),
            "unexpected exe tamper error: {exe_err:#}"
        );
        assert_eq!(windows::installed_version(&install_dir), before);
        std::fs::write(&staged, &orig_exe)?;
        std::fs::write(stage.path().join("sha256"), &orig_sha)?;
        windows::apply_from_test(&staged, &install_dir)?;
        let _ = stage.keep();
        assert_eq!(
            windows::installed_version(&install_dir).as_deref(),
            Some(release.manifest.version.as_str())
        );
        assert!(
            windows_version_files_complete(
                &install_dir.join("beta").join(&release.manifest.version)
            ),
            "expected upgraded beta\\{} folder to be complete",
            release.manifest.version
        );
        Ok(())
    }
}
