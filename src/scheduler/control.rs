//! Scheduler construction, engine status and the model load/unload/mode controls.
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
#[cfg(test)]
use std::time::Duration;

use super::queue::Shared;
use super::slot::{HoldGuard, LoadFn, ModelInfo, PrepareFn, Slot, State};
use super::worker::{fail, worker};
use super::{EngineStatus, Scheduler};
use crate::engine::SynthError;
use crate::engine_spec::{EngineSpec, ModelMode};
use crate::voices::VoiceLookup;

impl Scheduler {
    /// Spawn the worker thread: `prepare` (download) runs once at startup, `load` runs on the
    /// worker thread whenever the model must be (re)loaded; dropping the backend unloads it.
    pub fn spawn_with(
        spec: Arc<EngineSpec>,
        voices: Arc<dyn VoiceLookup>,
        mode: ModelMode,
        prepare: PrepareFn,
        load: LoadFn,
    ) -> Self {
        let shared = Arc::new(Shared {
            name: spec.name,
            display: spec.display,
            lanes: Mutex::new(Default::default()),
            wake: Condvar::new(),
            slot: Slot::new(mode),
            sample_rate: AtomicU32::new(spec.sample_rate),
            child_pid: AtomicU32::new(0),
            last: Mutex::new(None),
            text_rules: spec.rules_optional.then(|| AtomicBool::new(true)),
            enabled: AtomicBool::new(true),
        });
        let sh = shared.clone();
        std::thread::spawn(move || worker(sh, prepare, load));
        Self {
            spec,
            voices,
            shared,
        }
    }

    /// `Loading` only during the first prepare/load; an unloaded model counts as `Ready`
    /// (a job loads it); `Failed` after a failed load until the next one succeeds.
    pub fn status(&self) -> EngineStatus {
        let (failed, startup) = match self.shared.slot.inner.lock() {
            Ok(i) => (i.failed.clone(), Some(i.startup)),
            Err(_) => (None, None),
        };
        match (self.shared.slot.state(), failed, startup) {
            (State::Error(m), _, _) | (_, Some(m), _) => EngineStatus::Failed(m),
            (_, _, Some(true)) => EngineStatus::Loading,
            _ => EngineStatus::Ready,
        }
    }

    pub(super) fn ready(&self) -> Result<(), SynthError> {
        match self.status() {
            EngineStatus::Loading => Err(SynthError::NotReady),
            _ => Ok(()),
        }
    }

    pub fn model_info(&self) -> ModelInfo {
        self.shared.slot.info()
    }

    /// Keep the model loaded while the guard lives (idle/on_demand unload waits).
    pub fn hold(&self) -> HoldGuard {
        self.shared.slot.holds.fetch_add(1, Ordering::SeqCst);
        HoldGuard(self.shared.clone())
    }

    /// Load now (no-op when loaded; while starting up it is remembered and runs after startup); an
    /// unloaded model reads `loading` at once.
    pub fn load(&self) {
        let slot = &self.shared.slot;
        self.shared.poke(|| {
            slot.want_load.store(true, Ordering::SeqCst);
            slot.want_unload.store(false, Ordering::SeqCst);
            let on = self.shared.enabled.load(Ordering::SeqCst);
            if on && matches!(slot.state(), State::Unloaded | State::Error(_)) {
                slot.set(State::Loading);
            }
        });
    }

    /// A request found the failed engine outside its retry window: ask for one attempt that
    /// respects the backoff. Only from `Error`, so requests during the attempt add nothing.
    pub(super) fn load_implicit(&self) {
        let slot = &self.shared.slot;
        if matches!(slot.state(), State::Error(_)) && slot.retry_blocked().is_none() {
            self.shared
                .poke(|| slot.want_implicit_load.store(true, Ordering::SeqCst));
        }
    }

    /// Unload once the current job (and any hold) is done.
    pub fn unload(&self) {
        let slot = &self.shared.slot;
        self.shared
            .poke(|| slot.want_unload.store(true, Ordering::SeqCst));
    }

    /// Takes effect at once; `Idle(n)` also sets the idle minutes.
    pub fn set_mode(&self, mode: ModelMode) {
        let slot = &self.shared.slot;
        self.shared.poke(|| {
            if mode == ModelMode::Pinned {
                slot.want_load.store(true, Ordering::SeqCst);
                slot.want_unload.store(false, Ordering::SeqCst);
            }
            if let ModelMode::Idle(n) = mode {
                slot.idle_minutes.store(n, Ordering::Relaxed);
            }
            if let Ok(mut m) = slot.mode.lock() {
                *m = mode;
            }
        });
    }

    /// Whether the text rules are applied before synthesis; `None`: the backend always applies them.
    pub fn text_rules(&self) -> Option<bool> {
        let on = self.shared.text_rules.as_ref();
        on.map(|b| b.load(Ordering::Relaxed))
    }

    /// No-op for an engine whose backend applies the rules itself.
    pub fn set_text_rules(&self, on: bool) {
        if let Some(b) = &self.shared.text_rules {
            b.store(on, Ordering::Relaxed);
        }
    }

    pub fn enabled(&self) -> bool {
        self.shared.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, on: bool) {
        // Under the queue lock (so `push` is atomic with it) and with a wake-up: a worker
        // mid-load sees it at its next step. Turning off fails the work still queued.
        let Ok(mut lanes) = self.shared.lanes.lock() else {
            return;
        };
        self.shared.enabled.store(on, Ordering::SeqCst);
        let dropped: Vec<_> = lanes
            .iter_mut()
            .filter(|_| !on)
            .flat_map(|l| l.drain(..))
            .collect();
        self.shared.wake.notify_all();
        drop(lanes);
        for q in dropped {
            fail(q, self.shared.disabled());
        }
    }

    pub fn set_idle_minutes(&self, minutes: u32) {
        let slot = &self.shared.slot;
        self.shared
            .poke(|| slot.idle_minutes.store(minutes, Ordering::Relaxed));
    }

    /// Tests: the wait after the first failed load.
    #[cfg(test)]
    pub(crate) fn set_retry_first(&self, d: Duration) {
        if let Ok(mut i) = self.shared.slot.inner.lock() {
            i.retry.set_first(d);
        }
    }

    /// Tests: length of an idle "minute".
    #[cfg(test)]
    pub(crate) fn set_minute_ms(&self, ms: u64) {
        self.shared.slot.minute_ms.store(ms, Ordering::Relaxed);
    }
}

impl Slot {
    /// The pending load request, if any and the model is not loaded: `Some(explicit)`.
    pub(super) fn take_load(&self, loaded: bool) -> Option<bool> {
        let explicit = self.want_load.swap(false, Ordering::SeqCst);
        let implicit = self.want_implicit_load.swap(false, Ordering::SeqCst);
        (!loaded && (explicit || implicit)).then_some(explicit)
    }
}

impl Slot {
    /// The idle worker of a turned-off engine runs nothing: a `loading`/`downloading` state is stale.
    pub(super) fn settle(&self) {
        if matches!(self.state(), State::Loading | State::Downloading(_)) {
            self.set(State::Unloaded);
        }
    }
}
