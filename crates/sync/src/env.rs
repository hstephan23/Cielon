use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{broadcast, watch};

use crate::budget::Budget;

pub trait Clock: Send + Sync {
    fn wall_ms(&self) -> i64;
    fn now(&self) -> tokio::time::Instant;
    fn next_beat(&self, period: Duration) -> tokio::time::Instant {
        let now = self.now();
        let period_ns = period.as_nanos().max(1);
        let wall_ns = (self.wall_ms().max(0) as u128).saturating_mul(1_000_000);
        let mut wait = period_ns - wall_ns % period_ns;
        if wait < 100_000_000 && period_ns > 200_000_000 {
            wait += period_ns;
        }
        now + Duration::from_nanos(wait.min(u64::MAX as u128) as u64)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn wall_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    fn now(&self) -> tokio::time::Instant {
        tokio::time::Instant::now()
    }

    fn next_beat(&self, period: Duration) -> tokio::time::Instant {
        crate::wake::next_beat(period)
    }
}

pub trait Entropy: Send + Sync {
    fn u64(&self) -> u64;

    fn uuid_v4(&self) -> String {
        let hi = self.u64();
        let lo = self.u64();
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&hi.to_le_bytes());
        bytes[8..].copy_from_slice(&lo.to_le_bytes());
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        uuid::Uuid::from_bytes(bytes).to_string()
    }

    fn peer_id(&self) -> u64 {
        self.u64().max(1)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct OsEntropy;

impl Entropy for OsEntropy {
    fn u64(&self) -> u64 {
        u64::from_le_bytes(uuid::Uuid::new_v4().as_bytes()[..8].try_into().unwrap())
    }

    fn uuid_v4(&self) -> String {
        uuid::Uuid::new_v4().to_string()
    }
}

struct IsolatedSignals {
    wake: broadcast::Sender<()>,
    online: broadcast::Sender<()>,
    path_offline: AtomicBool,
    resting: watch::Sender<bool>,
    budget: Arc<Budget>,
}

enum SignalsKind {
    Global,
    Isolated(IsolatedSignals),
}

pub struct NodeSignals {
    kind: SignalsKind,
}

impl NodeSignals {
    pub fn global() -> Arc<Self> {
        Arc::new(Self {
            kind: SignalsKind::Global,
        })
    }

    pub fn isolated() -> Arc<Self> {
        Self::isolated_with_budget(Budget::new(32, 4, 8))
    }

    pub fn isolated_with_budget(budget: Arc<Budget>) -> Arc<Self> {
        let (wake, _) = broadcast::channel(8);
        let (online, _) = broadcast::channel(8);
        let (resting, _) = watch::channel(false);
        Arc::new(Self {
            kind: SignalsKind::Isolated(IsolatedSignals {
                wake,
                online,
                path_offline: AtomicBool::new(false),
                resting,
                budget,
            }),
        })
    }

    pub fn subscribe_wake(&self) -> broadcast::Receiver<()> {
        match &self.kind {
            SignalsKind::Global => crate::wake::subscribe(),
            SignalsKind::Isolated(s) => s.wake.subscribe(),
        }
    }

    pub fn notify_wake(&self) {
        match &self.kind {
            SignalsKind::Global => crate::wake::notify_wake(),
            SignalsKind::Isolated(s) => {
                let _ = s.wake.send(());
            }
        }
    }

    pub fn subscribe_online(&self) -> broadcast::Receiver<()> {
        match &self.kind {
            SignalsKind::Global => crate::wake::subscribe_online(),
            SignalsKind::Isolated(s) => s.online.subscribe(),
        }
    }

    pub fn notify_online(&self) {
        match &self.kind {
            SignalsKind::Global => crate::wake::notify_online(),
            SignalsKind::Isolated(s) => {
                let _ = s.online.send(());
            }
        }
    }

    pub fn set_path_online(&self, online: bool) {
        match &self.kind {
            SignalsKind::Global => crate::wake::set_path_online(online),
            SignalsKind::Isolated(s) => {
                let was_offline = s.path_offline.swap(!online, Ordering::Relaxed);
                if online && was_offline {
                    let _ = s.online.send(());
                }
            }
        }
    }

    pub fn path_is_offline(&self) -> bool {
        match &self.kind {
            SignalsKind::Global => crate::wake::path_is_offline(),
            SignalsKind::Isolated(s) => s.path_offline.load(Ordering::Relaxed),
        }
    }

    pub fn set_resting(&self, rest: bool) {
        match &self.kind {
            SignalsKind::Global => crate::wake::set_resting(rest),
            SignalsKind::Isolated(s) => {
                let was = s.resting.send_replace(rest);
                if was && !rest {
                    let _ = s.online.send(());
                }
            }
        }
    }

    pub fn is_resting(&self) -> bool {
        match &self.kind {
            SignalsKind::Global => crate::wake::is_resting(),
            SignalsKind::Isolated(s) => *s.resting.borrow(),
        }
    }

    pub async fn until_resting(&self) {
        match &self.kind {
            SignalsKind::Global => crate::wake::until_resting().await,
            SignalsKind::Isolated(s) => {
                let _ = s.resting.subscribe().wait_for(|rest| *rest).await.is_ok();
            }
        }
    }

    pub async fn until_awake(&self) {
        match &self.kind {
            SignalsKind::Global => crate::wake::until_awake().await,
            SignalsKind::Isolated(s) => {
                let _ = s.resting.subscribe().wait_for(|rest| !*rest).await.is_ok();
            }
        }
    }

    pub fn budget(&self) -> &Arc<Budget> {
        match &self.kind {
            SignalsKind::Global => crate::budget::shared(),
            SignalsKind::Isolated(s) => &s.budget,
        }
    }
}

#[derive(Clone)]
pub struct SyncEnv {
    pub clock: Arc<dyn Clock>,
    pub entropy: Arc<dyn Entropy>,
    pub signals: Arc<NodeSignals>,
}

impl SyncEnv {
    pub fn production() -> Self {
        Self {
            clock: Arc::new(SystemClock),
            entropy: Arc::new(OsEntropy),
            signals: NodeSignals::global(),
        }
    }

    pub fn new(
        clock: Arc<dyn Clock>,
        entropy: Arc<dyn Entropy>,
        signals: Arc<NodeSignals>,
    ) -> Self {
        Self {
            clock,
            entropy,
            signals,
        }
    }

    pub fn wall_ms(&self) -> i64 {
        self.clock.wall_ms()
    }

    pub fn now(&self) -> tokio::time::Instant {
        self.clock.now()
    }

    pub fn beat_interval(&self, period: Duration) -> tokio::time::Interval {
        let mut interval = tokio::time::interval_at(self.clock.next_beat(period), period);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval
    }

    pub fn jitter(&self, max: Duration) -> Duration {
        let max_ms = max.as_millis() as u64;
        if max_ms == 0 {
            return Duration::ZERO;
        }
        Duration::from_millis(self.entropy.u64() % (max_ms + 1))
    }
}

impl Default for SyncEnv {
    fn default() -> Self {
        Self::production()
    }
}
