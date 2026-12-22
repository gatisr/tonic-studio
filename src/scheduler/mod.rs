//! Single inference worker thread with priority queue.
mod control;
mod queue;
mod retry;
mod run;
mod slot;
mod worker;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::engine::SynthError;
use crate::engine_spec::EngineSpec;
use crate::voices::VoiceLookup;
pub use queue::LastSynth;
use queue::{Queued, Shared, Work};
pub use slot::{
    DEFAULT_IDLE_MINUTES, HoldGuard, IDLE_MINUTES_RANGE, LoadFn, ModelInfo, PrepareFn, mode_name,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Realtime = 0,
    Preview = 1,
    Document = 2,
}

#[derive(Debug, Clone)]
pub struct SynthJob {
    /// Pre-split chunks; synthesized back-to-back on the worker (no other job interleaves)
    /// and joined with `silence_s` seconds of zeros.
    pub chunks: Vec<String>,
    pub lang: String,
    pub voice: String,
    pub steps: u32,
    pub speed: f32,
    pub silence_s: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EngineStatus {
    Loading,
    Ready,
    Failed(String),
}

#[derive(Clone)]
pub struct Scheduler {
    spec: Arc<EngineSpec>,
    voices: Arc<dyn VoiceLookup>,
    shared: Arc<Shared>,
}

const STOPPED: &str = "inference worker stopped";

impl Scheduler {
    pub fn spec(&self) -> &Arc<EngineSpec> {
        &self.spec
    }

    pub fn voices(&self) -> &Arc<dyn VoiceLookup> {
        &self.voices
    }

    /// The engine spec's `sample_rate` until the backend reports otherwise.
    pub fn sample_rate(&self) -> u32 {
        self.shared.sample_rate.load(Ordering::Relaxed)
    }

    /// The backend's child process, once loaded.
    pub fn child_pid(&self) -> Option<u32> {
        Some(self.shared.child_pid.load(Ordering::Relaxed)).filter(|p| *p != 0)
    }

    /// Stats of the latest successful synth job.
    pub fn last(&self) -> Option<LastSynth> {
        self.shared.last.lock().ok().and_then(|l| *l)
    }

    /// Queue a job; lower `Priority` always dequeued first (FIFO within a priority).
    /// Returns `NotReady` while loading, `UnknownVoice` if style missing, `Cancelled` if token tripped
    /// (also when tripped while still queued: the job then ends without synthesizing).
    pub async fn synth(
        &self,
        prio: Priority,
        job: SynthJob,
        cancel: CancellationToken,
    ) -> Result<Vec<f32>, SynthError> {
        let rx = self.enqueue(prio, job, cancel, None)?;
        rx.await.map_err(|_| SynthError::Backend(STOPPED.into()))?
    }

    /// Like `synth`, but cancels the job and returns `Timeout` when it runs longer than `limit`.
    /// The clock starts when the worker takes the job: waiting behind higher priorities is free.
    pub async fn synth_timed(
        &self,
        prio: Priority,
        job: SynthJob,
        cancel: CancellationToken,
        limit: Duration,
    ) -> Result<Vec<f32>, SynthError> {
        let (tx, started) = oneshot::channel();
        let rx = self.enqueue(prio, job, cancel.clone(), Some(tx))?;
        let _ = started.await; // Err = worker gone; `rx` then resolves at once
        match tokio::time::timeout(limit, rx).await {
            Ok(r) => r.map_err(|_| SynthError::Backend(STOPPED.into()))?,
            Err(_) => {
                cancel.cancel();
                Err(SynthError::Timeout)
            }
        }
    }

    /// Turn 24 kHz mono reference audio into backend codes, queued in the `Preview` lane.
    pub async fn clone_voice(&self, pcm: Vec<f32>) -> Result<Vec<u8>, SynthError> {
        self.check_enabled()?;
        self.ready()?;
        let (reply, rx) = oneshot::channel();
        self.push(
            Priority::Preview,
            Work::Clone { pcm, reply },
            Default::default(),
            None,
        )?;
        rx.await.map_err(|_| SynthError::Backend(STOPPED.into()))?
    }

    fn check_enabled(&self) -> Result<(), SynthError> {
        if self.enabled() {
            return Ok(());
        }
        Err(self.shared.disabled())
    }

    fn push(
        &self,
        prio: Priority,
        work: Work,
        cancel: CancellationToken,
        started: Option<oneshot::Sender<()>>,
    ) -> Result<(), SynthError> {
        let mut lanes = (self.shared.lanes.lock())
            .map_err(|_| SynthError::Backend("scheduler queue poisoned".into()))?;
        // Under the queue lock, as `set_enabled`: no job slips in behind a switch-off.
        if !self.shared.enabled.load(Ordering::SeqCst) {
            return Err(self.shared.disabled());
        }
        lanes[prio as usize].push_back(Queued {
            work,
            cancel,
            started,
        });
        self.shared.wake.notify_one();
        Ok(())
    }

    fn enqueue(
        &self,
        prio: Priority,
        job: SynthJob,
        cancel: CancellationToken,
        started: Option<oneshot::Sender<()>>,
    ) -> Result<oneshot::Receiver<Result<Vec<f32>, SynthError>>, SynthError> {
        self.check_enabled()?;
        self.ready()?;
        let Some(voice) = self.voices.get(&job.voice) else {
            // A failed engine answers with its load failure (not "unknown voice"), as before. Once
            // the retry window has passed this request also starts the next load attempt (the
            // voices may only appear after it, e.g. a download).
            return Err(match self.shared.slot.failure() {
                Some(m) => {
                    self.load_implicit();
                    SynthError::Backend(m)
                }
                None => SynthError::UnknownVoice(job.voice.clone()),
            });
        };
        if job.chunks.is_empty() {
            return Err(SynthError::InvalidInput("no text to synthesize".into()));
        }
        let (reply, rx) = oneshot::channel();
        self.push(prio, Work::Synth { job, voice, reply }, cancel, started)?;
        Ok(rx)
    }
}

#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod tests;
