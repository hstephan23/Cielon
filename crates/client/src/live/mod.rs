pub(crate) mod delivery;
pub(crate) mod direct;
pub(crate) mod escort;
pub(crate) mod held;
pub(crate) mod path_gate;
pub(crate) mod relay;
pub(crate) mod room;
pub(crate) mod urls;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use cielon_doc::{REGISTRY_DOC_ID, RegistryDoc};
use cielon_sync::{
    DocsStore, OrgClient, OrgTokenRefresher, RegistryClient, RegistryEvent,
    RegistryTransport, RegistryTuning, SyncError, UrlProvider,
};

use crate::client::ClientInner;
use crate::error::{ClientError, Result};
use crate::{lock, now_ms};

pub(crate) const JOIN_RETRY_BASE: Duration = Duration::from_millis(500);
pub(crate) const JOIN_RETRY_CAP: Duration = Duration::from_secs(16);
const PRESENCE_INTERVAL: Duration = Duration::from_secs(15);
const REGISTRY_SAVE_DEBOUNCE: Duration = Duration::from_secs(1);
const OFFLINE_PARK: Duration = Duration::from_secs(30);

pub(crate) async fn wait_backoff_with_env(
    cancel: &CancellationToken,
    wait: Duration,
    env: &cielon_sync::SyncEnv,
) -> bool {
    let mut wake = env.signals.subscribe_wake();
    let mut online = env.signals.subscribe_online();
    while online.try_recv().is_ok() {}
    let jitter = Duration::from_millis((env.wall_ms().unsigned_abs() % 250) + 1);
    let wait = if env.signals.path_is_offline() {
        wait.max(OFFLINE_PARK)
    } else {
        wait + jitter
    };
    tokio::select! {
        _ = cancel.cancelled() => return false,
        _ = tokio::time::sleep(wait) => {}
        _ = wake.recv() => {}
        _ = online.recv() => {}
    }
    tokio::select! {
        _ = cancel.cancelled() => false,
        _ = env.signals.until_awake() => true,
    }
}

#[derive(Clone)]
pub(crate) struct Bearer(pub(crate) Weak<ClientInner>);

impl Bearer {
    pub(crate) async fn get(&self) -> std::result::Result<String, SyncError> {
        let Some(inner) = self.0.upgrade() else {
            return Err(SyncError::Closed);
        };
        match inner.tokens.bearer().await {
            Ok(token) => Ok(token),
            Err(ClientError::Auth(reason)) => Err(SyncError::Auth(reason)),
            Err(err) => Err(SyncError::TemporarilyUnavailable(err.to_string())),
        }
    }
}

#[async_trait::async_trait]
impl cielon_rpc::TokenSource for Bearer {
    async fn token(&self) -> std::result::Result<String, cielon_rpc::TokenError> {
        match self.get().await {
            Ok(token) => Ok(token),
            Err(SyncError::Auth(_) | SyncError::Closed) => Err(cielon_rpc::TokenError::SignedOut),
            Err(err) => Err(cielon_rpc::TokenError::TemporarilyUnavailable(
                err.to_string(),
            )),
        }
    }
}

struct RegistryUrl {
    bearer: Bearer,
    edge: String,
    org_id: String,
    device_id: String,
}

impl UrlProvider for RegistryUrl {
    fn url(&self) -> BoxFuture<'static, std::result::Result<String, SyncError>> {
        let bearer = self.bearer.clone();
        let (edge, org, device) = (
            self.edge.clone(),
            self.org_id.clone(),
            self.device_id.clone(),
        );
        Box::pin(async move {
            let token = bearer.get().await?;
            Ok(urls::registry_ws(&edge, &org, &token, &device))
        })
    }
}

struct OrgUrl {
    bearer: Bearer,
    edge: String,
    org_id: String,
    device_id: String,
}

impl UrlProvider for OrgUrl {
    fn url(&self) -> BoxFuture<'static, std::result::Result<String, SyncError>> {
        let bearer = self.bearer.clone();
        let (edge, org, device) = (
            self.edge.clone(),
            self.org_id.clone(),
            self.device_id.clone(),
        );
        Box::pin(async move {
            let token = bearer.get().await?;
            Ok(urls::org_ws(&edge, &org, &token, &device))
        })
    }
}

struct RegistryHttp {
    bearer: Bearer,
    edge: String,
    org_id: String,
    device_id: String,
    relay: bool,
}

fn http_err(err: reqwest::Error) -> SyncError {
    SyncError::WebSocket(err.to_string())
}

