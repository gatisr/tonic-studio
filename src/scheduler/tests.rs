use super::*;
use crate::engine::SynthBackend;
use crate::engine::VoiceData;
use crate::engine_spec::StepRange;
use crate::engine_spec::VoiceKind;
use crate::mock::{MockBackend, mock_cloned, mock_spec, mock_styles};
use std::sync::Mutex;

fn spec() -> Arc<EngineSpec> {
    Arc::new(mock_spec(VoiceKind::Styles))
}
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
    let s = crate::mock::spawn_once(spec(), mock_styles(), move || Ok(Box::new(backend) as _));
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
    let s = crate::mock::spawn_once(spec(), mock_styles(), move || {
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

    let f = crate::mock::spawn_once(spec(), mock_styles(), || anyhow::bail!("no weights"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(f.status(), EngineStatus::Failed("no weights".into()));
    let r = f
        .synth(Priority::Realtime, job(&["hi"], 1), Default::default())
        .await;
    assert!(matches!(r, Err(SynthError::Backend(m)) if m.contains("no weights")));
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
        _: &VoiceData,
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
    let s = crate::mock::spawn_once(spec(), mock_styles(), || Ok(Box::new(Panicky) as _));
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

/// Cloned-voice engine over the mock; returns the scheduler and the `steps` the backend saw.
async fn cloned() -> (Scheduler, Arc<Mutex<Vec<u32>>>) {
    let (backend, _) = MockBackend::new(Duration::ZERO);
    let steps = backend.steps_log.clone();
    let mut spec = mock_spec(VoiceKind::Cloned);
    spec.steps = StepRange {
        default: 16,
        min: 8,
        max: 32,
    };
    let s = crate::mock::spawn_once(Arc::new(spec), mock_cloned(&["Anna"]), move || {
        Ok(Box::new(backend) as _)
    });
    while s.status() == EngineStatus::Loading {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    (s, steps)
}

#[tokio::test]
async fn cloned_voice_clone_and_steps_range() {
    let (s, steps) = cloned().await;
    let mut j = job(&["hello"], 2);
    j.voice = "Anna".into();
    // Clamping is the callers' job (spec.steps.clamp); the backend gets what it is given.
    j.steps = s.spec().steps.clamp(j.steps);
    assert_eq!(j.steps, 8);
    assert!(
        !s.synth(Priority::Realtime, j, Default::default())
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(*steps.lock().unwrap(), [8]);
    assert_eq!(s.spec().steps.clamp(99), 32);
    assert_eq!(
        s.clone_voice(vec![0.0; 5]).await.unwrap(),
        5usize.to_le_bytes()
    );
    assert!(matches!(
        s.clone_voice(vec![]).await,
        Err(SynthError::InvalidInput(_))
    ));
    let r = s
        .synth(Priority::Realtime, job(&["x"], 1), Default::default())
        .await;
    assert!(
        matches!(r, Err(SynthError::UnknownVoice(_))),
        "M1 is not a cloned voice"
    );
}

#[tokio::test]
async fn style_backend_rejects_cloned_voice_and_clone_unsupported() {
    struct StyleOnly;
    impl SynthBackend for StyleOnly {
        fn sample_rate(&self) -> u32 {
            24000
        }
        fn synth(
            &mut self,
            _: &str,
            _: &str,
            v: &VoiceData,
            _: u32,
            _: f32,
            _: &CancellationToken,
        ) -> Result<Vec<f32>, SynthError> {
            crate::voices::style_of(v)?;
            Ok(vec![0.0])
        }
    }
    let s = crate::mock::spawn_once(spec(), mock_cloned(&["Anna"]), || {
        Ok(Box::new(StyleOnly) as _)
    });
    while s.status() == EngineStatus::Loading {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let mut j = job(&["hi"], 1);
    j.voice = "Anna".into();
    let r = s.synth(Priority::Realtime, j, Default::default()).await;
    assert!(matches!(r, Err(SynthError::UnknownVoice(_))));
    assert!(matches!(
        s.clone_voice(vec![0.0]).await,
        Err(SynthError::Unsupported)
    ));
}

#[tokio::test]
async fn last_synth_and_child_pid() {
    let (s, _) = ready(0).await;
    assert!(s.last().is_none());
    assert_eq!(s.child_pid(), None);
    s.synth(Priority::Realtime, job(&["abcd"], 3), Default::default())
        .await
        .unwrap();
    let l = s.last().unwrap();
    assert_eq!((l.chars, l.steps), (4, 3));
    assert!(l.audio_s > 0.0 && l.rtf >= 0.0);
}

/// The scheduler hands the switch of a `rules_optional` engine to its backend before each job
/// (it no longer applies the rules itself); engines without a switch never get one.
#[tokio::test]
async fn text_rules_switch_is_passed_to_the_backend() {
    for (optional, switch, want) in [
        (true, None, Some(true)),
        (true, Some(false), Some(false)),
        (true, Some(true), Some(true)),
        (false, Some(false), None),
    ] {
        let (backend, log) = MockBackend::new(Duration::ZERO);
        let seen = backend.rules.clone();
        let mut spec = mock_spec(VoiceKind::Styles);
        spec.rules_optional = optional;
        let s = crate::mock::spawn_once(Arc::new(spec), mock_styles(), move || {
            Ok(Box::new(backend) as _)
        });
        while s.status() == EngineStatus::Loading {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        if let Some(on) = switch {
            s.set_text_rules(on);
        }
        s.synth(Priority::Realtime, job(&["a@b"], 2), Default::default())
            .await
            .unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            want,
            "optional {optional}, {switch:?}"
        );
        assert_eq!(logged(&log).concat(), "a@b", "text passed untouched");
    }
}
