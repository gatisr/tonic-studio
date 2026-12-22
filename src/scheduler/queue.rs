//! Queue types shared by the scheduler API and the worker thread.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::sync::{Condvar, Mutex};

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::SynthJob;
use super::slot::Slot;
use crate::engine::{SynthError, VoiceData};

pub(super) type Reply = oneshot::Sender<Result<Vec<f32>, SynthError>>;

pub(super) enum Work {
    Synth {
        job: SynthJob,
        voice: VoiceData,
        reply: Reply,
    },
    Clone {
        pcm: Vec<f32>,
        reply: oneshot::Sender<Result<Vec<u8>, SynthError>>,
    },
}

pub(super) struct Queued {
    pub(super) work: Work,
    pub(super) cancel: CancellationToken,
    /// Signalled when the worker takes the job (see `synth_timed`).
    pub(super) started: Option<oneshot::Sender<()>>,
}

pub(super) struct Shared {
    pub(super) name: &'static str,
    /// `EngineSpec::display`, for the "turned off" message.
    pub(super) display: &'static str,
    /// One FIFO lane per `Priority`, index = priority value.
    pub(super) lanes: Mutex<[VecDeque<Queued>; 3]>,
    pub(super) wake: Condvar,
    pub(super) slot: Slot,
    pub(super) sample_rate: AtomicU32,
    /// Backend child process; 0 = none.
    pub(super) child_pid: AtomicU32,
    pub(super) last: Mutex<Option<LastSynth>>,
    /// The text-rules switch of a `rules_optional` engine; `None`: no switch.
    pub(super) text_rules: Option<AtomicBool>,
    /// Turned on in Settings; a disabled engine refuses jobs and the worker neither loads nor keeps it loaded.
    pub(super) enabled: AtomicBool,
}

impl Shared {
    pub(super) fn disabled(&self) -> SynthError {
        SynthError::EngineDisabled(crate::engines::turned_off(self.display))
    }

    /// Run `f` under the queue lock, then wake the worker (no lost wake-up).
    pub(super) fn poke(&self, f: impl FnOnce()) {
        let _lanes = self.lanes.lock();
        f();
        self.wake.notify_all();
    }
}

/// Stats of the latest successful synth job.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct LastSynth {
    pub chars: usize,
    pub audio_s: f64,
    pub wall_s: f64,
    /// `wall_s / audio_s`; 0 when there is no audio.
    pub rtf: f64,
    pub steps: u32,
}

pub(super) fn record_last(shared: &Shared, job: &SynthJob, samples: usize, rate: u32, wall_s: f64) {
    let audio_s = samples as f64 / f64::from(rate);
    let last = LastSynth {
        chars: job.chunks.iter().map(|c| c.chars().count()).sum(),
        audio_s,
        wall_s,
        rtf: if audio_s > 0.0 { wall_s / audio_s } else { 0.0 },
        steps: job.steps,
    };
    if let Ok(mut l) = shared.last.lock() {
        *l = Some(last);
    }
}
