//! The inference thread: takes queued work lowest priority first and runs it on the backend.
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::run::{Ran, run_work, unload};
use super::slot::{IdleWait, LoadFn, PrepareFn, State, progress};
use super::{Queued, Shared, Work};
use crate::engine::{SynthBackend, SynthError};
use crate::engine_spec::ModelMode;

pub(super) fn panic_msg(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown".into())
}

enum Step {
    Work(Queued),
    Load(bool), // explicit?
    Unload,
}

fn next(shared: &Shared, loaded: bool) -> Option<Step> {
    let slot = &shared.slot;
    let mut lanes = shared.lanes.lock().ok()?;
    loop {
        let free = slot.holds.load(Ordering::SeqCst) == 0;
        // A turned-off engine never loads (a pending request is dropped) and ends unloaded,
        // whatever it was doing when it was turned off.
        let off = !shared.enabled.load(Ordering::SeqCst);
        if off && !loaded {
            slot.settle(); // a request dropped by the switch-off must not leave `loading`
        }
        if let Some(explicit) = slot.take_load(loaded || off) {
            return Some(Step::Load(explicit));
        }
        if free && (off || slot.want_unload.load(Ordering::SeqCst)) {
            slot.want_unload.store(false, Ordering::SeqCst);
            if loaded {
                return Some(Step::Unload);
            }
        }
        if let Some(q) = lanes.iter_mut().find_map(VecDeque::pop_front) {
            return Some(Step::Work(q));
        }
        let wait = if loaded && free {
            slot.idle_wait()
        } else {
            IdleWait::Never
        };
        lanes = match wait {
            IdleWait::Now => return Some(Step::Unload),
            IdleWait::After(d) => shared.wake.wait_timeout(lanes, d).ok()?.0,
            IdleWait::Never => shared.wake.wait(lanes).ok()?,
        };
    }
}

/// Run `prepare` (download, reports progress) then `load`, both contained; on success the slot
/// is `Ready`, else `Error`. Unless `explicit`, a recent failure is returned without a new try.
/// The `enabled` flag is checked at every step boundary: a turned-off engine ends `Unloaded`.
fn load_backend(
    sh: &Arc<Shared>,
    (prepare, load): (&PrepareFn, &LoadFn),
    explicit: bool,
) -> Result<Box<dyn SynthBackend>, String> {
    let off = || !sh.enabled.load(Ordering::SeqCst);
    if off() {
        sh.slot.set(State::Unloaded);
        return Err(sh.disabled().to_string());
    }
    if let Some(m) = sh.slot.retry_blocked().filter(|_| !explicit) {
        return Err(m);
    }
    sh.slot.set(State::Loading);
    let res = catch_unwind(AssertUnwindSafe(|| {
        prepare(&progress(sh.clone()))?;
        sh.slot.set(State::Loading);
        (!off()).then(load).transpose()
    }))
    .unwrap_or_else(|p| Err(anyhow::anyhow!("panic: {}", panic_msg(&*p))));
    match res {
        Ok(Some(b)) => Ok(ready(sh, b)),
        Ok(None) => {
            sh.slot.set(State::Unloaded);
            Err(sh.disabled().to_string())
        }
        Err(e) => {
            let m = format!("{e:#}");
            tracing::error!("engine {} failed to load: {m}", sh.name);
            sh.slot.set(State::Error(m.clone()));
            Err(m)
        }
    }
}

fn ready(sh: &Shared, b: Box<dyn SynthBackend>) -> Box<dyn SynthBackend> {
    sh.sample_rate.store(b.sample_rate(), Ordering::Relaxed);
    sh.child_pid
        .store(b.child_pid().unwrap_or(0), Ordering::Relaxed);
    sh.slot.set(State::Ready);
    sh.slot.touch(false);
    tracing::info!("engine {} ready", sh.name);
    b
}

fn startup(sh: &Arc<Shared>, prepare: &PrepareFn, load: &LoadFn) -> Option<Box<dyn SynthBackend>> {
    let backend = if sh.slot.mode() == ModelMode::Pinned {
        load_backend(sh, (prepare, load), true).ok()
    } else {
        // Download at startup in every mode, so the first request doesn't wait for it.
        sh.slot.set(State::Loading);
        let res = catch_unwind(AssertUnwindSafe(|| prepare(&progress(sh.clone()))))
            .unwrap_or_else(|p| Err(anyhow::anyhow!("panic: {}", panic_msg(&*p))));
        match res {
            Ok(()) => sh.slot.set(State::Unloaded),
            Err(e) => {
                tracing::error!("engine {} model download failed: {e:#}", sh.name);
                sh.slot.set(State::Error(format!("{e:#}")));
            }
        }
        None
    };
    if let Ok(mut i) = sh.slot.inner.lock() {
        i.startup = false;
    }
    backend
}

pub(super) fn fail(q: Queued, e: SynthError) {
    match q.work {
        Work::Synth { reply, .. } => drop(reply.send(Err(e))),
        Work::Clone { reply, .. } => drop(reply.send(Err(e))),
    }
}

/// A load that ended because the engine was turned off is `EngineDisabled`, not a backend error.
fn load_error(shared: &Shared, m: String) -> SynthError {
    if shared.enabled.load(Ordering::SeqCst) {
        SynthError::Backend(m)
    } else {
        shared.disabled()
    }
}

/// Run one queued job, loading the model first when it is unloaded; a turned-off engine never
/// loads for work queued before the switch.
fn handle(
    shared: &Arc<Shared>,
    (prepare, load): (&PrepareFn, &LoadFn),
    backend: &mut Option<Box<dyn SynthBackend>>,
    q: Queued,
    may_retry: bool,
) {
    let gone = match &q.work {
        Work::Synth { reply, .. } => reply.is_closed(),
        Work::Clone { reply, .. } => reply.is_closed(),
    };
    if gone {
        return; // caller gave up while queued
    }
    if q.cancel.is_cancelled() {
        return fail(q, SynthError::Cancelled); // no model load for a cancelled job
    }
    if backend.is_none() && !shared.enabled.load(Ordering::SeqCst) {
        return fail(q, shared.disabled());
    }
    if backend.is_none() {
        // A clone is a user action: an explicit load, not rate-limited like queued synthesis.
        let explicit = matches!(q.work, Work::Clone { .. });
        match load_backend(shared, (prepare, load), explicit) {
            Ok(b) => *backend = Some(b),
            Err(m) => return fail(q, load_error(shared, m)),
        }
    }
    let Some(b) = backend.as_deref_mut() else {
        return;
    };
    match run_work(shared, b, q, may_retry) {
        Ran::Done => {}
        Ran::Lost => *backend = None, // the next job goes through load_backend again
        Ran::Retry(q) => {
            *backend = None;
            handle(shared, (prepare, load), backend, q, false); // once: a normal, backoff-respecting reload
        }
    }
}

pub(super) fn worker(shared: Arc<Shared>, prepare: PrepareFn, load: LoadFn) {
    let mut backend = startup(&shared, &prepare, &load);
    while let Some(step) = next(&shared, backend.is_some()) {
        match step {
            Step::Unload => {
                unload(&shared);
                backend = None;
            }
            Step::Load(e) => backend = load_backend(&shared, (&prepare, &load), e).ok(),
            Step::Work(q) => handle(&shared, (&prepare, &load), &mut backend, q, true),
        }
    }
}
