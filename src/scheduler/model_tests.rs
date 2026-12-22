use super::*;
use crate::engine::SynthBackend;
use crate::engine::VoiceData;
use crate::engine_spec::ModelMode;
use crate::engine_spec::VoiceKind;
use crate::mock::{MockBackend, mock_spec, mock_styles};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize};
use std::time::Instant;

/// A shortened first retry wait for the tests that pass it.
const RETRY_FIRST_MS: u64 = 400;
const SLOW_ATTEMPT_MS: u64 = 300;
const PID: u32 = 4242;
/// An idle "minute" in the tests: wide enough that a loaded machine cannot skip a window.
const MINUTE_MS: u64 = 200;

/// Mock whose drop and pid are observable.
struct Counted(MockBackend, Arc<AtomicUsize>);

impl SynthBackend for Counted {
    fn sample_rate(&self) -> u32 {
        self.0.sample_rate()
    }
    fn synth(
        &mut self,
        t: &str,
        l: &str,
        v: &VoiceData,
        s: u32,
        sp: f32,
        c: &CancellationToken,
    ) -> Result<Vec<f32>, SynthError> {
        self.0.synth(t, l, v, s, sp, c)
    }
    fn clone_voice(&mut self, pcm: &[f32]) -> Result<Vec<u8>, SynthError> {
        self.0.clone_voice(pcm)
    }
    fn child_pid(&self) -> Option<u32> {
        Some(PID)
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.1.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Scheduler plus (loads so far, backends alive); the first `fail_loads` loads fail.
fn setup(mode: ModelMode, fail_loads: usize) -> (Scheduler, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let (loads, alive) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (l, a) = (loads.clone(), alive.clone());
    let load = Box::new(move || {
        if l.fetch_add(1, Ordering::SeqCst) < fail_loads {
            anyhow::bail!("no weights");
        }
        a.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Counted(MockBackend::new(Duration::ZERO).0, a.clone())) as _)
    });
    let spec = Arc::new(mock_spec(VoiceKind::Styles));
    let s = Scheduler::spawn_with(spec, mock_styles(), mode, Box::new(|_| Ok(())), load);
    s.set_minute_ms(MINUTE_MS);
    (s, loads, alive)
}

fn job() -> SynthJob {
    SynthJob {
        chunks: vec!["hi".into()],
        lang: "en".into(),
        voice: "M1".into(),
        steps: 1,
        speed: 1.0,
        silence_s: 0.0,
    }
}

async fn run(s: &Scheduler) -> Result<Vec<f32>, SynthError> {
    s.synth(Priority::Realtime, job(), Default::default()).await
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(5), "timeout: {what}");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

async fn started(s: &Scheduler) {
    until("startup", || s.status() != EngineStatus::Loading).await;
}

#[tokio::test]
async fn pinned_never_unloads() {
    let (s, loads, alive) = setup(ModelMode::Pinned, 0);
    started(&s).await;
    until("loaded", || s.child_pid() == Some(PID)).await;
    run(&s).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        (loads.load(Ordering::SeqCst), alive.load(Ordering::SeqCst)),
        (1, 1)
    );
    assert_eq!(s.model_info().state, "ready");
}

#[tokio::test]
async fn on_demand_loads_per_job_and_unloads_after() {
    let (s, loads, alive) = setup(ModelMode::OnDemand, 0);
    started(&s).await;
    assert_eq!(s.model_info().state, "unloaded");
    assert_eq!(s.child_pid(), None);
    run(&s).await.unwrap();
    until("unloaded", || alive.load(Ordering::SeqCst) == 0).await;
    assert_eq!(s.child_pid(), None);
    run(&s).await.unwrap();
    until("unloaded again", || alive.load(Ordering::SeqCst) == 0).await;
    assert_eq!(loads.load(Ordering::SeqCst), 2);
    assert_eq!(s.model_info().state, "unloaded");
}