impl RegistryTransport for RegistryHttp {
    fn fetch(&self, since: u64) -> BoxFuture<'static, std::result::Result<String, SyncError>> {
        let bearer = self.bearer.clone();
        let url = urls::registry_rows(&self.edge, &self.org_id, &self.device_id, since, self.relay);
        Box::pin(async move {
            let token = bearer.get().await?;
            let response = crate::auth::http()
                .get(url)
                .bearer_auth(token)
                .send()
                .await
                .map_err(http_err)?;
            if !response.status().is_success() {
                return Err(SyncError::Protocol(format!(
                    "registry pull http {}",
                    response.status()
                )));
            }
            response.text().await.map_err(http_err)
        })
    }

    fn push(&self, body: String) -> BoxFuture<'static, std::result::Result<String, SyncError>> {
        let bearer = self.bearer.clone();
        let url = urls::registry_push(&self.edge, &self.org_id, &self.device_id);
        Box::pin(async move {
            let token = bearer.get().await?;
            let response = crate::auth::http()
                .post(url)
                .bearer_auth(token)
                .header("content-type", "application/json")
                .body(body)
                .send()
                .await
                .map_err(http_err)?;
            let status = response.status();
            if matches!(status.as_u16(), 400 | 413) {
                // The room refused this batch; the body says why.
                let body = response.text().await.unwrap_or_default();
                return Err(SyncError::Refused(if body.is_empty() {
                    format!("registry push http {status}")
                } else {
                    body
                }));
            }
            if !status.is_success() {
                return Err(SyncError::Protocol(format!("registry push http {status}")));
            }
            response.text().await.map_err(http_err)
        })
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RegistryPosture {
    pub connected: bool,
    pub synced: bool,
    pub retry_at_ms: Option<i64>,
    pub last_failure: Option<String>,
}

pub(crate) struct LiveBackend {
    pub(crate) edge: String,
    pub(crate) store: Arc<DocsStore>,
    pub(crate) runtime: tokio::runtime::Handle,
    pub(crate) sync_env: cielon_sync::SyncEnv,
    registry: Mutex<Option<RegistryClient>>,
    org: Mutex<Option<OrgClient>>,
    registry_retry_at: AtomicI64,
    registry_failure: Mutex<Option<String>>,
    registry_save: Arc<Notify>,
    registry_save_gate: Mutex<()>,
    registry_dirty: Arc<AtomicBool>,
    last_liveness_probe: AtomicI64,
    pub(crate) relay: relay::Relay,
    pub(crate) direct: std::sync::OnceLock<Option<cielon_preview::viewer::ViewerPeers>>,
    pub(crate) escorts: escort::Escorts,
    pub(crate) held: held::HeldSends,
    pub(crate) delivery_wake: Arc<Notify>,
    cancel: CancellationToken,
}

impl LiveBackend {
    pub(crate) fn open(
        data_dir: &std::path::Path,
        device_id: &str,
    ) -> Result<(DocsStore, RegistryDoc)> {
        std::fs::create_dir_all(data_dir).map_err(|e| ClientError::Storage(e.to_string()))?;
        let store = DocsStore::open(data_dir).map_err(|e| ClientError::Storage(e.to_string()))?;
        let registry = match store.load_snapshot(REGISTRY_DOC_ID) {
            Ok(Some(bytes)) => RegistryDoc::from_bytes(&bytes, device_id).unwrap_or_else(|err| {
                tracing::warn!(error = %err, "registry snapshot unreadable; starting fresh");
                RegistryDoc::new(device_id.to_owned())
            }),
            _ => RegistryDoc::new(device_id.to_owned()),
        };
        Ok((store, registry))
    }

    pub(crate) fn new(inner: &Arc<ClientInner>, store: DocsStore) -> Self {
        Self::new_with_runtime(inner, store, inner.runtime.clone(), inner.sync_env.clone())
    }

    pub(crate) fn new_with_runtime(
        inner: &Arc<ClientInner>,
        store: DocsStore,
        runtime: tokio::runtime::Handle,
        sync_env: cielon_sync::SyncEnv,
    ) -> Self {
        let bearer = Bearer(Arc::downgrade(inner));
        let edge = inner.config.edge_base().to_owned();
        let store = Arc::new(store);
        Self {
            relay: relay::Relay::new(inner, &edge, inner.credentials.org_id(), bearer),
            direct: std::sync::OnceLock::new(),
            escorts: escort::Escorts::new(&inner.config.data_dir),
            held: held::HeldSends::default(),
            delivery_wake: Arc::new(Notify::new()),
            edge,
            store,
            runtime,
            sync_env,
            registry: Mutex::new(None),
            org: Mutex::new(None),
            registry_retry_at: AtomicI64::new(0),
            registry_failure: Mutex::new(None),
            registry_save: Arc::new(Notify::new()),
            registry_save_gate: Mutex::new(()),
            registry_dirty: Arc::new(AtomicBool::new(false)),
            last_liveness_probe: AtomicI64::new(0),
            cancel: inner.cancel.child_token(),
        }
    }

