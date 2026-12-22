//! Engines turned off: health/config ignore them, no download for a pin+off patch, a remove
//! keeps the switch lock, a load interrupted by the switch answers `engine_disabled`.
mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt;

use tonic_studio::api::{AppState, router};
use tonic_studio::config::Config;
use tonic_studio::db::Db;
use tonic_studio::documents::JobManager;
use tonic_studio::engine::SynthBackend;
use tonic_studio::engine_spec::{ModelMode, VoiceKind};
use tonic_studio::engines::Engines;
use tonic_studio::mock::{MockBackend, mock_spec, mock_styles};
use tonic_studio::scheduler::{EngineStatus, Scheduler};
use tonic_studio::voices::FixedVoices;

struct Rig {
    app: Router,
    st: AppState,
    _dir: common::TempDir,
    prepares: Arc<AtomicUsize>,
    models: PathBuf,
}

fn ok_load() -> tonic_studio::scheduler::LoadFn {
    Box::new(|| Ok(Box::new(MockBackend::new(Duration::ZERO).0) as Box<dyn SynthBackend>))
}

/// default `mock` (styles; load fails when `default_fails`), `mock-fixed` (OnDemand, prepare counted, files = models/fixed).
async fn rig(default_fails: bool) -> Rig {
    let dir = common::TempDir::new("st-engine-off");
    let models = dir.path().join("models");
    std::fs::create_dir_all(models.join("fixed")).unwrap();
    let config = Arc::new(Config {
        models_dir: models.clone(),
        data_dir: dir.path().join("data"),
        output_dir: dir.path().join("output"),
        port: 0,
        default_voice: "M3".into(),
        default_steps: 2,
        ..Config::from_env()
    });
    let styles = mock_styles();
    let a_spec = Arc::new(mock_spec(VoiceKind::Styles));
    let a_load: tonic_studio::scheduler::LoadFn = if default_fails {
        Box::new(|| anyhow::bail!("boom"))
    } else {
        ok_load()
    };
    let a = Scheduler::spawn_with(
        a_spec,
        styles.clone(),
        ModelMode::Pinned,
        Box::new(|_| Ok(())),
        a_load,
    );
    let mut c = mock_spec(VoiceKind::Builtin);
    c.name = "mock-fixed";
    c.default_mode = ModelMode::OnDemand;
    c.files = Some(Box::new(|cfg| vec![cfg.models_dir.join("fixed")]));
    let fixed = Arc::new(FixedVoices(c.fixed_voices.clone()));
    let prepares = Arc::new(AtomicUsize::new(0));
    let p = prepares.clone();
    let prep = Box::new(move |_: &tonic_studio::engine_spec::Progress| {
        p.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(300));
        Ok(())
    });
    let b = Scheduler::spawn_with(Arc::new(c), fixed, ModelMode::OnDemand, prep, ok_load());
    let engines = Engines::new(vec![a, b]).unwrap();
    let jobs = JobManager::new(
        Db::open_in_memory().unwrap(),
        engines.clone(),
        config.clone(),
    );
    jobs.start().unwrap();
    let st = AppState {
        config,
        styles,
        cloned: vec![],
        engines,
        jobs,
        shutdown: Default::default(),
        activity: Default::default(),
        started: Instant::now(),
    };
    while st
        .engines
        .iter()
        .any(|s| s.status() == EngineStatus::Loading)
    {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    Rig {
        app: router(st.clone()),
        st,
        _dir: dir,
        prepares,
        models,
    }
}

