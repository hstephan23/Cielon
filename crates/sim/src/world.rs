//! Real clients, documents and SQLite stores. A machine retains only its
//! directory, clock and independent entropy stream across a power cut.
use crate::{clock::SimClock, network::SimNetwork, rng::SimEntropy};
use cielon_doc::{RegistryDoc, SessionDoc};
use cielon_sync::{
    ChatClient, ChatDocSink, ChatTuning, Clock, DocsStore, Entropy, NodeSignals, RegistryClient,
    RegistryEvent, RegistryTuning, StoreFault, SyncEnv,
    chat_client::RowImportOutcome,
    chat_relay::{RelayHandle, RelayImport, RelayPolicy},
};
use loro::{ExportMode, LoroDoc, VersionVector};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use tempfile::TempDir;
use tokio::time::Instant;

pub const DOC: &str = "session";
const REG: &str = "registry";

struct Sink {
    session: Arc<SessionDoc>,
    store: Arc<DocsStore>,
    cursor: AtomicU64,
    alive: AtomicBool,
}

impl Sink {
    fn snapshot(&self) -> Result<(), String> {
        if !self.alive.load(Ordering::Relaxed) {
            return Err("node stopped".into());
        }
        let bytes = self.session.export_snapshot().map_err(|e| e.to_string())?;
        self.store
            .save_verified_snapshot_with_cursor(DOC, &bytes, self.cursor.load(Ordering::Relaxed), 1)
            .map_err(|e| e.to_string())
    }
}

impl ChatDocSink for Sink {
    fn cursor_is_verified(&self) -> bool {
        true
    }
    fn reset_cursor(&self, at: u64) {
        self.cursor.store(at, Ordering::Relaxed);
    }
    fn pending_updates(&self) -> Result<Vec<(String, Vec<u8>)>, String> {
        self.store
            .pending_non_rejected_chat_updates(DOC)
            .map_err(|e| e.to_string())
    }
    fn persist_update(&self, batch: &str, bytes: &[u8]) -> Result<(), String> {
        self.store
            .enqueue_chat_update(DOC, batch, bytes)
            .map_err(|e| e.to_string())
    }
    fn acknowledge_update(&self, batch: &str) -> Result<(), String> {
        // Never retire the last local copy until the snapshot is durable.
        self.snapshot()?;
        self.store
            .acknowledge_chat_update(DOC, batch)
            .map_err(|e| e.to_string())
    }
    fn reject_update(&self, batch: &str) -> Result<(), String> {
        self.store
            .reject_chat_update(DOC, batch)
            .map_err(|e| e.to_string())
    }
    fn apply_row(&self, bytes: &[u8], cursor: u64) -> RowImportOutcome {
        if self.session.import(bytes).unwrap().pending.is_some() {
            return RowImportOutcome::PendingDependencies;
        }
        self.advance_cursor(cursor);
        RowImportOutcome::Applied
    }
    fn apply_checkpoint(&self, bytes: &[u8], cursor: u64) -> Result<(), String> {
        self.session.import(bytes).map_err(|e| e.to_string())?;
        self.advance_cursor(cursor);
        self.snapshot()
    }
    fn advance_cursor(&self, at: u64) {
        self.cursor.fetch_max(at, Ordering::Relaxed);
    }
    fn contains_frontier(&self, frontier: &[u8]) -> bool {
        VersionVector::decode(frontier)
            .is_ok_and(|v| !v.is_empty() && self.session.doc().oplog_vv().includes_vv(&v))
    }
    fn relay_version(&self) -> Option<Vec<u8>> {
        Some(self.session.doc().oplog_vv().encode())
    }
    fn relay_lacks(&self, bytes: &[u8]) -> bool {
        VersionVector::decode(bytes).is_ok_and(|v| !self.session.doc().oplog_vv().includes_vv(&v))
    }
    fn relay_behind(&self, bytes: &[u8]) -> bool {
        VersionVector::decode(bytes).is_ok_and(|v| !v.includes_vv(&self.session.doc().oplog_vv()))
    }
    fn relay_export(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        let since = VersionVector::decode(bytes).ok()?;
        if !self.alive.load(Ordering::Relaxed) {
            return None;
        }
        if since.includes_vv(&self.session.doc().oplog_vv()) {
            return Some(Vec::new());
        }
        self.session.export(ExportMode::updates(&since)).ok()
    }
    fn relay_import(&self, bytes: &[u8], _: bool) -> RelayImport {
        if !self.alive.load(Ordering::Relaxed) {
            return RelayImport::Unreadable;
        }
        match self.session.import(bytes) {
            Ok(status) if status.pending.is_some() => RelayImport::Parked,
            Ok(_) => RelayImport::Applied,
            Err(_) => RelayImport::Unreadable,
        }
    }
    fn relay_durable(&self) -> bool {
        self.snapshot().is_ok()
    }
}

pub struct SimNode {
    pub id: String,
    pub env: SyncEnv,
    pub store: Arc<DocsStore>,
    pub session: Arc<SessionDoc>,
    pub chat: ChatClient,
    pub relay: RelayHandle,
    pub registry: RegistryClient,
    sink: Arc<Sink>,
    writer: tokio::task::JoinHandle<()>,
}

impl Drop for SimNode {
    fn drop(&mut self) {
        self.sink.alive.store(false, Ordering::Relaxed);
        self.writer.abort();
        // ChatClient and RegistryClient abort their actors on drop. The
        // relay driver owns only a weak input and exits on channel close.
    }
}

impl SimNode {
    pub fn fault(&self, fault: Option<StoreFault>) {
        self.store.set_fault_hook(
            fault.map(|f| Arc::new(move |_: &str| Some(f)) as cielon_sync::StoreFaultHook),
        );
    }

