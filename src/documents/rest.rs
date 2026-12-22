//! The rest between two chunks of a document.
use std::time::{Duration, Instant};

use anyhow::Context;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use super::JobManager;
use crate::db::Job;
use crate::scheduler::Scheduler;

/// How the rest ended.
pub(super) enum Rest {
    Done(Box<Job>),
    Cancelled,
    /// The engine was turned off: pause the job with this message.
    Off(String),
}

impl JobManager {
    /// Rest between chunks only, not after the last one. Re-read every second, so a PATCHed pause
    /// (e.g. 60 s -> Turbo) and other settings apply to this chunk. Ends at once when the engine
    /// is turned off (the caller pauses the job and releases the model).
    pub(super) async fn rest(
        &self,
        id: &str,
        token: &CancellationToken,
        engine: &Scheduler,
    ) -> anyhow::Result<Rest> {
        let rest = Instant::now();
        loop {
            if !engine.enabled() {
                return Ok(Rest::Off(crate::engines::turned_off(engine.spec().display)));
            }
            let job = self.db.get_job(id)?.context("job vanished")?;
            let left = Duration::from_millis(job.throttle_ms).saturating_sub(rest.elapsed());
            if left.is_zero() {
                return Ok(Rest::Done(Box::new(job)));
            }
            tokio::select! {
                _ = token.cancelled() => return Ok(Rest::Cancelled),
                _ = sleep(left.min(Duration::from_secs(1))) => {}
            }
        }
    }
}