#[tokio::test]
async fn idle_unloads_after_minutes() {
    let (s, _, alive) = setup(ModelMode::Idle(5), 0);
    started(&s).await;
    run(&s).await.unwrap();
    assert_eq!(s.child_pid(), Some(PID));
    assert!(s.model_info().idle_left_s.is_some());
    assert_eq!(alive.load(Ordering::SeqCst), 1);
    until("idle unload", || alive.load(Ordering::SeqCst) == 0).await;
    until("pid cleared", || s.child_pid().is_none()).await;
}

#[tokio::test]
async fn hold_keeps_model_between_jobs() {
    let (s, loads, alive) = setup(ModelMode::OnDemand, 0);
    started(&s).await;
    let hold = s.hold();
    run(&s).await.unwrap();
    run(&s).await.unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        (loads.load(Ordering::SeqCst), alive.load(Ordering::SeqCst)),
        (1, 1)
    );
    drop(hold);
    until("unload after hold", || alive.load(Ordering::SeqCst) == 0).await;
}

#[tokio::test]
async fn load_error_then_recovery() {
    let (s, loads, _) = setup(ModelMode::OnDemand, 1);
    started(&s).await;
    let r = run(&s).await;
    assert!(matches!(r, Err(SynthError::Backend(m)) if m == "no weights"));
    let info = s.model_info();
    assert_eq!(
        (info.state, info.error.as_deref()),
        ("error", Some("no weights"))
    );
    assert_eq!(s.status(), EngineStatus::Failed("no weights".into()));
    // Rate-limited: the next job gets the stored failure without a new attempt.
    let r = run(&s).await;
    assert!(
        matches!(r, Err(SynthError::Backend(m)) if m.contains("no weights") && m.contains("press Load"))
    );
    assert_eq!(loads.load(Ordering::SeqCst), 1);
    s.load(); // an explicit load always tries
    until("recovered", || s.status() == EngineStatus::Ready).await;
    run(&s).await.unwrap();
    assert_eq!(loads.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn cancelled_queued_job_does_not_load_the_model() {
    let (s, loads, _) = setup(ModelMode::OnDemand, 0);
    started(&s).await;
    let token = CancellationToken::new();
    token.cancel();
    let r = s.synth(Priority::Realtime, job(), token).await;
    assert!(matches!(r, Err(SynthError::Cancelled)));
    assert_eq!(loads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn explicit_load_unload_and_live_mode_change() {
    let (s, _, alive) = setup(ModelMode::OnDemand, 0);
    started(&s).await;
    s.load();
    until("loaded", || alive.load(Ordering::SeqCst) == 1).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(alive.load(Ordering::SeqCst), 1); // no job ran yet: on_demand keeps it
    s.unload();
    until("unloaded", || alive.load(Ordering::SeqCst) == 0).await;
    s.set_mode(ModelMode::Idle(1));
    assert_eq!(s.model_info().mode, "idle");
    s.load();
    until("loaded", || alive.load(Ordering::SeqCst) == 1).await;
    until("idle unload", || alive.load(Ordering::SeqCst) == 0).await;
}

#[tokio::test]
async fn pinned_mode_loads_an_unloaded_model() {
    let (s, _, alive) = setup(ModelMode::OnDemand, 0);
    started(&s).await;
    s.set_mode(ModelMode::Pinned);
    until("loaded", || alive.load(Ordering::SeqCst) == 1).await;
}

#[tokio::test]
async fn idle_countdown_pauses_while_held() {
    let (s, _, _) = setup(ModelMode::Idle(60), 0);
    started(&s).await;
    assert!(s.model_info().idle_left_s.is_none()); // not loaded yet
    s.load();
    until("ready", || s.model_info().state == "ready").await;
    let hold = s.hold();
    assert!(s.model_info().idle_left_s.is_none());
    drop(hold);
}

#[tokio::test]
async fn prepare_runs_before_every_load_and_reports_downloading() {
    let (runs, seen) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (r, sn) = (runs.clone(), seen.clone());
    let prepare = Box::new(move |p: &crate::engine_spec::Progress| {
        r.fetch_add(1, Ordering::SeqCst);
        p(50);
        sn.store(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        Ok(())
    });
    let load = Box::new(|| Ok(Box::new(MockBackend::new(Duration::ZERO).0) as _));
    let spec = Arc::new(mock_spec(VoiceKind::Styles));
    let s = Scheduler::spawn_with(spec, mock_styles(), ModelMode::OnDemand, prepare, load);
    started(&s).await;
    s.load();
    until("downloading", || s.model_info().download_pct == Some(50)).await;
    until("ready", || s.model_info().state == "ready").await;
    s.unload();
    until("unloaded", || s.model_info().state == "unloaded").await;
    let before = runs.load(Ordering::SeqCst); // startup + first load
    s.load();
    until("prepared and ready again", || {
        runs.load(Ordering::SeqCst) == before + 1 && s.model_info().state == "ready"
    })
    .await;
}

#[tokio::test]
async fn load_and_pinned_cancel_a_pending_unload() {
    for pin in [false, true] {
        let (s, _, alive) = setup(ModelMode::Idle(1000), 0); // never idles out within the test
        started(&s).await;
        let hold = s.hold();
        run(&s).await.unwrap();
        s.unload(); // waits for the hold
        if pin {
            s.set_mode(ModelMode::Pinned);
        } else {
            s.load();
        }
        drop(hold);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(alive.load(Ordering::SeqCst), 1, "pinned: {pin}");
    }
}

/// Mock whose pid is set from outside (a respawned worker).
struct Respawning(MockBackend, Arc<AtomicU32>);

impl SynthBackend for Respawning {
    fn sample_rate(&self) -> u32 {
        self.0.sample_rate()
    }
    fn synth(
        &mut self,
        t: &str,
        l: &str,
        v: &VoiceData,
        s: u32,
        sp: f32,
        c: &CancellationToken,
    ) -> Result<Vec<f32>, SynthError> {
        self.0.synth(t, l, v, s, sp, c)
    }
    fn child_pid(&self) -> Option<u32> {
        Some(self.1.load(Ordering::SeqCst)).filter(|&p| p != 0)
    }
}

#[tokio::test]
async fn child_pid_is_refreshed_after_a_job() {
    let pid = Arc::new(AtomicU32::new(PID));
    let p = pid.clone();
    let load = Box::new(move || {
        Ok(Box::new(Respawning(MockBackend::new(Duration::ZERO).0, p.clone())) as _)
    });
    let spec = Arc::new(mock_spec(VoiceKind::Styles));
    let s = Scheduler::spawn_with(
        spec,
        mock_styles(),
        ModelMode::Pinned,
        Box::new(|_| Ok(())),
        load,
    );
    until("loaded", || s.child_pid() == Some(PID)).await;
    pid.store(PID + 1, Ordering::SeqCst);
    run(&s).await.unwrap();
    assert_eq!(s.child_pid(), Some(PID + 1));
    pid.store(0, Ordering::SeqCst);
    run(&s).await.unwrap();
    assert_eq!(s.child_pid(), None);
}

const SLOW_PREPARE_MS: u64 = 300;
const MID_RETRY_MS: u64 = 100;

#[tokio::test]
async fn failure_stays_failed_while_a_retry_loads() {
    let prepare = Box::new(|_: &crate::engine_spec::Progress| {
        std::thread::sleep(Duration::from_millis(SLOW_PREPARE_MS));
        anyhow::bail!("no network")
    });
    let load = Box::new(|| Ok(Box::new(MockBackend::new(Duration::ZERO).0) as _));
    let spec = Arc::new(mock_spec(VoiceKind::Styles));
    let s = Scheduler::spawn_with(spec, mock_styles(), ModelMode::Pinned, prepare, load);
    started(&s).await;
    assert_eq!(s.status(), EngineStatus::Failed("no network".into()));
    s.load();
    let s2 = s.clone();
    let req = tokio::spawn(async move { run(&s2).await });
    tokio::time::sleep(Duration::from_millis(MID_RETRY_MS)).await;
    assert_eq!(s.status(), EngineStatus::Failed("no network".into()));
    assert!(matches!(req.await.unwrap(), Err(SynthError::Backend(_))));
}

#[tokio::test]
async fn failed_engine_answers_an_unknown_voice_with_its_load_failure() {
    let (s, _, _) = setup(ModelMode::Pinned, 1);
    started(&s).await;
    let mut j = job();
    j.voice = "Nobody".into();
    let r = s.synth(Priority::Realtime, j, Default::default()).await;
    assert!(matches!(r, Err(SynthError::Backend(m)) if m.contains("no weights")));
}

#[tokio::test]
async fn a_clone_after_a_failed_load_tries_again() {
    let (s, loads, _) = setup(ModelMode::OnDemand, 1);
    started(&s).await;
    assert!(run(&s).await.is_err());
    assert!(run(&s).await.is_err()); // rate-limited: no new attempt
    s.clone_voice(vec![0.0; 8]).await.unwrap();
    assert_eq!(loads.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn load_after_a_failure_reads_loading_at_once() {
    let prepare = Box::new(|_: &crate::engine_spec::Progress| {
        std::thread::sleep(Duration::from_millis(SLOW_PREPARE_MS));
        anyhow::bail!("no network")
    });
    let load = Box::new(|| Ok(Box::new(MockBackend::new(Duration::ZERO).0) as _));
    let spec = Arc::new(mock_spec(VoiceKind::Styles));
    let s = Scheduler::spawn_with(spec, mock_styles(), ModelMode::Pinned, prepare, load);
    started(&s).await;
    assert_eq!(s.model_info().state, "error");
    s.load();
    assert_eq!(s.model_info().state, "loading");
}

/// Mock that loses its model on each synth while `lost` (a count) is above zero.
struct Lossy(MockBackend, Arc<AtomicUsize>);

impl SynthBackend for Lossy {
    fn sample_rate(&self) -> u32 {
        self.0.sample_rate()
    }
    fn synth(
        &mut self,
        t: &str,
        l: &str,
        v: &VoiceData,
        s: u32,
        sp: f32,
        c: &CancellationToken,
    ) -> Result<Vec<f32>, SynthError> {
        if self.1.load(Ordering::SeqCst) > 0 {
            self.1.fetch_sub(1, Ordering::SeqCst);
            return Err(SynthError::ModelLost("worker died".into()));
        }
        self.0.synth(t, l, v, s, sp, c)
    }
}

/// A pinned scheduler of [`Lossy`] backends sharing `lost`; loads fail while `fail_loads` is set.
fn lossy() -> (
    Scheduler,
    Arc<AtomicUsize>,
    Arc<AtomicBool>,
    Arc<AtomicUsize>,
) {
    let (lost, fail) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicBool::new(false)),
    );
    let (f, fl, loads) = (lost.clone(), fail.clone(), Arc::new(AtomicUsize::new(0)));
    let l = loads.clone();
    let load = Box::new(move || {
        l.fetch_add(1, Ordering::SeqCst);
        anyhow::ensure!(!fl.load(Ordering::SeqCst), "cannot restart");
        Ok(Box::new(Lossy(MockBackend::new(Duration::ZERO).0, f.clone())) as _)
    });
    let spec = Arc::new(mock_spec(VoiceKind::Styles));
    let mode = ModelMode::Pinned;
    let s = Scheduler::spawn_with(spec, mock_styles(), mode, Box::new(|_| Ok(())), load);
    s.set_retry_first(Duration::from_millis(RETRY_FIRST_MS));
    (s, lost, fail, loads)
}

#[tokio::test]
async fn a_job_that_loses_the_model_once_is_rerun_after_a_reload() {
    let (s, lost, _, loads) = lossy();
    until("loaded", || s.status() == EngineStatus::Ready).await;
    lost.store(1, Ordering::SeqCst);
    run(&s).await.unwrap(); // transparent: the caller never sees the loss
    assert_eq!(loads.load(Ordering::SeqCst), 2);
    assert_eq!(s.model_info().state, "ready");
}

#[tokio::test]
async fn a_model_lost_twice_is_an_error_and_the_next_request_loads_without_waiting() {
    let (s, lost, _, loads) = lossy();
    until("loaded", || s.status() == EngineStatus::Ready).await;
    lost.store(2, Ordering::SeqCst);
    assert!(matches!(run(&s).await, Err(SynthError::ModelLost(_))));
    assert_eq!(s.model_info().state, "unloaded");
    assert_eq!(s.child_pid(), None);
    assert_eq!(loads.load(Ordering::SeqCst), 2);
    run(&s).await.unwrap(); // no backoff: a plain load
    assert_eq!(loads.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_lost_model_that_cannot_load_again_is_a_stored_failure_with_backoff() {
    let (s, lost, fail, loads) = lossy();
    until("loaded", || s.status() == EngineStatus::Ready).await;
    lost.store(1, Ordering::SeqCst);
    fail.store(true, Ordering::SeqCst);
    assert!(matches!(run(&s).await, Err(SynthError::Backend(m)) if m == "cannot restart"));
    assert_eq!(s.model_info().state, "error");
    let r = run(&s).await; // inside the window: no new attempt
    assert!(matches!(r, Err(SynthError::Backend(m)) if m.contains("press Load")));
    assert_eq!(loads.load(Ordering::SeqCst), 2);
    fail.store(false, Ordering::SeqCst);
    s.load(); // an explicit load always tries
    until("recovered", || s.status() == EngineStatus::Ready).await;
    run(&s).await.unwrap();
}

/// A voice that exists only once the model files are there.
struct LateVoices(Arc<AtomicBool>);

impl crate::voices::VoiceLookup for LateVoices {
    fn get(&self, name: &str) -> Option<VoiceData> {
        self.0
            .load(Ordering::SeqCst)
            .then(|| Arc::new(name.to_string()) as VoiceData)
    }
    fn list(&self) -> Vec<(String, crate::styles::StyleKind, Option<std::path::PathBuf>)> {
        vec![]
    }
}

#[tokio::test]
async fn a_failed_engine_with_missing_voices_retries_once_the_window_passed() {
    let (files, tries) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicUsize::new(0)),
    );
    let (f, t) = (files.clone(), tries.clone());
    let prepare = Box::new(move |_: &crate::engine_spec::Progress| {
        if t.fetch_add(1, Ordering::SeqCst) == 0 {
            anyhow::bail!("no network");
        }
        f.store(true, Ordering::SeqCst); // the download filled the store
        Ok(())
    });
    let load = Box::new(|| Ok(Box::new(MockBackend::new(Duration::ZERO).0) as _));
    let spec = Arc::new(mock_spec(VoiceKind::Styles));
    let s = Scheduler::spawn_with(
        spec,
        Arc::new(LateVoices(files)),
        ModelMode::Pinned,
        prepare,
        load,
    );
    s.set_retry_first(Duration::from_millis(RETRY_FIRST_MS));
    started(&s).await;
    let r = run(&s).await;
    assert!(matches!(r, Err(SynthError::Backend(m)) if m.contains("the next request retries")));
    assert_eq!(
        tries.load(Ordering::SeqCst),
        1,
        "inside the window: no attempt"
    );
    tokio::time::sleep(Duration::from_millis(RETRY_FIRST_MS)).await;
    assert!(run(&s).await.is_err()); // this request starts the attempt
    until("retried and ready", || s.status() == EngineStatus::Ready).await;
    run(&s).await.unwrap();
    assert_eq!(tries.load(Ordering::SeqCst), 2);
}

/// A request-triggered retry is implicit: requests arriving during a slow failing attempt must
/// not turn it into further explicit attempts (downloads would repeat back to back).
#[tokio::test]
async fn requests_during_a_failing_retry_do_not_start_another_attempt() {
    let tries = Arc::new(AtomicUsize::new(0));
    let t = tries.clone();
    let prepare = Box::new(move |_: &crate::engine_spec::Progress| {
        if t.fetch_add(1, Ordering::SeqCst) > 0 {
            std::thread::sleep(Duration::from_millis(SLOW_ATTEMPT_MS));
        }
        anyhow::bail!("no network")
    });
    let load = Box::new(|| Ok(Box::new(MockBackend::new(Duration::ZERO).0) as _));
    let spec = Arc::new(mock_spec(VoiceKind::Styles));
    let voices = Arc::new(LateVoices(Arc::new(AtomicBool::new(false))));
    let s = Scheduler::spawn_with(spec, voices, ModelMode::Pinned, prepare, load);
    s.set_retry_first(Duration::from_millis(RETRY_FIRST_MS));
    started(&s).await;
    tokio::time::sleep(Duration::from_millis(RETRY_FIRST_MS)).await;
    assert!(run(&s).await.is_err()); // starts the one implicit attempt
    for _ in 0..3 {
        assert!(run(&s).await.is_err()); // during / after it
        tokio::time::sleep(Duration::from_millis(SLOW_ATTEMPT_MS / 2)).await;
    }
    tokio::time::sleep(Duration::from_millis(SLOW_ATTEMPT_MS)).await;
    assert_eq!(tries.load(Ordering::SeqCst), 2);
}

/// A slow-loading pinned scheduler; the counter is the backends alive.
fn slow_pinned() -> (Scheduler, Arc<AtomicUsize>) {
    let alive = Arc::new(AtomicUsize::new(0));
    let a = alive.clone();
    let load = Box::new(move || {
        std::thread::sleep(Duration::from_millis(SLOW_ATTEMPT_MS));
        a.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Counted(MockBackend::new(Duration::ZERO).0, a.clone())) as _)
    });
    let spec = Arc::new(mock_spec(VoiceKind::Styles));
    let s = Scheduler::spawn_with(
        spec,
        mock_styles(),
        ModelMode::Pinned,
        Box::new(|_| Ok(())),
        load,
    );
    (s, alive)
}

#[tokio::test]
async fn turning_off_while_loading_ends_unloaded() {
    let (s, alive) = slow_pinned();
    assert_eq!(s.model_info().state, "loading");
    s.set_enabled(false); // no unload(): the worker itself must not keep a turned-off model
    until("unloaded", || {
        s.model_info().state == "unloaded" && alive.load(Ordering::SeqCst) == 0
    })
    .await;
    tokio::time::sleep(Duration::from_millis(SLOW_ATTEMPT_MS)).await;
    assert_eq!(s.model_info().state, "unloaded");
}

#[tokio::test]
async fn turning_on_before_the_first_startup_step_still_loads() {
    let (s, loads, _) = setup(ModelMode::OnDemand, 0);
    s.set_enabled(false);
    s.set_enabled(true);
    s.load();
    until("loaded", || {
        loads.load(Ordering::SeqCst) == 1 && s.model_info().state == "ready"
    })
    .await;
}

#[tokio::test]
async fn a_load_asked_while_off_is_dropped() {
    let (s, loads, _) = setup(ModelMode::OnDemand, 0);
    started(&s).await;
    s.set_enabled(false);
    s.load();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(loads.load(Ordering::SeqCst), 0);
    s.set_enabled(true);
    s.load();
    until("loaded", || loads.load(Ordering::SeqCst) == 1).await;
}

/// Work queued before the switch-off is failed (`EngineDisabled`), never run: no load, no download.
#[tokio::test]
async fn queued_work_after_turning_off_fails_without_reloading() {
    let prepares = Arc::new(AtomicUsize::new(0));
    let p = prepares.clone();
    let prepare = Box::new(move |_: &crate::engine_spec::Progress| {
        p.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let load = Box::new(|| Ok(Box::new(MockBackend::new(Duration::from_millis(150)).0) as _));
    let spec = Arc::new(mock_spec(VoiceKind::Styles));
    let s = Scheduler::spawn_with(spec, mock_styles(), ModelMode::OnDemand, prepare, load);
    started(&s).await;
    let (a, b) = (s.clone(), s.clone());
    let j1 = tokio::spawn(async move { run(&a).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    let j2 = tokio::spawn(async move { run(&b).await });
    tokio::time::sleep(Duration::from_millis(10)).await;
    until("busy", || s.model_info().state == "busy").await;
    let base = prepares.load(Ordering::SeqCst);
    s.set_enabled(false);
    assert!(matches!(
        j2.await.unwrap(),
        Err(SynthError::EngineDisabled(_))
    ));
    assert!(j1.await.unwrap().is_ok(), "the running job finishes");
    until("unloaded", || s.model_info().state == "unloaded").await;
    assert_eq!(prepares.load(Ordering::SeqCst), base, "nothing was fetched");
    assert!(matches!(run(&s).await, Err(SynthError::EngineDisabled(_))));
}

#[tokio::test]
async fn load_while_off_does_not_leave_state_loading() {
    let (s, loads, _) = setup(ModelMode::OnDemand, 0);
    started(&s).await;
    s.set_enabled(false);
    s.load();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(loads.load(Ordering::SeqCst), 0);
    assert_eq!(s.model_info().state, "unloaded");
}

#[tokio::test]
async fn on_then_off_quickly_never_sticks_in_loading() {
    let (s, _, _) = setup(ModelMode::OnDemand, 0);
    started(&s).await;
    s.set_enabled(false);
    let mut stuck = 0;
    for _ in 0..200 {
        s.set_enabled(true);
        s.load();
        s.set_enabled(false);
        tokio::time::sleep(Duration::from_millis(5)).await;
        let t = Instant::now();
        while s.model_info().state != "unloaded" && t.elapsed() < Duration::from_millis(300) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        if s.model_info().state != "unloaded" {
            stuck += 1;
            // recover
            s.set_enabled(true);
            s.load();
            until("ready", || s.model_info().state == "ready").await;
            s.set_enabled(false);
            until("unloaded", || s.model_info().state == "unloaded").await;
        }
    }
    assert_eq!(stuck, 0, "stuck in loading after on/off");
}

#[tokio::test]
async fn off_during_a_download_does_not_load() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let prepare = Box::new(move |p: &crate::engine_spec::Progress| {
        if c.fetch_add(1, Ordering::SeqCst) > 0 {
            p(10);
            std::thread::sleep(Duration::from_millis(400));
        }
        Ok(())
    });
    let loads = Arc::new(AtomicUsize::new(0));
    let l = loads.clone();
    let load = Box::new(move || {
        l.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(MockBackend::new(Duration::ZERO).0) as _)
    });
    let spec = Arc::new(mock_spec(VoiceKind::Styles));
    let s = Scheduler::spawn_with(spec, mock_styles(), ModelMode::OnDemand, prepare, load);
    started(&s).await;
    s.load();
    until("downloading", || s.model_info().state == "downloading").await;
    s.set_enabled(false);
    s.unload();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(s.model_info().state, "unloaded");
    assert_eq!(
        loads.load(Ordering::SeqCst),
        0,
        "loaded the model after it was turned off"
    );
}
