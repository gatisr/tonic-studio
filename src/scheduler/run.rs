//! Running one job on a loaded backend, and settling the slot afterwards.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering;
use std::time::Instant;

use super::queue::record_last;
use super::slot::State;
use super::worker::panic_msg;
use super::{Queued, Shared, SynthJob, Work};
use crate::engine::{SynthBackend, SynthError, VoiceData};

pub(super) fn contained<T>(f: impl FnOnce() -> Result<T, SynthError>) -> Result<T, SynthError> {
    catch_unwind(AssertUnwindSafe(f))
        .unwrap_or_else(|p| Err(SynthError::Backend(format!("panic: {}", panic_msg(&*p)))))
}

fn run_job(
    backend: &mut dyn SynthBackend,
    j: &SynthJob,
    voice: &VoiceData,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Vec<f32>, SynthError> {
    let gap = (j.silence_s * backend.sample_rate() as f32).round() as usize;
    let mut out = Vec::new();
    for (i, chunk) in j.chunks.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(SynthError::Cancelled);
        }
        if i > 0 {
            out.resize(out.len() + gap, 0.0);
        }
        out.extend(contained(|| {
            backend.synth(chunk, &j.lang, voice, j.steps, j.speed, cancel)
        })?);
    }
    Ok(out)
}

/// Marks the slot after a job. A lost model (`ModelLost`) leaves the slot `Unloaded` and is
/// reported as `true`: the caller drops the backend and loads it again.
fn settle<T>(shared: &Shared, b: &dyn SynthBackend, result: &Result<T, SynthError>) -> bool {
    // Before replying, so a caller reading the state or pid right after sees the final ones.
    if let Err(SynthError::ModelLost(m)) = result {
        tracing::error!("engine {} lost its model: {m}", shared.name);
        unload(shared);
        return true;
    }
    shared
        .child_pid
        .store(b.child_pid().unwrap_or(0), Ordering::Relaxed);
    shared.slot.set(State::Ready);
    shared.slot.touch(true);
    false
}

pub(super) fn unload(shared: &Shared) {
    tracing::info!("engine {} model unloaded", shared.name);
    // The caller then drops the backend: that frees its memory (kills a child process).
    shared.child_pid.store(0, Ordering::Relaxed);
    shared.slot.set(State::Unloaded);
    if let Ok(mut i) = shared.slot.inner.lock() {
        i.used = false;
    }
}

pub(super) enum Ran {
    Done,
    /// The model was lost on the retry too (or the job is not retried): replied, drop the backend.
    Lost,
    /// The model was lost on a first run: not replied; reload and run this again.
    Retry(Queued),
}

fn synth_job(
    shared: &Shared,
    backend: &mut dyn SynthBackend,
    (job, voice): (&SynthJob, &VoiceData),
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Vec<f32>, SynthError> {
    let t0 = Instant::now();
    if let Some(b) = &shared.text_rules {
        backend.set_text_rules(b.load(Ordering::Relaxed));
    }
    let result = run_job(backend, job, voice, cancel);
    if let Ok(samples) = &result {
        let wall = t0.elapsed().as_secs_f64();
        record_last(shared, job, samples.len(), backend.sample_rate(), wall);
    }
    result
}

/// Runs one job. With `may_retry`, a lost model is not replied but handed back (synthesis and
/// cloning are idempotent), so the caller can reload and run it once more.
pub(super) fn run_work(
    shared: &Shared,
    backend: &mut dyn SynthBackend,
    mut q: Queued,
    may_retry: bool,
) -> Ran {
    let _ = q.started.take().map(|s| s.send(()));
    shared.slot.set(State::Busy);
    let cancel = q.cancel.clone();
    let again = |work| {
        Ran::Retry(Queued {
            work,
            cancel: q.cancel.clone(),
            started: None,
        })
    };
    let lost_ran = |lost: bool| if lost { Ran::Lost } else { Ran::Done };
    match q.work {
        Work::Synth { job, voice, reply } => {
            let result = synth_job(shared, backend, (&job, &voice), &cancel);
            let lost = settle(shared, backend, &result);
            if lost && may_retry {
                return again(Work::Synth { job, voice, reply });
            }
            let _ = reply.send(result);
            lost_ran(lost)
        }
        Work::Clone { pcm, reply } => {
            let result = contained(|| backend.clone_voice(&pcm));
            let lost = settle(shared, backend, &result);
            if lost && may_retry {
                return again(Work::Clone { pcm, reply });
            }
            let _ = reply.send(result);
            lost_ran(lost)
        }
    }
}
