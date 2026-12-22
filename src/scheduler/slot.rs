//! The model slot: lifecycle state and mode, shared between the API and the worker thread
//! (which owns the backend and drops it to unload).
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use utoipa::ToSchema;

use super::queue::Shared;
use super::retry::Retry;
use crate::engine::SynthBackend;
use crate::engine_spec::{ModelMode, Progress};

/// Idle minutes when the engine's own default mode is not `Idle`.
pub const DEFAULT_IDLE_MINUTES: u32 = 10;
/// Valid `idle_minutes` (one day at most).
pub const IDLE_MINUTES_RANGE: std::ops::RangeInclusive<u32> = 1..=1440;
const MINUTE_MS: u64 = 60_000;
const PCT_DONE: u8 = 100;

pub type PrepareFn = Box<dyn Fn(&Progress) -> anyhow::Result<()> + Send + Sync>;
pub type LoadFn = Box<dyn Fn() -> anyhow::Result<Box<dyn SynthBackend>> + Send + Sync>;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum State {
    Unloaded,
    Downloading(u8),
    Loading,
    Ready,
    Busy,
    Error(String),
}

pub(super) struct Inner {
    pub(super) state: State,
    /// The first prepare/load is still running: jobs are refused (`NotReady`).
    pub(super) startup: bool,
    pub(super) last_active: Instant,
    /// A job ran since the last load (`on_demand` unloads only then).
    pub(super) used: bool,
    /// The last load failure; sticky (a retry's `Loading` doesn't hide it) until a load succeeds.
    pub(super) failed: Option<String>,
    /// When the next implicit load attempt may run after a failure.
    pub(super) retry: Retry,
}

pub(super) struct Slot {
    pub(super) inner: Mutex<Inner>,
    pub(super) mode: Mutex<ModelMode>,
    pub(super) idle_minutes: AtomicU32,
    /// Milliseconds per idle "minute" (tests shrink it).
    pub(super) minute_ms: AtomicU64,
    pub(super) holds: AtomicUsize,
    /// An explicit load (button, clone, pinned): always tries.
    pub(super) want_load: AtomicBool,
    /// A request-triggered retry: honours the retry backoff like queued synthesis.
    pub(super) want_implicit_load: AtomicBool,
    pub(super) want_unload: AtomicBool,
}

pub(super) enum IdleWait {
    Now,
    After(Duration),
    Never,
}

impl Slot {
    pub(super) fn new(mode: ModelMode) -> Self {
        let minutes = match mode {
            ModelMode::Idle(n) => n,
            _ => DEFAULT_IDLE_MINUTES,
        };
        Self {
            inner: Mutex::new(Inner {
                state: State::Loading,
                startup: true,
                last_active: Instant::now(),
                used: false,
                failed: None,
                retry: Retry::default(),
            }),
            mode: Mutex::new(mode),
            idle_minutes: AtomicU32::new(minutes),
            minute_ms: AtomicU64::new(MINUTE_MS),
            holds: AtomicUsize::new(0),
            want_load: AtomicBool::new(false),
            want_implicit_load: AtomicBool::new(false),
            want_unload: AtomicBool::new(false),
        }
    }

    pub(super) fn mode(&self) -> ModelMode {
        self.mode.lock().map(|m| *m).unwrap_or(ModelMode::Pinned)
    }

    pub(super) fn set(&self, state: State) {
        if let Ok(mut i) = self.inner.lock() {
            match &state {
                State::Error(m) => {
                    i.failed = Some(m.clone());
                    i.retry.failed(Instant::now());
                }
                State::Ready => {
                    i.failed = None;
                    i.retry.ok();
                }
                _ => {}
            }
            i.state = state;
        }
    }

    /// The stored failure with a retry hint while implicit load attempts are rate-limited.
    pub(super) fn retry_blocked(&self) -> Option<String> {
        let i = self.inner.lock().ok()?;
        let (m, left) = (i.failed.clone()?, i.retry.left(Instant::now())?);
        Some(format!(
            "last load failed: {m}; the next request retries in {} s - press Load to retry now",
            left.as_secs() + 1
        ))
    }

