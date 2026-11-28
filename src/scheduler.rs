//! Single inference worker thread with priority queue.
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::engine::{SynthBackend, SynthError};
use crate::styles::{Style, StyleStore};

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

type Reply = oneshot::Sender<Result<Vec<f32>, SynthError>>;

struct Queued {
    job: SynthJob,
    style: Arc<Style>,
    cancel: CancellationToken,
    reply: Reply,
    /// Signalled when the worker takes the job (see `synth_timed`).
    started: Option<oneshot::Sender<()>>,
}

struct Shared {
    /// One FIFO lane per `Priority`, index = priority value.
    lanes: Mutex<[VecDeque<Queued>; 3]>,
    wake: Condvar,
    status: Mutex<EngineStatus>,
    sample_rate: AtomicU32,
}

#[derive(Clone)]
pub struct Scheduler {
    styles: Arc<StyleStore>,
    shared: Arc<Shared>,
}

fn panic_msg(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown".into())
}

fn set_status(shared: &Shared, s: EngineStatus) {
    if let Ok(mut st) = shared.status.lock() {
        *st = s;
    }
}

fn run_job(backend: &mut dyn SynthBackend, q: &Queued) -> Result<Vec<f32>, SynthError> {
    let j = &q.job;
    let gap = (j.silence_s * backend.sample_rate() as f32).round() as usize;
    let mut out = Vec::new();
    for (i, chunk) in j.chunks.iter().enumerate() {
        if q.cancel.is_cancelled() {
            return Err(SynthError::Cancelled);
        }
        if i > 0 {
            out.resize(out.len() + gap, 0.0);
        }
        let r = catch_unwind(AssertUnwindSafe(|| {
            backend.synth(chunk, &j.lang, &q.style, j.steps, j.speed, &q.cancel)
        }));
        out.extend(
            r.unwrap_or_else(|p| Err(SynthError::Backend(format!("panic: {}", panic_msg(&*p)))))?,
        );
    }
    Ok(out)
}

fn worker(shared: Arc<Shared>, mut backend: Box<dyn SynthBackend>) {
    loop {
        let mut q = {
            let Ok(mut lanes) = shared.lanes.lock() else {
                return;
            };
            loop {
                if let Some(q) = lanes.iter_mut().find_map(VecDeque::pop_front) {
                    break q;
                }
                lanes = match shared.wake.wait(lanes) {
                    Ok(l) => l,
                    Err(_) => return,
                };
            }
        };
        if q.reply.is_closed() {
            continue; // caller gave up while queued
        }
        if let Some(s) = q.started.take() {
            let _ = s.send(());
        }
        let result = run_job(&mut *backend, &q);
        let _ = q.reply.send(result);
    }
}

impl Scheduler {
    /// Spawn the dedicated OS worker thread. `loader` runs ON that thread (download + load).
    pub fn spawn<F>(styles: Arc<StyleStore>, loader: F) -> Self
    where
        F: FnOnce() -> anyhow::Result<Box<dyn SynthBackend>> + Send + 'static,
    {
        let shared = Arc::new(Shared {
            lanes: Mutex::new(Default::default()),
            wake: Condvar::new(),
            status: Mutex::new(EngineStatus::Loading),
            sample_rate: AtomicU32::new(44100),
        });
        let sh = shared.clone();
        std::thread::spawn(move || {
            let loaded = catch_unwind(AssertUnwindSafe(loader))
                .unwrap_or_else(|p| Err(anyhow::anyhow!("panic: {}", panic_msg(&*p))));
            match loaded {
                Ok(backend) => {
                    sh.sample_rate
                        .store(backend.sample_rate(), Ordering::Relaxed);
                    set_status(&sh, EngineStatus::Ready);
                    worker(sh, backend);
                }
                Err(e) => {
                    tracing::error!("engine failed to load: {e:#}");
                    set_status(&sh, EngineStatus::Failed(format!("{e:#}")));
                }
            }
        });
        Self { styles, shared }
    }

    pub fn status(&self) -> EngineStatus {
        self.shared
            .status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_else(|_| EngineStatus::Failed("status lock poisoned".into()))
    }

