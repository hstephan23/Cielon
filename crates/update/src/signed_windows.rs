//! Shared Ed25519-signed Windows x64 ZIP verification, safe extraction,
//! staging, and swap verification used by signed desktop editions
//! (`selfhost` and `community`).
use super::*;
use anyhow::ensure;
use ring::signature::{ED25519, UnparsedPublicKey};

pub(super) const RECEIPT: &str = "release.json";
#[cfg(windows)]
const MAX_ZIP_ENTRIES: usize = 50_000;
#[cfg(windows)]
const MAX_ZIP_EXTRACTED_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Deserialize)]
pub(super) struct Envelope {
    pub(super) payload: String,
    pub(super) signature: String,
}

#[cfg(any(windows, test))]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WindowsRelease {
    pub(super) edition: String,
    #[serde(flatten)]
    pub(super) manifest: Manifest,
    pub(super) minimum_windows: String,
    pub(super) bytes: u64,
    pub(super) sha256: String,
    pub(super) setup_bytes: u64,
    pub(super) setup_sha256: String,
    pub(super) exe_sha256: String,
    pub(super) manifest_sha256: String,
    #[allow(dead_code)]
    pub(super) signed: bool,
}

pub(super) fn verify_envelope(body: &[u8], key: &str) -> anyhow::Result<String> {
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

pub(super) fn valid_stable_semver(version: &str) -> bool {
    version.split('.').count() == 3
        && version
            .split('.')
            .all(|part| part.parse::<u32>().is_ok_and(|n| n.to_string() == part))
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
pub(super) fn verify_windows(
    body: &[u8],
    key: &str,
    expected_edition: &str,
) -> anyhow::Result<WindowsRelease> {
    let payload = verify_envelope(body, key)?;
    let release: WindowsRelease = serde_json::from_str(&payload)?;
    let version = &release.manifest.version;
    ensure!(
        release.edition == expected_edition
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
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn sha256_file_handle(file: &mut std::fs::File) -> anyhow::Result<String> {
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
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn file_contains_key(file: &mut std::fs::File, key: &str) -> anyhow::Result<bool> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let needle = key.trim().as_bytes();
    ensure!(
        !needle.is_empty(),
        "release verification key is not configured"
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

#[cfg(windows)]
pub(super) fn verify_windows_swap(
    staged: &Path,
    directory: &Path,
    verified_version: &str,
    exe_file: &mut std::fs::File,
    key: &str,
    expected_edition: &str,
) -> anyhow::Result<()> {
    let receipt = staged
        .parent()
        .context("missing staging directory")?
        .join(RECEIPT);
    ensure!(
        receipt.metadata()?.len() <= RELEASE_METADATA_MAX_BYTES as u64,
        "oversized update receipt"
    );
    let release = verify_windows(&std::fs::read(receipt)?, key, expected_edition)?;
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
        file_contains_key(exe_file, key)?,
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
    verify_embedded_key(&version_dir.join("engine").join("cielon.exe"), key)?;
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
            rel.components()
                .all(|c| !c.as_os_str().to_string_lossy().contains(':')),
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

#[cfg(windows)]
pub(super) async fn stage_windows_in(
    dir: &Path,
    release: &WindowsRelease,
    receipt: &[u8],
    request: reqwest::RequestBuilder,
    key: &str,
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
    verify_embedded_key(&unpacked_gui, key)?;
    verify_embedded_key(&version_dir.join("engine").join("cielon.exe"), key)?;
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