    /// The stored load failure (hinted while rate-limited), if any.
    pub(super) fn failure(&self) -> Option<String> {
        self.retry_blocked()
            .or_else(|| self.inner.lock().ok()?.failed.clone())
    }

    pub(super) fn state(&self) -> State {
        self.inner
            .lock()
            .map(|i| i.state.clone())
            .unwrap_or_else(|_| State::Error("model state lock poisoned".into()))
    }

    pub(super) fn touch(&self, used: bool) {
        if let Ok(mut i) = self.inner.lock() {
            i.last_active = Instant::now();
            i.used |= used;
        }
    }

    pub(super) fn idle_limit(&self) -> Duration {
        let ms = self.minute_ms.load(Ordering::Relaxed);
        Duration::from_millis(ms * u64::from(self.idle_minutes.load(Ordering::Relaxed)))
    }

    /// What the worker should do about an empty queue with a loaded backend.
    pub(super) fn idle_wait(&self) -> IdleWait {
        let Ok(i) = self.inner.lock() else {
            return IdleWait::Never;
        };
        match self.mode() {
            ModelMode::Pinned => IdleWait::Never,
            ModelMode::OnDemand if i.used => IdleWait::Now,
            ModelMode::OnDemand => IdleWait::Never,
            ModelMode::Idle(_) => match self.idle_limit().checked_sub(i.last_active.elapsed()) {
                Some(left) if !left.is_zero() => IdleWait::After(left),
                _ => IdleWait::Now,
            },
        }
    }
}

/// Model state for `/api/models`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ModelInfo {
    /// `unloaded`, `downloading`, `loading`, `ready`, `busy` or `error`.
    pub state: &'static str,
    /// `pinned`, `idle` or `on_demand`.
    pub mode: &'static str,
    pub idle_minutes: u32,
    /// Seconds until an `idle` unload; null when not counting down.
    pub idle_left_s: Option<u64>,
    pub download_pct: Option<u8>,
    pub error: Option<String>,
}

pub fn mode_name(m: ModelMode) -> &'static str {
    match m {
        ModelMode::Pinned => "pinned",
        ModelMode::Idle(_) => "idle",
        ModelMode::OnDemand => "on_demand",
    }
}

impl Slot {
    pub(super) fn info(&self) -> ModelInfo {
        let (state, last_active) = match self.inner.lock() {
            Ok(i) => (i.state.clone(), i.last_active),
            Err(_) => (
                State::Error("model state lock poisoned".into()),
                Instant::now(),
            ),
        };
        let mode = self.mode();
        let counting = state == State::Ready
            && matches!(mode, ModelMode::Idle(_))
            && self.holds.load(Ordering::SeqCst) == 0;
        let name = match &state {
            State::Unloaded => "unloaded",
            State::Downloading(_) => "downloading",
            State::Loading => "loading",
            State::Ready => "ready",
            State::Busy => "busy",
            State::Error(_) => "error",
        };
        ModelInfo {
            state: name,
            mode: mode_name(mode),
            idle_minutes: self.idle_minutes.load(Ordering::Relaxed),
            idle_left_s: counting.then(|| {
                let left = self.idle_limit().saturating_sub(last_active.elapsed());
                left.as_secs()
            }),
            download_pct: match state {
                State::Downloading(p) => Some(p),
                _ => None,
            },
            error: match state {
                State::Error(m) => Some(m),
                _ => None,
            },
        }
    }
}

/// Keeps the model loaded while alive (a document converting between its chunks).
pub struct HoldGuard(pub(super) Arc<Shared>);

impl Drop for HoldGuard {
    fn drop(&mut self) {
        self.0.slot.holds.fetch_sub(1, Ordering::SeqCst);
        self.0.poke(|| {});
    }
}

/// Download progress to slot state: 100 % means the load itself is next.
pub(super) fn progress(sh: Arc<Shared>) -> impl Fn(u8) + Send + Sync + 'static {
    move |p| {
        let state = if p >= PCT_DONE {
            State::Loading
        } else {
            State::Downloading(p)
        };
        sh.slot.set(state);
    }
}