    /// 44100 until the backend reports otherwise.
    pub fn sample_rate(&self) -> u32 {
        self.shared.sample_rate.load(Ordering::Relaxed)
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
        rx.await
            .map_err(|_| SynthError::Backend("inference worker stopped".into()))?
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
            Ok(r) => r.map_err(|_| SynthError::Backend("inference worker stopped".into()))?,
            Err(_) => {
                cancel.cancel();
                Err(SynthError::Timeout)
            }
        }
    }

    fn enqueue(
        &self,
        prio: Priority,
        job: SynthJob,
        cancel: CancellationToken,
        started: Option<oneshot::Sender<()>>,
    ) -> Result<oneshot::Receiver<Result<Vec<f32>, SynthError>>, SynthError> {
        match self.status() {
            EngineStatus::Loading => return Err(SynthError::NotReady),
            EngineStatus::Failed(m) => return Err(SynthError::Backend(m)),
            EngineStatus::Ready => {}
        }
        let style = self
            .styles
            .get(&job.voice)
            .ok_or_else(|| SynthError::UnknownVoice(job.voice.clone()))?;
        if job.chunks.is_empty() {
            return Err(SynthError::InvalidInput("no text to synthesize".into()));
        }
        let (reply, rx) = oneshot::channel();
        self.shared
            .lanes
            .lock()
            .map_err(|_| SynthError::Backend("scheduler queue poisoned".into()))?[prio as usize]
            .push_back(Queued {
                job,
                style,
                cancel,
                reply,
                started,
            });
        self.shared.wake.notify_one();
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{MockBackend, mock_styles};
    use std::time::{Duration, Instant};

    type Log = Arc<Mutex<Vec<String>>>;

    fn job(chunks: &[&str], steps: u32) -> SynthJob {
        SynthJob {
            chunks: chunks.iter().map(|s| s.to_string()).collect(),
            lang: "en".into(),
            voice: "M1".into(),
            steps,
            speed: 1.0,
            silence_s: 0.0,
        }
    }

    async fn ready(step_ms: u64) -> (Scheduler, Log) {
        let (backend, log) = MockBackend::new(Duration::from_millis(step_ms));
        let s = Scheduler::spawn(mock_styles(), move || Ok(Box::new(backend) as _));
        while s.status() == EngineStatus::Loading {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        (s, log)
    }

    fn logged(log: &Log) -> Vec<String> {
        log.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn status_transitions() {
        let (backend, _) = MockBackend::new(Duration::ZERO);
        let s = Scheduler::spawn(mock_styles(), move || {
            std::thread::sleep(Duration::from_millis(50));
            Ok(Box::new(backend) as _)
        });
        assert_eq!(s.status(), EngineStatus::Loading);
        let r = s
            .synth(Priority::Realtime, job(&["hi"], 1), Default::default())
            .await;
        assert!(matches!(r, Err(SynthError::NotReady)));
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(s.status(), EngineStatus::Ready);
        assert_eq!(s.sample_rate(), 44100);

        let f = Scheduler::spawn(mock_styles(), || anyhow::bail!("no weights"));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(f.status(), EngineStatus::Failed("no weights".into()));
        let r = f
            .synth(Priority::Realtime, job(&["hi"], 1), Default::default())
            .await;
        assert!(matches!(r, Err(SynthError::Backend(m)) if m == "no weights"));
    }

    #[tokio::test]
    async fn priority_order_and_fifo() {
        let (s, log) = ready(20).await;
        let first = tokio::spawn({
            let s = s.clone();
            async move {
                s.synth(Priority::Document, job(&["first"], 10), Default::default())
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(30)).await; // worker is now busy with "first"
        let mut handles = vec![];
        for (p, t) in [
            (Priority::Document, "book"),
            (Priority::Preview, "preview"),
            (Priority::Realtime, "rt1"),
            (Priority::Realtime, "rt2"),
        ] {
            let s = s.clone();
            handles.push(tokio::spawn(async move {
                s.synth(p, job(&[t], 1), Default::default()).await
            }));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        first.await.unwrap().unwrap();
        for h in handles {
            h.await.unwrap().unwrap();
        }
        assert_eq!(logged(&log), ["first", "rt1", "rt2", "preview", "book"]);
    }

    #[tokio::test]
    async fn cancel_mid_job_and_queued() {
        let (s, log) = ready(20).await;
        let tok = CancellationToken::new();
        let busy = tokio::spawn({
            let (s, tok) = (s.clone(), tok.clone());
            async move {
                s.synth(Priority::Document, job(&["long", "never"], 50), tok)
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        let pre = CancellationToken::new();
        let queued = tokio::spawn({
            let (s, pre) = (s.clone(), pre.clone());
            async move { s.synth(Priority::Realtime, job(&["skipped"], 1), pre).await }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        pre.cancel();
        let t0 = Instant::now();
        tok.cancel();
        assert!(matches!(busy.await.unwrap(), Err(SynthError::Cancelled)));
        assert!(t0.elapsed() < Duration::from_millis(150));
        assert!(matches!(queued.await.unwrap(), Err(SynthError::Cancelled)));
        assert_eq!(logged(&log), ["long"]);
    }

    #[tokio::test]
    async fn silence_join_unknown_voice_and_errors() {
        let (s, log) = ready(0).await;
        let mut j = job(&["abc", "de"], 1);
        j.silence_s = 0.5;
        let out = s
            .synth(Priority::Preview, j, Default::default())
            .await
            .unwrap();
        assert_eq!(out.len(), 3 * 441 + 22050 + 2 * 441);

        let mut j = job(&["x"], 1);
        j.voice = "Nobody".into();
        let r = s.synth(Priority::Preview, j, Default::default()).await;
        assert!(matches!(r, Err(SynthError::UnknownVoice(v)) if v == "Nobody"));
        let r = s
            .synth(Priority::Preview, job(&[], 1), Default::default())
            .await;
        assert!(matches!(r, Err(SynthError::InvalidInput(_))));

        let r = s
            .synth(
                Priority::Document,
                job(&["ok", "FAIL here", "after"], 1),
                Default::default(),
            )
            .await;
        assert!(matches!(r, Err(SynthError::Backend(_))));
        let out = s
            .synth(Priority::Document, job(&["next"], 1), Default::default())
            .await;
        assert_eq!(out.unwrap().len(), 4 * 441);
        assert_eq!(logged(&log), ["abc", "de", "ok", "FAIL here", "next"]);
    }

    #[tokio::test]
    async fn timeout_counts_only_running_time() {
        let (s, log) = ready(20).await;
        let busy = tokio::spawn({
            let s = s.clone();
            async move {
                s.synth(Priority::Realtime, job(&["busy"], 10), Default::default())
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        // Queued ~190 ms behind "busy", runs ~40 ms: fits a 150 ms limit only if queueing is free.
        let limit = Duration::from_millis(150);
        let ok = s.synth_timed(
            Priority::Document,
            job(&["short"], 2),
            Default::default(),
            limit,
        );
        assert!(ok.await.is_ok());
        busy.await.unwrap().unwrap();
        let tok = CancellationToken::new();
        let r = s
            .synth_timed(Priority::Document, job(&["long"], 50), tok.clone(), limit)
            .await;
        assert!(matches!(r, Err(SynthError::Timeout)));
        assert!(tok.is_cancelled());
        assert_eq!(logged(&log), ["busy", "short", "long"]);
    }

    struct Panicky;
    impl SynthBackend for Panicky {
        fn sample_rate(&self) -> u32 {
            24000
        }
        fn synth(
            &mut self,
            text: &str,
            _: &str,
            _: &Style,
            _: u32,
            _: f32,
            _: &CancellationToken,
        ) -> Result<Vec<f32>, SynthError> {
            if text == "boom" {
                panic!("kaboom");
            }
            Ok(vec![0.0; 3])
        }
    }

    #[tokio::test]
    async fn backend_panic_is_contained() {
        let s = Scheduler::spawn(mock_styles(), || Ok(Box::new(Panicky) as _));
        while s.status() == EngineStatus::Loading {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert_eq!(s.sample_rate(), 24000);
        let r = s
            .synth(Priority::Realtime, job(&["boom"], 1), Default::default())
            .await;
        assert!(matches!(r, Err(SynthError::Backend(m)) if m == "panic: kaboom"));
        let r = s
            .synth(Priority::Realtime, job(&["fine"], 1), Default::default())
            .await;
        assert_eq!(r.unwrap().len(), 3);
    }
}
