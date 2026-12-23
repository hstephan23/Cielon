//! Stable Apple Silicon and Windows x64 Community releases. Only the
//! Community signing key can attest to these packages. No account credentials
//! are used for metadata or downloads.
#[cfg(any(windows, test))]
use super::signed_windows::{self, WindowsRelease};
#[cfg(any(target_os = "macos", test))]
use super::signed_windows::{RECEIPT, valid_stable_semver, verify_envelope};
use super::*;
use anyhow::ensure;

const BASE: &str = "https://github.com/hstephan23/Cielon/releases";
const KEY: &str = include_str!("community.pub");
#[cfg(target_os = "macos")]
const BUNDLE_ID: &str = "dev.cielon.community";
#[cfg(any(windows, test))]
const WINDOWS_EDITION: &str = "community-windows-x86_64";
#[cfg(windows)]
const WINDOWS_MANIFEST: &str = "cielon-community-windows-x86_64.json";

#[cfg(any(target_os = "macos", test))]
#[derive(Deserialize)]
struct Release {
    #[serde(flatten)]
    manifest: Manifest,
    bytes: u64,
    sha256: String,
    cdhash: String,
    edition: String,
}

#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_zip_artifact(version: &str) -> String {
    format!("cielon-community-{version}-windows-x86_64.zip")
}

#[cfg(any(target_os = "macos", test))]
fn verify(body: &[u8], key: &str) -> anyhow::Result<Release> {
    let payload = verify_envelope(body, key)?;
    let release: Release = serde_json::from_str(&payload)?;
    let version = &release.manifest.version;
    ensure!(
        release.edition == "community-macos-arm64"
            && valid_stable_semver(version)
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
fn verify_windows(body: &[u8], key: &str) -> anyhow::Result<WindowsRelease> {
    signed_windows::verify_windows(body, key, WINDOWS_EDITION)
}

fn client() -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .user_agent("Cielon-Community-Updater")
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() < 5
                && url.scheme() == "https"
                && matches!(
                    url.host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                )
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()?)
}

#[cfg(target_os = "macos")]
async fn fetch(client: &reqwest::Client) -> anyhow::Result<Option<(Release, Vec<u8>)>> {
    let response = fetch_release_metadata(
        client,
        &format!("{BASE}/latest/download/cielon-community-macos-arm64.json"),
    )
    .await?;
    decode_feed(response, KEY)
}

#[cfg(any(target_os = "macos", test))]
fn decode_feed(
    response: ReleaseMetadataResponse,
    key: &str,
) -> anyhow::Result<Option<(Release, Vec<u8>)>> {
    // The first prerelease has no "latest" (stable) asset yet.
    if response.status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    ensure!(
        response.status == reqwest::StatusCode::OK,
        "Cielon update check failed ({})",
        response.status
    );
    Ok(Some((verify(&response.body, key)?, response.body)))
}

#[cfg(windows)]
async fn fetch_windows(
    client: &reqwest::Client,
) -> anyhow::Result<Option<(WindowsRelease, Vec<u8>)>> {
    let response = fetch_release_metadata(
        client,
        &format!("{BASE}/latest/download/{WINDOWS_MANIFEST}"),
    )
    .await?;
    decode_windows_feed(response, KEY)
}

#[cfg(any(windows, test))]
fn decode_windows_feed(
    response: ReleaseMetadataResponse,
    key: &str,
) -> anyhow::Result<Option<(WindowsRelease, Vec<u8>)>> {
    // A release before Windows assets are published has no Windows manifest yet.
    if response.status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    ensure!(
        response.status == reqwest::StatusCode::OK,
        "Cielon update check failed ({})",
        response.status
    );
    Ok(Some((verify_windows(&response.body, key)?, response.body)))
}

