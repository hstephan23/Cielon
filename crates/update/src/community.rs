//! Stable Apple Silicon releases. Only the Community signing key can attest
//! to this bundle. No account credentials are used for metadata or downloads.
use super::*;
use anyhow::ensure;
use ring::signature::{ED25519, UnparsedPublicKey};

const BASE: &str = "https://github.com/hstephan23/Cielon/releases";
const KEY: &str = include_str!("community.pub");
const BUNDLE_ID: &str = "dev.cielon.community";
const RECEIPT: &str = "release.json";

#[derive(Deserialize)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
struct Release {
    #[serde(flatten)]
    manifest: Manifest,
    bytes: u64,
    sha256: String,
    cdhash: String,
    edition: String,
}

fn verify(body: &[u8], key: &str) -> anyhow::Result<Release> {
    let envelope: Envelope = serde_json::from_slice(body)?;
    UnparsedPublicKey::new(&ED25519, hex::decode(key.trim())?)
        .verify(
            envelope.payload.as_bytes(),
            &hex::decode(envelope.signature)?,
        )
        .map_err(|_| anyhow::anyhow!("invalid Cielon release signature"))?;
    let release: Release = serde_json::from_str(&envelope.payload)?;
    let version = &release.manifest.version;
    ensure!(
        release.edition == "community-macos-arm64"
            && version.split('.').count() == 3
            && version
                .split('.')
                .all(|part| part.parse::<u32>().is_ok_and(|n| n.to_string() == part))
            && release.manifest.engine_version.as_ref() == Some(version)
            && release.manifest.minimum_macos.is_some()
            && (1..=1024 * 1024 * 1024).contains(&release.bytes)
            && hex::decode(&release.sha256)?.len() == 32
            && hex::decode(&release.cdhash)?.len() == 20,
        "invalid Cielon Mac release"
    );
    Ok(release)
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

async fn fetch(client: &reqwest::Client) -> anyhow::Result<Option<(Release, Vec<u8>)>> {
    let response = fetch_release_metadata(
        client,
        &format!("{BASE}/latest/download/cielon-community-macos-arm64.json"),
    )
    .await?;
    decode_feed(response, KEY)
}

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

pub(super) async fn latest() -> anyhow::Result<Manifest> {
    Ok(match fetch(&client()?).await? {
        Some((release, _)) => release.manifest,
        None => Manifest {
            version: app_version().to_owned(),
            ..Manifest::default()
        },
    })
}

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
}
