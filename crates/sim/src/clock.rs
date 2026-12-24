use cielon_sync::Clock;
use tokio::time::Instant;

pub const EPOCH_MS: i64 = 1_750_000_000_000;

/// All nodes share the same monotonic origin, including across restarts.
#[derive(Clone, Copy)]
pub struct SimClock {
    pub origin: Instant,
    pub skew_ms: i64,
}

impl Clock for SimClock {
    fn wall_ms(&self) -> i64 {
        (EPOCH_MS + self.origin.elapsed().as_millis() as i64).saturating_add(self.skew_ms)
    }

    fn now(&self) -> Instant {
        Instant::now()
    }
}
