//! The system clock.

use std::time::{Duration, Instant};

use async_trait::async_trait;
use tenaz_core::ports::Clock;
use time::OffsetDateTime;

/// Wall-clock time from the OS, monotonic time since construction.
#[derive(Clone, Debug)]
pub struct SystemClock {
    started: Instant,
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
        }
    }
}

#[async_trait]
impl Clock for SystemClock {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::now_utc()
    }

    fn monotonic_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn monotonic_time_advances() {
        let clock = SystemClock::new();
        let a = clock.monotonic_ms();
        clock.sleep(Duration::from_millis(5)).await;
        assert!(clock.monotonic_ms() >= a + 5);
        assert!(clock.now_rfc3339().ends_with('Z'));
    }
}