pub(super) async fn latest() -> anyhow::Result<Manifest> {
    #[cfg(target_os = "macos")]
    {
        Ok(match fetch(&client()?).await? {
            Some((release, _)) => release.manifest,
            None => Manifest {
                version: app_version().to_owned(),
                ..Manifest::default()
            },
        })
    }
    #[cfg(windows)]
    {
        Ok(match fetch_windows(&client()?).await? {
            Some((release, _)) => release.manifest,
            None => Manifest {
                version: app_version().to_owned(),
                ..Manifest::default()
            },
        })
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
        "only a Cielon Community app can be replaced"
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
    signed_windows::verify_windows_swap(
        staged,
        directory,
        verified_version,
        exe_file,
        KEY,
        WINDOWS_EDITION,
    )
}

#[cfg(target_os = "macos")]
pub(super) async fn stage_offer(
    data_dir: &Path,
    install: &InstallKind,
) -> anyhow::Result<(String, PathBuf)> {
    let InstallKind::MacApp { bundle } = install else {
        bail!("expected an installed Cielon app")
    };
    let client = client()?;
    let (release, receipt) = fetch(&client)
        .await?
        .context("no published Community release")?;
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
        _ => bail!("the Community feed no longer offers a newer version"),
    }
    let version = &manifest.version;
    let name = mac_app_artifact(version);
    let request = client
        .get(format!("{BASE}/download/community-v{version}/{name}"))
        .timeout(Duration::from_secs(600));
    let updates = data_dir.join("updates").join("community");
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
pub(super) async fn stage_offer(
    data_dir: &Path,
    install: &InstallKind,
) -> anyhow::Result<(String, PathBuf)> {
    let InstallKind::WindowsPortable { directory } = install else {
        bail!("expected an installed Cielon Community app")
    };
    let client = client()?;
    let (release, receipt) = fetch_windows(&client)
        .await?
        .context("no published Community Windows release")?;
    let manifest = &release.manifest;
    match offer(manifest, app_version(), Channel::Stable, None, None) {
        Offer::Newer => {}
        Offer::Held(why) => bail!(why),
        _ => bail!("the Community feed no longer offers a newer version"),
    }
    if let Err(why) = transaction::ensure_room(data_dir, directory, release.bytes) {
        bail!(why);
    }
    let version = &manifest.version;
    let name = windows_zip_artifact(version);
    let request = client
        .get(format!("{BASE}/download/community-v{version}/{name}"))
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
    let app = dir.join("Cielon Community.app");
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
    signed_windows::stage_windows_in(dir, release, receipt, request, KEY).await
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
        json!({"edition":"community-macos-arm64","version":"0.3.34","engineVersion":"0.3.34","minimumMacOS":"13.0",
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
            "signed": false
        })
    }

    #[test]
    fn only_a_signed_stable_release_is_offered() {
        use reqwest::StatusCode;
        let (body, key) = signed(valid());
        let response = |status, body| ReleaseMetadataResponse { status, body };
        let absent = response(StatusCode::NOT_FOUND, Vec::new());
        assert!(decode_feed(absent, &key).unwrap().is_none());
        let unavailable = response(StatusCode::FORBIDDEN, body.clone());
        assert!(decode_feed(unavailable, &key).is_err());
        let unsigned = response(StatusCode::OK, valid().to_string().into_bytes());
        assert!(decode_feed(unsigned, &key).is_err());
        let (release, _) = decode_feed(response(StatusCode::OK, body), &key)
            .unwrap()
            .unwrap();
        assert_eq!(release.manifest.channel, Channel::Stable);
        assert!(matches!(
            offer(
                &release.manifest,
                "0.1.0",
                Channel::Stable,
                None,
                Some("13.0")
            ),
            Offer::Newer
        ));
        assert!(matches!(
            offer(
                &release.manifest,
                "0.4.0",
                Channel::Stable,
                None,
                Some("13.0")
            ),
            Offer::Current
        ));
    }

    #[test]
    fn only_a_signed_stable_windows_release_is_offered() {
        use reqwest::StatusCode;
        let (body, key) = signed(valid_windows());
        let response = |status, body| ReleaseMetadataResponse { status, body };
        let absent = response(StatusCode::NOT_FOUND, Vec::new());
        assert!(decode_windows_feed(absent, &key).unwrap().is_none());
        let unavailable = response(StatusCode::FORBIDDEN, body.clone());
        assert!(decode_windows_feed(unavailable, &key).is_err());
        let unsigned = response(StatusCode::OK, valid_windows().to_string().into_bytes());
        assert!(decode_windows_feed(unsigned, &key).is_err());
        let (release, _) = decode_windows_feed(response(StatusCode::OK, body), &key)
            .unwrap()
            .unwrap();
        assert_eq!(release.manifest.channel, Channel::Stable);
        assert_eq!(release.edition, WINDOWS_EDITION);
        assert_eq!(
            windows_zip_artifact(&release.manifest.version),
            "cielon-community-0.3.34-windows-x86_64.zip"
        );
        assert!(matches!(
            offer(&release.manifest, "0.1.0", Channel::Stable, None, None),
            Offer::Newer
        ));
        assert!(matches!(
            offer(&release.manifest, "0.4.0", Channel::Stable, None, None),
            Offer::Current
        ));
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
    fn malformed_releases_are_refused_even_when_signed() {
        for (field, value) in [
            ("bytes", json!(0)),
            ("edition", json!("team")),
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
    fn windows_malformed_releases_are_refused_even_when_signed() {
        for (field, value) in [
            ("edition", json!("selfhost-windows-x86_64")),
            ("edition", json!("community-macos-arm64")),
            ("bytes", json!(0)),
            ("setupBytes", json!(0)),
            ("sha256", json!("")),
            ("sha256", json!("A1".repeat(32))),
            ("setupSha256", json!("short")),
            ("exeSha256", json!("")),
            ("manifestSha256", json!("short")),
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

    #[tokio::test]
    async fn only_exact_signed_bytes_reach_the_archive() {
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
                    !String::from_utf8_lossy(&buf[..len])
                        .to_lowercase()
                        .contains("authorization:")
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
                .get(format!("http://{address}/archive"));
            let hash = hex::encode(Sha256::digest(b"photo"));
            let answer = save_download(request, &dest, Some(&hash), Some(5)).await;
            worker.join().unwrap();
            assert_eq!(answer.is_ok(), ok);
            assert_eq!(dest.is_file(), ok);
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "requires a packaged Community archive and locally signed metadata"]
    async fn packaged_upgrade() -> anyhow::Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/package-community");
        let receipt = std::fs::read(std::env::var("CIELON_TEST_RECEIPT")?)?;
        let release = verify(&receipt, KEY)?;
        let archive = root.join(mac_app_artifact(&release.manifest.version));
        let tmp = tempfile::tempdir()?;
        let bundle = tmp.path().join("Cielon Community.app");
        std::fs::create_dir_all(bundle.join("Contents"))?;
        let installed = |id: &str, version: &str| {
            std::fs::write(
                bundle.join("Contents/Info.plist"),
                format!(
                    "<plist><key>CFBundleIdentifier</key><string>{id}</string><key>ZeronVersion</key><string>{version}</string></plist>"
                ),
            )
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let worker = std::thread::spawn(move || -> std::io::Result<()> {
            let (mut stream, _) = listener.accept()?;
            let mut buf = [0; 4096];
            let count = stream.read(&mut buf)?;
            assert!(
                !String::from_utf8_lossy(&buf[..count])
                    .to_lowercase()
                    .contains("authorization:")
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
        let stage = tmp.path().join("stage");
        std::fs::create_dir(&stage)?;
        let request = reqwest::Client::builder()
            .no_proxy()
            .build()?
            .get(format!("http://{address}/update"));
        let staged = stage_in(&stage, &release, &receipt, request).await?;
        worker.join().unwrap()?;
        installed("dev.example.team", "0.0.1")?;
        assert!(verify_swap(&staged, &staged, &bundle).is_err());
        installed(BUNDLE_ID, &release.manifest.version)?;
        assert!(verify_swap(&staged, &staged, &bundle).is_err());
        installed(BUNDLE_ID, "0.0.1")?;
        std::fs::write(stage.join(RECEIPT), b"{}")?;
        assert!(apply_mac_app(&staged, &bundle).is_err());
        assert_eq!(bundle_app_version(&bundle).as_deref(), Some("0.0.1"));
        std::fs::write(stage.join(RECEIPT), &receipt)?;
        let install = InstallKind::MacApp {
            bundle: bundle.clone(),
        };
        install.apply_desktop(&staged, false)?;
        validate_bundle(&bundle, &release)?;
        assert!(!staged.exists());
        run(
            &bundle.join("Contents/MacOS/cielon").to_string_lossy(),
            &["--verify-package"],
        )?;
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires a packaged Community Windows archive and signed metadata"]
    async fn packaged_windows_upgrade() -> anyhow::Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/package-community");
        let receipt = std::fs::read(std::env::var("CIELON_TEST_RECEIPT")?)?;
        let release = verify_windows(&receipt, KEY)?;
        let archive = root.join(windows_zip_artifact(&release.manifest.version));
        let tmp = tempfile::tempdir()?;
        let install_dir = tmp.path().join("Cielon Community");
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
                !String::from_utf8_lossy(&buf[..count])
                    .to_lowercase()
                    .contains("authorization:")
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
            .get(format!("http://{address}/update"));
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