    pub(crate) fn bearer(inner: &Arc<ClientInner>) -> Bearer {
        Bearer(Arc::downgrade(inner))
    }

    pub(crate) fn start(&self, inner: &Arc<ClientInner>) {
        let path = inner.path_gate();
        let weak = Arc::downgrade(inner);
        let cancel = self.cancel.clone();
        self.runtime.spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = path.ready() => {}
            }
            let Some(inner) = weak.upgrade() else { return };
            if let Some(live) = inner.live() {
                let _ = live.direct.set(direct::start(&inner));
            }
        });
        self.spawn_registry(inner);
        self.spawn_org(inner);
        self.spawn_registry_saver(inner);
        self.escorts.respawn(inner);
        self.held.resume(inner);
        delivery::start(inner, self.delivery_wake.clone(), self.cancel.clone());
    }

    pub(crate) fn direct(&self) -> Option<&cielon_preview::viewer::ViewerPeers> {
        self.direct.get().and_then(Option::as_ref)
    }

    pub(crate) fn stop(&self) {
        if let Some(direct) = self.direct() {
            direct.stop();
        }
        self.cancel.cancel();
        if let Some(client) = lock(&self.registry).take() {
            self.runtime.spawn(client.shutdown());
        }
        if let Some(org) = lock(&self.org).take() {
            self.runtime.spawn(org.shutdown());
        }
        self.relay.shutdown();
        self.flush_registry_now_with(None);
    }

    pub(crate) fn registry_posture(&self) -> RegistryPosture {
        match lock(&self.registry).as_ref() {
            Some(client) => {
                let stats = client.stats();
                let reconnect = client.reconnect_state();
                RegistryPosture {
                    connected: stats.connected,
                    synced: stats.synced,
                    retry_at_ms: (reconnect.retry_at_ms > 0).then_some(reconnect.retry_at_ms),
                    last_failure: reconnect.last_failure,
                }
            }
            None => {
                let at = self.registry_retry_at.load(Ordering::Acquire);
                RegistryPosture {
                    connected: false,
                    synced: false,
                    retry_at_ms: (at > 0).then_some(at),
                    last_failure: lock(&self.registry_failure).clone(),
                }
            }
        }
    }

    pub(crate) fn presence(&self) -> Option<HashMap<String, i64>> {
        lock(&self.registry).as_ref().map(RegistryClient::presence)
    }

    pub(crate) fn registry_written(&self) {
        if let Some(client) = lock(&self.registry).as_ref() {
            client.nudge();
        }
        self.mark_registry_dirty();
    }

    pub(crate) fn mark_registry_dirty(&self) {
        self.registry_dirty.store(true, Ordering::Release);
        self.registry_save.notify_one();
    }

    pub(crate) fn probe_health(&self) {
        let url = urls::health(&self.edge);
        let signals = self.sync_env.signals.clone();
        self.runtime.spawn(async move {
            let ok = crate::auth::http()
                .get(url)
                .timeout(Duration::from_secs(3))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success());
            if ok {
                signals.notify_online();
            }
        });
    }

    pub(crate) fn check_registry_liveness(&self, peers_known: bool) {
        if !peers_known {
            return;
        }
        let guard = lock(&self.registry);
        let Some(client) = guard.as_ref() else { return };
        let stats = client.stats();
        let now = now_ms();
        let last_probe = self.last_liveness_probe.load(Ordering::Acquire);
        if stats.connected
            && stats.last_pushed_ms > 0
            && now - stats.last_pushed_ms > 60_000
            && now - last_probe > 60_000
        {
            self.last_liveness_probe.store(now, Ordering::Release);
            client.probe();
        }
    }

    pub(crate) fn kick(&self) {
        if let Some(client) = lock(&self.registry).as_ref() {
            if client.stats().connected {
                client.probe();
            } else {
                client.redial();
            }
        }
        if let Some(org) = lock(&self.org).as_ref() {
            org.redial();
        }
        self.sync_env.signals.notify_online();
    }

    pub(crate) fn org_removed_share_version(&self, chat_id: &str) -> Option<u64> {
        lock(&self.org)
            .as_ref()
            .and_then(|org| org.removed_share_version(chat_id))
    }

    fn flush_registry_now_with(&self, inner: Option<&ClientInner>) {
        if !self.registry_dirty.swap(false, Ordering::AcqRel) {
            return;
        }
        let Some(inner) = inner else { return };
        if let Err(err) = self.persist_registry(inner) {
            self.registry_dirty.store(true, Ordering::Release);
            tracing::warn!(error = %err, "registry snapshot save failed");
        }
    }

    pub(crate) fn persist_registry(&self, inner: &ClientInner) -> Result<()> {
        let _gate = lock(&self.registry_save_gate);
        let bytes = inner.workspace.mutate(|doc| doc.to_bytes())?;
        self.store
            .save_snapshot(REGISTRY_DOC_ID, &bytes)
            .map_err(|err| ClientError::Storage(err.to_string()))
    }

    pub(crate) fn flush_registry(&self, inner: &ClientInner) {
        self.flush_registry_now_with(Some(inner));
    }

    fn spawn_registry_saver(&self, inner: &Arc<ClientInner>) {
        let weak = Arc::downgrade(inner);
        let cancel = self.cancel.clone();
        let wake = self.registry_save.clone();
        let dirty = self.registry_dirty.clone();
        self.runtime.spawn(async move {
            loop {
                let wait = wake.notified();
                if !dirty.load(Ordering::Acquire) {
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = wait => {}
                    }
                }
                tokio::select! {
                    _ = cancel.cancelled() => {}
                    _ = tokio::time::sleep(REGISTRY_SAVE_DEBOUNCE) => {}
                }
                let Some(inner) = weak.upgrade() else { return };
                let weak_inner = Arc::downgrade(&inner);
                drop(inner);
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some(inner) = weak_inner.upgrade()
                        && let Some(live) = inner.live()
                    {
                        live.flush_registry(&inner);
                    }
                })
                .await;
                if cancel.is_cancelled() {
                    return;
                }
            }
        });
    }

    fn spawn_registry(&self, inner: &Arc<ClientInner>) {
        let weak = Arc::downgrade(inner);
        let cancel = self.cancel.clone();
        let provider: Arc<dyn UrlProvider> = Arc::new(RegistryUrl {
            bearer: Self::bearer(inner),
            edge: self.edge.clone(),
            org_id: inner.credentials.org_id().to_owned(),
            device_id: inner.config.device_id.clone(),
        });
        let transport: Arc<dyn RegistryTransport> = Arc::new(RegistryHttp {
            bearer: Self::bearer(inner),
            edge: self.edge.clone(),
            org_id: inner.credentials.org_id().to_owned(),
            device_id: inner.config.device_id.clone(),
            relay: inner.config.relay_layer,
        });
        let doc = inner.workspace.doc().clone();
        let device_id = inner.config.device_id.clone();
        let path = inner.path_gate();
        let sync_env = self.sync_env.clone();
        self.runtime.spawn(async move {
            let mut backoff = JOIN_RETRY_BASE;
            let client = loop {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = path.ready() => {}
                }
                let attempt = RegistryClient::connect_via_transport_with_env(
                    provider.clone(),
                    doc.clone(),
                    &device_id,
                    RegistryTuning::default(),
                    transport.clone(),
                    sync_env.clone(),
                );
                let result = tokio::select! {
                    _ = cancel.cancelled() => return,
                    result = tokio::time::timeout(Duration::from_secs(60), attempt) => result,
                };
                let failure = match result {
                    Ok(Ok(client)) => break client,
                    Ok(Err(err)) => err.to_string(),
                    Err(_) => "registry join timed out".to_owned(),
                };
                let Some(inner) = weak.upgrade() else { return };
                if let Some(live) = inner.live() {
                    *lock(&live.registry_failure) = Some(failure);
                    live.registry_retry_at
                        .store(sync_env.wall_ms() + backoff.as_millis() as i64, Ordering::Release);
                }
                drop(inner);
                if !wait_backoff_with_env(&cancel, backoff, &sync_env).await {
                    return;
                }
                backoff = (backoff * 2).min(JOIN_RETRY_CAP);
            };
            client.set_presence(sync_env.wall_ms());
            let mut events = client.events();
            {
                let Some(inner) = weak.upgrade() else { return };
                let Some(live) = inner.live() else { return };
                live.registry_retry_at.store(0, Ordering::Release);
                *lock(&live.registry_failure) = None;
                *lock(&live.registry) = Some(client);
                drop(inner);
            }
            if let Some(inner) = weak.upgrade() {
                inner.registry_changed();
            }
            let mut beat = tokio::time::interval(PRESENCE_INTERVAL);
            beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            beat.tick().await;
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = beat.tick() => {
                        let Some(inner) = weak.upgrade() else { return };
                        if inner.is_foreground()
                            && let Some(live) = inner.live()
                            && let Some(client) = lock(&live.registry).as_ref()
                        {
                            client.set_presence(now_ms());
                        }
                        inner.presence_changed();
                    }
                    event = events.recv() => {
                        let Some(inner) = weak.upgrade() else { return };
                        match event {
                            Ok(RegistryEvent::Applied | RegistryEvent::Connected) => inner.registry_changed(),
                            Ok(RegistryEvent::Presence) => inner.presence_changed(),
                            Ok(RegistryEvent::Disconnected) => inner.connectivity_changed(),
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => inner.registry_changed(),
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                        }
                    }
                }
            }
        });
    }

    fn spawn_org(&self, inner: &Arc<ClientInner>) {
        let org_id = inner.credentials.org_id().trim().to_owned();
        if org_id.is_empty() {
            return;
        }
        let provider: Arc<dyn UrlProvider> = Arc::new(OrgUrl {
            bearer: Self::bearer(inner),
            edge: self.edge.clone(),
            org_id,
            device_id: inner.config.device_id.clone(),
        });
        let weak_ref = Arc::downgrade(inner);
        let refresher: OrgTokenRefresher = Arc::new(move || {
            let weak = weak_ref.clone();
            Box::pin(async move {
                let Some(inner) = weak.upgrade() else {
                    return Err(SyncError::Closed);
                };
                inner
                    .tokens
                    .force_refresh()
                    .await
                    .map_err(|err| SyncError::Auth(err.to_string()))
            })
        });
        let token_changes = inner.tokens.subscribe_token_changes();
        let weak = Arc::downgrade(inner);
        let cancel = self.cancel.clone();
        let path = inner.path_gate();
        let runtime = self.runtime.clone();
        let sync_env = self.sync_env.clone();
        self.runtime.spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = path.ready() => {}
            }
            let Some(inner) = weak.upgrade() else { return };
            let Some(live) = inner.live() else { return };
            let org_client = OrgClient::spawn_with_env(
                provider,
                Some(token_changes),
                Some(refresher),
                sync_env,
            );
            let mut events = org_client.events();
            if org_client.connected() {
                inner.sync_org_from_client(&org_client);
            }
            {
                let mut slot = lock(&live.org);
                if cancel.is_cancelled() {
                    runtime.spawn(org_client.shutdown());
                    return;
                }
                *slot = Some(org_client);
            }
            drop(inner);
            loop {
                let event = tokio::select! {
                    _ = cancel.cancelled() => return,
                    event = events.recv() => event,
                };
                let Some(inner) = weak.upgrade() else { return };
                match event {
                    Ok(ev) => inner.handle_org_event(ev),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(live) = inner.live()
                            && let Some(org) = lock(&live.org).as_ref()
                        {
                            inner.sync_org_from_client(org);
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }
}

pub(crate) mod b64 {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub(crate) fn encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
            out.push(ALPHABET[(n >> 18) as usize & 63] as char);
            out.push(ALPHABET[(n >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 {
                ALPHABET[(n >> 6) as usize & 63] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                ALPHABET[n as usize & 63] as char
            } else {
                '='
            });
        }
        out
    }

    pub(crate) fn decode(input: &str) -> Option<Vec<u8>> {
        fn value(c: u8) -> Option<u32> {
            Some(match c {
                b'A'..=b'Z' => (c - b'A') as u32,
                b'a'..=b'z' => (c - b'a' + 26) as u32,
                b'0'..=b'9' => (c - b'0' + 52) as u32,
                b'+' | b'-' => 62,
                b'/' | b'_' => 63,
                _ => return None,
            })
        }
        let mut out = Vec::with_capacity(input.len() / 4 * 3);
        let mut buffer = 0u32;
        let mut bits = 0u32;
        for &c in input.as_bytes() {
            if c == b'=' {
                break;
            }
            if c.is_ascii_whitespace() {
                continue;
            }
            buffer = (buffer << 6) | value(c)?;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buffer >> bits) as u8);
                buffer &= (1 << bits) - 1;
            }
        }
        Some(out)
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn round_trips() {
            for len in 0..20 {
                let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
                assert_eq!(super::decode(&super::encode(&bytes)).unwrap(), bytes);
            }
            assert_eq!(super::encode(b"hello"), "aGVsbG8=");
        }
    }
}