async fn call(app: Router, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn off(r: &Rig, name: &str) {
    let (s, v) = call(
        r.app.clone(),
        "PATCH",
        &format!("/api/models/{name}"),
        json!({"enabled": false}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

async fn state_is(e: &tonic_studio::scheduler::Scheduler, want: &str) {
    while e.model_info().state != want {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A turned-off default engine's old load failure does not drive health or config.
#[tokio::test]
async fn an_off_engines_old_load_failure_is_not_reported() {
    let r = rig(true).await;
    let (_, h) = call(r.app.clone(), "GET", "/v1/health", Value::Null).await;
    assert_eq!(h["status"], "error");
    let (s, v) = call(
        r.app.clone(),
        "PATCH",
        "/api/models/mock-fixed",
        json!({"enabled": true}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    off(&r, "mock").await;
    let (_, h) = call(r.app.clone(), "GET", "/v1/health", Value::Null).await;
    let (_, c) = call(r.app.clone(), "GET", "/api/config", Value::Null).await;
    assert_eq!(
        (&h["status"], &c["engine_status"], &c["engine_error"]),
        (&json!("ok"), &json!("ok"), &Value::Null)
    );
    assert_eq!(
        h["voices_loaded"],
        r.st.engines
            .by_name("mock-fixed")
            .unwrap()
            .voices()
            .list()
            .len()
    );
}

/// `{"mode":"pinned","enabled":false}` must not start a download for the engine being turned off.
#[tokio::test]
async fn pin_and_off_in_one_patch_starts_no_download() {
    let r = rig(false).await;
    let (s, _) = call(
        r.app.clone(),
        "PATCH",
        "/api/models/mock-fixed",
        json!({"enabled": true}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let e = r.st.engines.by_name("mock-fixed").unwrap();
    call(
        r.app.clone(),
        "POST",
        "/api/models/mock-fixed/load",
        Value::Null,
    )
    .await;
    state_is(e, "ready").await;
    call(
        r.app.clone(),
        "POST",
        "/api/models/mock-fixed/unload",
        Value::Null,
    )
    .await;
    state_is(e, "unloaded").await;
    let base = r.prepares.load(Ordering::SeqCst);
    let (s, v) = call(
        r.app.clone(),
        "PATCH",
        "/api/models/mock-fixed",
        json!({"mode":"pinned","enabled": false}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(r.prepares.load(Ordering::SeqCst), base);
}

/// A remove whose client goes away keeps the switch lock until the delete is done.
#[tokio::test]
async fn an_aborted_remove_keeps_the_switch_lock_while_deleting() {
    let r = rig(false).await;
    let (s, _) = call(
        r.app.clone(),
        "PATCH",
        "/api/models/mock-fixed",
        json!({"enabled": true}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let e = r.st.engines.by_name("mock-fixed").unwrap();
    call(
        r.app.clone(),
        "POST",
        "/api/models/mock-fixed/load",
        Value::Null,
    )
    .await;
    state_is(e, "ready").await;
    let d = r.models.join("fixed");
    for i in 0..200 {
        let sub = d.join(format!("d{i}"));
        std::fs::create_dir_all(&sub).unwrap();
        for j in 0..200 {
            std::fs::write(sub.join(format!("f{j}")), b"x").unwrap();
        }
    }
    let app = r.app.clone();
    let t = tokio::spawn(async move {
        call(app, "DELETE", "/api/models/mock-fixed/files", Value::Null).await
    });
    while e.enabled() || e.model_info().state != "unloaded" {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
    t.abort();
    let (s, _) = call(
        r.app.clone(),
        "PATCH",
        "/api/models/mock-fixed",
        json!({"enabled": true}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // The turn-on waited for the delete: the files are gone when it answers.
    assert!(!d.exists(), "turn-on ran while the delete was still going");
}

/// A request waiting for the load when the engine is turned off gets 400 `engine_disabled`.
#[tokio::test]
async fn a_load_interrupted_by_turning_off_is_engine_disabled() {
    let r = rig(false).await;
    let e = r.st.engines.by_name("mock-fixed").unwrap();
    let voice = e.spec().fixed_voices[0].clone();
    let app = r.app.clone();
    let t = tokio::spawn(async move {
        call(app, "POST", "/v1/tts", json!({"text":"Hi.","voice": voice})).await
    });
    while !matches!(e.model_info().state, "loading" | "downloading") {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    off(&r, "mock-fixed").await;
    let (s, v) = t.await.unwrap();
    assert_eq!(
        (s, &v["error"]["code"]),
        (StatusCode::BAD_REQUEST, &json!("engine_disabled")),
        "{v}"
    );
}

/// An off engine reports the mode and idle minutes saved for it, not the ones it was started with.
#[tokio::test]
async fn an_off_engine_reports_its_saved_mode() {
    let r = rig(false).await;
    off(&r, "mock-fixed").await;
    let (s, v) = call(
        r.app.clone(),
        "PATCH",
        "/api/models/mock-fixed",
        json!({"mode": "idle", "idle_minutes": 7}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, list) = call(r.app.clone(), "GET", "/api/models", Value::Null).await;
    let m = list
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["engine"] == "mock-fixed")
        .unwrap();
    assert_eq!(
        (&m["mode"], &m["idle_minutes"]),
        (&json!("idle"), &json!(7))
    );
    assert_eq!(v["mode"], "idle");
}