    pub fn publish_since(&self, since: &VersionVector) {
        let bytes = self.session.export(ExportMode::updates(since)).unwrap();
        self.chat.enqueue_update(bytes.clone());
        self.relay.local_update(bytes, true);
    }

    pub fn message(&self, id: &str, text: &str) {
        let since = self.session.doc().oplog_vv();
        self.session
            .write_user_message(id, &self.id, text, self.env.wall_ms())
            .unwrap();
        self.publish_since(&since);
    }

    pub fn edit_registry(&self, edit: impl FnOnce(&mut RegistryDoc)) {
        let mut doc = self.registry.doc().lock().unwrap();
        edit(&mut doc);
        self.store
            .save_snapshot(REG, &doc.to_bytes().unwrap())
            .unwrap();
        drop(doc);
        self.registry.nudge();
    }

    pub fn snapshot(&self) {
        self.sink.snapshot().unwrap();
        let bytes = self.registry.doc().lock().unwrap().to_bytes().unwrap();
        self.store.save_snapshot(REG, &bytes).unwrap();
    }
}

struct Machine {
    node: Option<SimNode>,
    dir: TempDir,
    clock: SimClock,
    entropy: Arc<SimEntropy>,
}

pub struct SimWorld {
    pub net: SimNetwork,
    machines: Vec<Machine>,
}

impl SimWorld {
    pub async fn new(seed: u64) -> Self {
        Self::with_skews(seed, &[0, -45_000, 12_000]).await
    }

    pub async fn with_skews(seed: u64, skews: &[i64]) -> Self {
        let origin = Instant::now();
        let rng = SimEntropy::new(seed);
        let machines = skews
            .iter()
            .map(|&skew_ms| Machine {
                dir: tempfile::tempdir().unwrap(),
                clock: SimClock { origin, skew_ms },
                entropy: Arc::new(SimEntropy::new(rng.u64())),
                node: None,
            })
            .collect();
        let mut world = Self {
            net: SimNetwork::new(seed),
            machines,
        };
        for i in 0..skews.len() {
            world.reboot_node(i).await;
        }
        world
    }

    pub fn node(&self, i: usize) -> &SimNode {
        self.machines[i].node.as_ref().expect("node is offline")
    }

    pub fn online(&self) -> impl Iterator<Item = &SimNode> {
        self.machines.iter().filter_map(|m| m.node.as_ref())
    }

    pub fn kill_node(&mut self, i: usize) {
        if let Some(node) = self.machines[i].node.take() {
            self.net.close(&node.id, 1006);
            drop(node);
        }
    }

    pub async fn reboot_node(&mut self, i: usize) {
        self.kill_node(i);
        tokio::task::yield_now().await;
        let m = &mut self.machines[i];
        let id = format!("node-{i}");
        let endpoint = self.net.endpoint(&id);
        let env = SyncEnv::new(
            Arc::new(m.clock),
            m.entropy.clone(),
            NodeSignals::isolated(),
        );
        let store = Arc::new(DocsStore::open(m.dir.path()).unwrap());
        let doc = LoroDoc::new();
        doc.set_peer_id(env.entropy.peer_id()).unwrap();
        let session = Arc::new(SessionDoc::from_doc(doc));
        let mut cursor = 0;
        if let Some((bytes, at, _)) = store.load_snapshot_with_cursor(DOC).unwrap() {
            session.import(&bytes).unwrap();
            cursor = at;
        }
        for (_, bytes) in store.pending_non_rejected_chat_updates(DOC).unwrap() {
            session.import(&bytes).unwrap();
        }
        let sink = Arc::new(Sink {
            session: session.clone(),
            store: store.clone(),
            cursor: AtomicU64::new(cursor),
            alive: AtomicBool::new(true),
        });
        let relay = RelayHandle::spawn_with_env(
            &id,
            sink.clone(),
            RelayPolicy {
                confirm_queue: i == 0,
            },
            env.clone(),
        );
        relay.set_hello(true, true);
        if i != 0 {
            relay.set_host(Some("node-0".into()));
        }
        let clock = m.clock;
        let now = Arc::new(move || clock.wall_ms());
        let mut registry_doc = match store.load_snapshot(REG).unwrap() {
            Some(bytes) => RegistryDoc::from_bytes(&bytes, &id).unwrap(),
            None => RegistryDoc::with_clock(&id, now.clone()),
        };
        registry_doc.set_clock(now);
        let registry_doc = Arc::new(Mutex::new(registry_doc));
        let (chat, registry) = tokio::join!(
            ChatClient::connect_with_connector_and_env(
                endpoint.clone(),
                sink.clone(),
                endpoint.clone(),
                &id,
                cursor,
                ChatTuning::default(),
                None,
                Some(relay.clone()),
                false,
                env.clone()
            ),
            RegistryClient::connect_with_connector_and_env(
                endpoint,
                registry_doc.clone(),
                &id,
                RegistryTuning::default(),
                None,
                env.clone()
            )
        );
        let registry = registry.unwrap();
        let mut events = registry.events();
        let disk = store.clone();
        let writer = tokio::spawn(async move {
            while let Ok(event) = events.recv().await {
                if matches!(event, RegistryEvent::Applied | RegistryEvent::Connected) {
                    let bytes = registry_doc.lock().unwrap().to_bytes().unwrap();
                    let _ = disk.save_snapshot(REG, &bytes);
                }
            }
        });
        m.node = Some(SimNode {
            id,
            env,
            store,
            session,
            chat: chat.unwrap(),
            relay,
            registry,
            sink,
            writer,
        });
    }
}
