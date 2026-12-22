//! Rate limit for load attempts after a failed load: a failing download must not restart
//! (from zero, for some engines) with every queued job.
use std::time::{Duration, Instant};

/// Wait after the first failed load; doubles with every further failure.
pub(super) const RETRY_FIRST: Duration = Duration::from_secs(60);
/// The longest wait between load attempts.
pub(super) const RETRY_MAX: Duration = Duration::from_secs(15 * 60);

#[derive(Default)]
pub(super) struct Retry {
    until: Option<Instant>,
    delay: Duration,
    /// Tests shorten the first wait.
    first: Option<Duration>,
}

impl Retry {
    /// Time left until the next implicit attempt is allowed.
    pub(super) fn left(&self, now: Instant) -> Option<Duration> {
        self.until
            .and_then(|u| u.checked_duration_since(now))
            .filter(|d| !d.is_zero())
    }

    pub(super) fn failed(&mut self, now: Instant) {
        let first = self.first.unwrap_or(RETRY_FIRST);
        self.delay = (self.delay * 2).clamp(first, RETRY_MAX);
        self.until = Some(now + self.delay);
    }

    #[cfg(test)]
    pub(super) fn set_first(&mut self, d: Duration) {
        self.first = Some(d);
        // The spawn may have failed already: shorten that window too.
        if let Some(u) = self.until {
            self.until = Some(u - self.delay + d);
            self.delay = d;
        }
    }

    pub(super) fn ok(&mut self) {
        (self.until, self.delay) = (None, Duration::ZERO);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Retry {
        fn blocked(&self, now: Instant) -> bool {
            self.left(now).is_some()
        }
    }

    #[test]
    fn doubles_up_to_the_cap_and_resets() {
        let (mut r, t0) = (Retry::default(), Instant::now());
        assert!(!r.blocked(t0));
        r.failed(t0);
        assert!(r.blocked(t0 + RETRY_FIRST - Duration::from_secs(1)));
        assert!(!r.blocked(t0 + RETRY_FIRST));
        r.failed(t0);
        assert!(r.blocked(t0 + RETRY_FIRST * 2 - Duration::from_secs(1)));
        for _ in 0..10 {
            r.failed(t0);
        }
        assert!(!r.blocked(t0 + RETRY_MAX));
        r.ok();
        assert!(!r.blocked(t0));
    }
}
