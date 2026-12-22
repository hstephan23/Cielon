use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use cielon_harness::api_usage::catalog::{self, FetchOutcome, ModelRate};

pub const SCHEMA_VERSION: u32 = 1;
pub const TTL: Duration = Duration::from_secs(24 * 60 * 60);
const FIRST_RETRY: Duration = Duration::from_secs(30 * 60);
const UNPRICED_COOLDOWN: Duration = Duration::from_secs(60 * 60);
const BOOT_SETTLE: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_CACHE_BYTES: u64 = 2 * 1024 * 1024;
const ENV_URL: &str = "CIELON_MODEL_RATES_URL";

static ACTIVE: Mutex<Option<Weak<Inner>>> = Mutex::new(None);

#[derive(Serialize, Deserialize)]
struct SavedCache {
    schema_version: u32,
    fetched_at: u64,
    url: String,
    etag: Option<String>,
    rates: BTreeMap<String, ModelRate>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum RefreshStatus {
    Updated { count: usize },
    NotModified,
}

struct State {
    rates: BTreeMap<String, ModelRate>,
    etag: Option<String>,
    fetched_at: u64,
    last_attempt_at: u64,
}

struct Inner {
    path: PathBuf,
    url: Option<String>,
    client: Option<reqwest::Client>,
    state: Mutex<State>,
    fetch_lock: tokio::sync::Mutex<()>,
    shutdown: CancellationToken,
    nudge: Notify,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[derive(Clone)]
pub struct ApiUsageRates {
    inner: Arc<Inner>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn parse_env_url(raw: Option<&str>) -> Option<String> {
    let Some(raw) = raw else {
        return Some(catalog::DEFAULT_URL.to_owned());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("off")
        || trimmed == "0"
        || trimmed.eq_ignore_ascii_case("false")
        || trimmed.eq_ignore_ascii_case("none")
    {
        return None;
    }
    match reqwest::Url::parse(trimmed) {
        Ok(url)
            if url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty() =>
        {
            Some(url.into())
        }
        _ => {
            tracing::warn!(
                url = trimmed,
                "Ignoring invalid {ENV_URL}; expected an https:// URL or 'off'"
            );
            None
        }
    }
}

/// Nudges the active engine's background rate refresher if an unpriced model
/// was encountered and the cooldown window has elapsed.
pub(crate) fn nudge_if_unpriced() {
    let active = ACTIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .and_then(Weak::upgrade);
    let Some(inner) = active else {
        return;
    };
    let can_nudge = {
        let state = inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.client.is_some()
            && now().saturating_sub(state.last_attempt_at) >= UNPRICED_COOLDOWN.as_secs()
    };
    if can_nudge {
        inner.nudge.notify_one();
    }
}

impl ApiUsageRates {
    pub fn new(data_dir: &Path) -> Self {
        let url = if cfg!(test) {
            None
        } else {
            parse_env_url(std::env::var(ENV_URL).ok().as_deref())
        };
        Self::with_url(data_dir, url, false)
    }

    fn with_url(data_dir: &Path, url: Option<String>, insecure_for_tests: bool) -> Self {
        let path = data_dir.join("model-rates").join("models-dev-v1.json");
        let saved = cielon_harness::bounded_file::read(&path, MAX_CACHE_BYTES)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<SavedCache>(&bytes).ok())
            .filter(|saved| {
                saved.schema_version == SCHEMA_VERSION
                    && !saved.rates.is_empty()
                    && (url.is_none() || Some(&saved.url) == url.as_ref())
            });
        let (rates, etag, fetched_at) = match saved {
            Some(saved) => {
                cielon_harness::api_usage::install_catalog_rates(saved.rates.clone());
                tracing::debug!(
                    count = saved.rates.len(),
                    "Loaded cached model usage rates"
                );
                (saved.rates, saved.etag, saved.fetched_at)
            }
            None => (BTreeMap::new(), None, 0),
        };
        let client = url.as_ref().and_then(|_| {
            reqwest::Client::builder()
                .https_only(!insecure_for_tests)
                .redirect(reqwest::redirect::Policy::limited(3))
                .connect_timeout(CONNECT_TIMEOUT)
                .timeout(TIMEOUT)
                .user_agent(concat!("cielon-engine/", env!("CARGO_PKG_VERSION")))
                .build()
                .ok()
        });
        Self {
            inner: Arc::new(Inner {
                path,
                url,
                client,
                state: Mutex::new(State {
                    rates,
                    etag,
                    fetched_at,
                    last_attempt_at: 0,
                }),
                fetch_lock: tokio::sync::Mutex::new(()),
                shutdown: CancellationToken::new(),
                nudge: Notify::new(),
                worker: Mutex::new(None),
            }),
        }
    }

    pub fn start(&self) {
        {
            let mut active = ACTIVE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *active = Some(Arc::downgrade(&self.inner));
        }
        if self.inner.client.is_none() || tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let mut worker = self
            .inner
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if worker.is_some() {
            return;
        }
        let service = self.clone();
        let settle = if crate::runner::is_cloud_platform() {
            crate::runner::CLOUD_BOOT_SETTLE
        } else {
            BOOT_SETTLE
        };
        *worker = Some(tokio::spawn(async move {
            tokio::select! {
                _ = service.inner.shutdown.cancelled() => return,
                _ = service.inner.nudge.notified() => {}
                _ = tokio::time::sleep(settle) => {}
            }
            let mut retry = FIRST_RETRY;
            loop {
                let remaining = {
                    let state = service
                        .inner
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if state.fetched_at == 0 || state.rates.is_empty() {
                        Duration::ZERO
                    } else {
                        let elapsed = now().saturating_sub(state.fetched_at);
                        Duration::from_secs(TTL.as_secs().saturating_sub(elapsed))
                    }
                };
                if !remaining.is_zero() {
                    let woke_by_nudge = tokio::select! {
                        _ = service.inner.shutdown.cancelled() => break,
                        _ = tokio::time::sleep(remaining) => false,
                        _ = service.inner.nudge.notified() => true,
                    };
                    if woke_by_nudge {
                        let last = service
                            .inner
                            .state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .last_attempt_at;
                        if now().saturating_sub(last) < UNPRICED_COOLDOWN.as_secs() {
                            continue;
                        }
                    }
                }

                let outcome = tokio::select! {
                    _ = service.inner.shutdown.cancelled() => break,
                    outcome = service.refresh_once() => outcome,
                };
                match outcome {
                    Ok(RefreshStatus::Updated { count }) => {
                        retry = FIRST_RETRY;
                        tracing::debug!(count, "Refreshed model usage rates from models.dev");
                    }
                    Ok(RefreshStatus::NotModified) => {
                        retry = FIRST_RETRY;
                        tracing::debug!("Model usage rates unchanged (304 Not Modified)");
                    }
                    Err(error) => {
                        tracing::info!(
                            %error,
                            "Model usage rates not refreshed; keeping cached and built-in rates"
                        );
                        let delay = retry;
                        retry = (retry * 2).min(TTL);
                        tokio::select! {
                            _ = service.inner.shutdown.cancelled() => break,
                            _ = tokio::time::sleep(delay) => {}
                            _ = service.inner.nudge.notified() => {}
                        }
                    }
                }
            }
        }));
    }

    pub async fn shutdown(&self) {
        self.inner.shutdown.cancel();
        {
            let mut active = ACTIVE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if active
                .as_ref()
                .and_then(Weak::upgrade)
                .is_some_and(|cur| Arc::ptr_eq(&cur, &self.inner))
            {
                *active = None;
            }
        }
        let handle = self
            .inner
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
    }

    pub async fn refresh_once(&self) -> Result<RefreshStatus, String> {
        let _guard = self.inner.fetch_lock.lock().await;
        let (Some(client), Some(url)) = (&self.inner.client, &self.inner.url) else {
            return Err("remote model rate catalog disabled".into());
        };
        let (etag, has_rates) = {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.last_attempt_at = now();
            (state.etag.clone(), !state.rates.is_empty())
        };
        let send_etag = has_rates.then_some(etag.as_deref()).flatten();
        match catalog::fetch_models_dev(client, url, send_etag).await? {
            FetchOutcome::NotModified { etag: resp_etag } => {
                let fetched_at = now();
                let (saved_etag, rates) = {
                    let mut state = self
                        .inner
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    state.fetched_at = fetched_at;
                    if let Some(next_etag) = resp_etag {
                        state.etag = Some(next_etag);
                    }
                    (state.etag.clone(), state.rates.clone())
                };
                if !rates.is_empty() {
                    self.save(fetched_at, saved_etag, rates)?;
                }
                Ok(RefreshStatus::NotModified)
            }
            FetchOutcome::Updated { etag, rates } => {
                let count = rates.len();
                let fetched_at = now();
                cielon_harness::api_usage::install_catalog_rates(rates.clone());
                {
                    let mut state = self
                        .inner
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    state.rates = rates.clone();
                    state.etag = etag.clone();
                    state.fetched_at = fetched_at;
                }
                self.save(fetched_at, etag, rates)?;
                Ok(RefreshStatus::Updated { count })
            }
        }
    }

    fn save(
        &self,
        fetched_at: u64,
        etag: Option<String>,
        rates: BTreeMap<String, ModelRate>,
    ) -> Result<(), String> {
        let saved = SavedCache {
            schema_version: SCHEMA_VERSION,
            fetched_at,
            url: self.inner.url.clone().unwrap_or_default(),
            etag,
            rates,
        };
        let bytes = serde_json::to_vec(&saved).map_err(|e| e.to_string())?;
        let path = &self.inner.path;
        let write = || -> std::io::Result<()> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let staging = path.with_extension(format!("{}.partial", uuid::Uuid::new_v4()));
            if let Err(error) =
                std::fs::write(&staging, &bytes).and_then(|()| std::fs::rename(&staging, path))
            {
                let _ = std::fs::remove_file(&staging);
                return Err(error);
            }
            Ok(())
        };
        write().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use cielon_proto::ApiUsage;

    struct Reply {
        status: u16,
        etag: Option<&'static str>,
        gzip: bool,
        body: Vec<u8>,
    }

    async fn serve(replies: Vec<Reply>) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let mut seen = Vec::new();
            for reply in replies {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap();
                seen.push(String::from_utf8_lossy(&buf[..n]).into_owned());
                let etag_hdr = reply
                    .etag
                    .map(|e| format!("etag: {e}\r\n"))
                    .unwrap_or_default();
                let enc_hdr = if reply.gzip {
                    "content-encoding: gzip\r\n"
                } else {
                    ""
                };
                let head = format!(
                    "HTTP/1.1 {} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{etag_hdr}{enc_hdr}connection: close\r\n\r\n",
                    reply.status,
                    reply.body.len()
                );
                stream.write_all(head.as_bytes()).await.unwrap();
                stream.write_all(&reply.body).await.unwrap();
            }
            seen
        });
        (format!("http://{addr}/api.json"), handle)
    }

    fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(raw).unwrap();
        enc.finish().unwrap()
    }

    #[test]
    fn env_url_validation_accepts_https_and_allows_opt_out() {
        assert_eq!(
            parse_env_url(None).as_deref(),
            Some(catalog::DEFAULT_URL)
        );
        for off in ["", " ", "off", "OFF", "0", "false", "none"] {
            assert_eq!(parse_env_url(Some(off)), None, "for {off:?}");
        }
        assert_eq!(parse_env_url(Some("http://models.dev/api.json")), None);
        assert_eq!(parse_env_url(Some("not-a-url")), None);
        assert_eq!(
            parse_env_url(Some("https://example.com/rates.json")).as_deref(),
            Some("https://example.com/rates.json")
        );
    }

    #[tokio::test]
    async fn fetches_gzipped_catalog_sends_etag_for_304_and_reloads_offline_cache() {
        let payload = br#"{
            "xai": {
                "models": {
                    "grok-loopback-test-9": {
                        "cost": {
                            "input": 2.0,
                            "output": 8.0,
                            "cache_read": 0.25,
                            "tiers": [
                                {
                                    "input": 4.0,
                                    "output": 16.0,
                                    "cache_read": 0.5,
                                    "tier": { "type": "context", "size": 200000 }
                                }
                            ]
                        }
                    }
                }
            },
            "databricks": {
                "models": {
                    "ignored-reseller-model": {
                        "cost": { "input": 100.0, "output": 200.0 }
                    }
                }
            }
        }"#;
        let (url, server) = serve(vec![
            Reply {
                status: 200,
                etag: Some(r#"W/"etag-v1""#),
                gzip: true,
                body: gzip_bytes(payload),
            },
            Reply {
                status: 304,
                etag: Some(r#""etag-v1""#),
                gzip: false,
                body: Vec::new(),
            },
            Reply {
                status: 500,
                etag: None,
                gzip: false,
                body: b"boom".to_vec(),
            },
        ])
        .await;

        let dir = tempfile::tempdir().unwrap();
        let service = ApiUsageRates::with_url(dir.path(), Some(url.clone()), true);

        // 1. Initial gzipped fetch populates cache + global fallback catalog.
        let first = service.refresh_once().await.unwrap();
        assert_eq!(first, RefreshStatus::Updated { count: 1 });
        let priced = cielon_harness::api_usage::estimate(
            "xai/grok-loopback-test-9-high",
            ApiUsage {
                input: 10_000,
                cache_read: 4_000,
                output: 1_000,
                ..Default::default()
            },
        );
        assert_eq!(priced.unpriced_tokens, 0);
        // 10k*2000 + 4k*250 + 1k*8000 = 29_000_000
        assert_eq!(priced.cost_nanos, 29_000_000);

        // Reseller-only provider was skipped while streaming.
        let skipped = cielon_harness::api_usage::estimate(
            "ignored-reseller-model",
            ApiUsage {
                input: 100,
                output: 10,
                ..Default::default()
            },
        );
        assert_eq!(skipped.unpriced_tokens, 110);

        // 2. Second fetch sends If-None-Match and preserves cache on 304.
        let second = service.refresh_once().await.unwrap();
        assert_eq!(second, RefreshStatus::NotModified);

        // 3. Transient server error keeps last good cached rates.
        assert!(service.refresh_once().await.is_err());

        let requests = server.await.unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests[0].to_ascii_lowercase().contains("accept-encoding: gzip"));
        assert!(!requests[0].to_ascii_lowercase().contains("if-none-match"));
        assert!(
            requests[1]
                .to_ascii_lowercase()
                .contains(r#"if-none-match: w/"etag-v1""#)
        );
        assert!(
            requests[2]
                .to_ascii_lowercase()
                .contains(r#"if-none-match: "etag-v1""#)
        );

        // 4. Cold reload offline (url = None) restores cached rates from disk.
        cielon_harness::api_usage::install_catalog_rates(BTreeMap::new());
        let offline = ApiUsageRates::with_url(dir.path(), None, false);
        assert_eq!(offline.inner.state.lock().unwrap().rates.len(), 1);
        let reloaded = cielon_harness::api_usage::estimate(
            "grok-loopback-test-9",
            ApiUsage {
                input: 200_001,
                output: 1_000,
                ..Default::default()
            },
        );
        assert_eq!(reloaded.unpriced_tokens, 0);
        // >200k tier: 200_001 * 4000 + 1_000 * 16000 = 816_004_000
        assert_eq!(reloaded.cost_nanos, 816_004_000);
    }
}
