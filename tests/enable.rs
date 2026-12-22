//! Engines turned on/off in Settings, removing an engine's files, and voice labels.
mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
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
use tonic_studio::engine_spec::VoiceKind;
use tonic_studio::engines::Engines;
use tonic_studio::mock::{mock_engine, mock_spec, mock_styles};
use tonic_studio::scheduler::EngineStatus;
use tonic_studio::voices::FixedVoices;
use tonic_studio::voices::meta::Voice;
use tonic_studio::voices::store::ClonedStore;

struct Rig {
    app: Router,
    st: AppState,
    dir: common::TempDir,
}

impl Rig {
    fn models(&self) -> PathBuf {
        self.dir.path().join("models")
    }
}

/// Engines: `mock` (styles, default), `mock-cloned` (files = `files`, a cloned voice "Anna"),
/// `mock-fixed` (fixed voice `xx-female`, labelled "Xx / female").
async fn rig(files: impl Fn(&Path) -> Vec<PathBuf> + Send + Sync + 'static) -> Rig {
    rig_with(files, Duration::ZERO).await
}

/// `rig` whose mock engines take `d` per synthesis step.
async fn rig_with(
    files: impl Fn(&Path) -> Vec<PathBuf> + Send + Sync + 'static,
    d: Duration,
) -> Rig {
    let dir = common::TempDir::new("st-enable");
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    let config = Arc::new(Config {
        models_dir: models,
        data_dir: dir.path().join("data"),
        output_dir: dir.path().join("output"),
        port: 0,
        default_voice: "M3".into(),
        default_steps: 2,
        ..Config::from_env()
    });
    let styles = mock_styles();
    let store = ClonedStore::load(config.data_dir.join("voices"), "mock-cloned");
    let meta = Voice {
        id: "anna-1".into(),
        name: "Anna Display".into(),
        language: "en".into(),
        ref_text: "Hi".into(),
        notes: String::new(),
        created: "2026-01-01T00:00:00Z".into(),
        engine: "mock-cloned".into(),
    };
    store.create(meta, b"RIFF", vec![0.0; 8], vec![1]).unwrap();
    let mut b = mock_spec(VoiceKind::Cloned);
    b.name = "mock-cloned";
    b.display = "Cloner";
    b.files = Some(Box::new(move |c| files(&c.models_dir)));
    let mut c = mock_spec(VoiceKind::Builtin);
    c.name = "mock-fixed";
    c.languages.push(("xx".into(), "Xx".into()));
    c.fixed_voice_label = Some(Box::new(|v| v.replacen("xx-", "Xx / ", 1)));
    let fixed = Arc::new(FixedVoices(c.fixed_voices.clone()));
    let list = vec![
        mock_engine(mock_spec(VoiceKind::Styles), styles.clone(), d).0,
        mock_engine(b, Arc::new(store.clone()), d).0,
        mock_engine(c, fixed, d).0,
    ];
    store.attach(list[1].clone());
    let engines = Engines::new(list).unwrap();
    let jobs = JobManager::new(
        Db::open_in_memory().unwrap(),
        engines.clone(),
        config.clone(),
    );
    jobs.start().unwrap();
    let st = AppState {
        config,
        styles,
        cloned: vec![store],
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
        dir,
    }
}

async fn call(r: &Rig, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    send(r.app.clone(), method, uri, body).await
}

async fn send(app: Router, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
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

async fn toggle(r: &Rig, engine: &str, on: bool) -> (StatusCode, Value) {
    call(
        r,
        "PATCH",
        &format!("/api/models/{engine}"),
        json!({"enabled": on}),
    )
    .await
}

async fn names(r: &Rig) -> Vec<String> {
    let (_, v) = call(r, "GET", "/v1/styles", Value::Null).await;
    v["styles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_string())
        .collect()
}

fn error_code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn disabling_hides_voices_and_voice_requests_say_engine_disabled() {
    let r = rig(|_| vec![]).await;
    assert!(names(&r).await.contains(&"anna-1".to_string()));
    let (s, m) = toggle(&r, "mock-cloned", false).await;
    assert_eq!(
        (s, m["state"].as_str(), m["enabled"].as_bool()),
        (StatusCode::OK, Some("disabled"), Some(false))
    );
    assert!(!names(&r).await.contains(&"anna-1".to_string()));
    let (_, voices) = call(&r, "GET", "/api/voices", Value::Null).await;
    assert_eq!(voices, json!([]));
    let (s, v) = call(
        &r,
        "POST",
        "/v1/tts",
        json!({"text": "Hi.", "voice": "anna-1", "lang": "en"}),
    )
    .await;
    assert_eq!(
        (s, error_code(&v)),
        (StatusCode::BAD_REQUEST, "engine_disabled")
    );
    assert_eq!(
        v["error"]["message"],
        "Cloner is turned off \u{2014} turn it on in Settings"
    );
    let (_, engines) = call(&r, "GET", "/api/engines", Value::Null).await;
    assert_eq!(engines[1]["display"], json!("Cloner"));
    assert_eq!(engines[0]["display"], json!("Mock"));
    assert_eq!(engines[1]["enabled"], json!(false));
    assert_eq!(engines[1]["cloned_voices"], json!(1));
    let (s, v) = call(&r, "POST", "/api/models/mock-cloned/load", Value::Null).await;
    assert_eq!(
        (s, error_code(&v)),
        (StatusCode::BAD_REQUEST, "engine_disabled")
    );
}

#[tokio::test]
async fn enabling_loads_right_away_and_lists_the_voices_again() {
    let r = rig(|_| vec![]).await;
    toggle(&r, "mock-cloned", false).await;
    let (s, m) = toggle(&r, "mock-cloned", true).await;
    assert_eq!((s, m["enabled"].as_bool()), (StatusCode::OK, Some(true)));
    let deadline = Instant::now() + Duration::from_secs(10);
    while r
        .st
        .engines
        .by_name("mock-cloned")
        .unwrap()
        .model_info()
        .state
        != "ready"
    {
        assert!(Instant::now() < deadline, "engine did not load");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(names(&r).await.contains(&"anna-1".to_string()));
}

#[tokio::test]
async fn the_last_enabled_engine_cannot_be_disabled() {
    let r = rig(|_| vec![]).await;
    assert_eq!(toggle(&r, "mock-cloned", false).await.0, StatusCode::OK);
    assert_eq!(toggle(&r, "mock-fixed", false).await.0, StatusCode::OK);
    let (s, v) = toggle(&r, "mock", false).await;
    assert_eq!((s, error_code(&v)), (StatusCode::CONFLICT, "conflict"));
    assert!(r.st.engines.by_name("mock").unwrap().enabled());
}

/// Turning an engine off keeps the saved default; the effective one falls back and returns.
#[tokio::test]
async fn disabling_keeps_the_default_and_the_effective_one_falls_back() {
    let r = rig(|_| vec![]).await;
    let set = |body: Value| call(&r, "PATCH", "/api/settings", body);
    assert_eq!(
        set(json!({"default_voice": "anna-1"})).await.0,
        StatusCode::OK
    );
    assert_eq!(set(json!({"default_lang": "xx"})).await.0, StatusCode::OK);
    toggle(&r, "mock-cloned", false).await;
    toggle(&r, "mock-fixed", false).await;
    let (_, s) = call(&r, "GET", "/api/settings", Value::Null).await;
    assert_eq!(
        (&s["default_voice"], &s["default_lang"]),
        (&json!("anna-1"), &json!("xx"))
    );
    assert_eq!(
        (&s["effective_default_voice"], &s["effective_default_lang"]),
        (&json!("M3"), &json!("en"))
    );
    let (_, c) = call(&r, "GET", "/api/config", Value::Null).await;
    assert_eq!(
        (&c["default_voice"], &c["default_lang"]),
        (&json!("M3"), &json!("en"))
    );
    // A turned-off engine's voice may be saved as default.
    assert_eq!(
        set(json!({"default_voice": "xx-female"})).await.0,
        StatusCode::OK
    );
    assert_eq!(
        set(json!({"default_voice": "anna-1"})).await.0,
        StatusCode::OK
    );
    toggle(&r, "mock-cloned", true).await;
    toggle(&r, "mock-fixed", true).await;
    let (_, s) = call(&r, "GET", "/api/settings", Value::Null).await;
    assert_eq!(
        (&s["effective_default_voice"], &s["effective_default_lang"]),
        (&json!("anna-1"), &json!("xx"))
    );
}

#[tokio::test]
async fn labels_name_custom_cloned_and_builtin_voices() {
    let r = rig(|_| vec![]).await;
    let (_, v) = call(&r, "GET", "/v1/styles", Value::Null).await;
    let label = |n: &str| {
        let s = v["styles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == n)
            .unwrap();
        s["label"].as_str().unwrap().to_string()
    };
    assert_eq!(label("M1"), "M1");
    assert_eq!(label("anna-1"), "Anna Display");
    assert_eq!(label("xx-female"), "Xx / female");
    let style = json!({"name": "Mine", "style_ttl": {"dims": [1, 1, 1], "data": [[[0.5]]]},
        "style_dp": {"dims": [1, 1, 1], "data": [[[0.5]]]}});
    let (s, _) = call(&r, "POST", "/v1/styles/import", style).await;
    assert_eq!(s, StatusCode::OK);
    let (_, v) = call(&r, "GET", "/v1/styles", Value::Null).await;
    let mine = v["styles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "Mine")
        .unwrap();
    assert_eq!(
        (mine["kind"].as_str(), mine["label"].as_str()),
        (Some("custom"), Some("Mine"))
    );
}

#[tokio::test]
async fn removing_files_disables_unloads_deletes_and_keeps_voices() {
    let r = rig(|m| vec![m.join("weights")]).await;
    std::fs::create_dir_all(r.models().join("weights")).unwrap();
    std::fs::write(r.models().join("weights/a.bin"), vec![0u8; 100]).unwrap();
    let (_, e) = call(&r, "GET", "/api/engines", Value::Null).await;
    assert_eq!(
        (e[1]["removable"].as_bool(), e[1]["disk_bytes"].as_u64()),
        (Some(true), Some(100))
    );
    assert_eq!(e[0]["removable"], json!(false));
    let (s, m) = call(&r, "DELETE", "/api/models/mock-cloned/files", Value::Null).await;
    assert_eq!((s, m["state"].as_str()), (StatusCode::OK, Some("disabled")));
    assert!(!r.models().join("weights").exists());
    let (_, voices) = call(&r, "GET", "/api/engines", Value::Null).await;
    assert_eq!(voices[1]["cloned_voices"], json!(1));
    assert!(r.dir.path().join("data/voices/anna-1").exists());
}

#[tokio::test]
async fn removing_is_not_offered_without_the_hook_and_not_for_the_last_engine() {
    let r = rig(|_| vec![]).await;
    let (s, _) = call(&r, "DELETE", "/api/models/mock/files", Value::Null).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = call(&r, "DELETE", "/api/models/nope/files", Value::Null).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    toggle(&r, "mock", false).await;
    toggle(&r, "mock-fixed", false).await;
    let (s, v) = call(&r, "DELETE", "/api/models/mock-cloned/files", Value::Null).await;
    assert_eq!((s, error_code(&v)), (StatusCode::CONFLICT, "conflict"));
}

#[cfg(unix)]
mod safety {
    use super::*;
    use std::os::unix::fs::symlink;

    fn outside(r: &Rig) -> PathBuf {
        let o = r.dir.path().join("outside");
        std::fs::create_dir_all(&o).unwrap();
        std::fs::write(o.join("keep.txt"), "x").unwrap();
        o
    }

    #[tokio::test]
    async fn a_path_outside_the_models_dir_is_refused_and_nothing_is_deleted() {
        let dir = std::env::temp_dir().join(format!("st-out-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (own, out) = (dir.clone(), dir.clone());
        let r = rig(move |m| vec![m.join("weights"), out.clone()]).await;
        std::fs::create_dir_all(r.models().join("weights")).unwrap();
        let (s, v) = call(&r, "DELETE", "/api/models/mock-cloned/files", Value::Null).await;
        assert_eq!((s, error_code(&v)), (StatusCode::CONFLICT, "conflict"));
        assert!(own.exists(), "outside dir kept");
        assert!(
            r.models().join("weights").exists(),
            "nothing deleted when one path is refused"
        );
        std::fs::remove_dir_all(own).unwrap();
    }

    #[tokio::test]
    async fn a_symlink_to_outside_is_removed_itself_not_followed() {
        let r = rig(|m| vec![m.join("link")]).await;
        let o = outside(&r);
        symlink(&o, r.models().join("link")).unwrap();
        let (s, _) = call(&r, "DELETE", "/api/models/mock-cloned/files", Value::Null).await;
        assert_eq!(s, StatusCode::OK);
        assert!(std::fs::symlink_metadata(r.models().join("link")).is_err());
        assert!(o.join("keep.txt").exists());
    }

    #[tokio::test]
    async fn a_path_through_a_symlinked_directory_is_refused() {
        let r = rig(|m| vec![m.join("link/keep.txt")]).await;
        let o = outside(&r);
        symlink(&o, r.models().join("link")).unwrap();
        let (s, _) = call(&r, "DELETE", "/api/models/mock-cloned/files", Value::Null).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert!(o.join("keep.txt").exists());
    }

    #[tokio::test]
    async fn the_models_dir_itself_is_never_deleted() {
        let r = rig(|m| vec![m.to_path_buf()]).await;
        let (s, _) = call(&r, "DELETE", "/api/models/mock-cloned/files", Value::Null).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert!(r.models().exists());
    }
}

#[tokio::test]
async fn creating_a_job_with_a_disabled_engines_voice_says_engine_disabled() {
    let r = rig(|_| vec![]).await;
    toggle(&r, "mock-cloned", false).await;
    let job = json!({"text": "Hello there.", "voice": "anna-1", "lang": "en"});
    let (s, v) = call(&r, "POST", "/api/jobs", job).await;
    assert_eq!(
        (s, error_code(&v)),
        (StatusCode::BAD_REQUEST, "engine_disabled")
    );
    let job = json!({"text": "Hello there.", "voice": "nobody", "lang": "en"});
    let (s, v) = call(&r, "POST", "/api/jobs", job).await;
    assert_eq!(
        (s, error_code(&v)),
        (StatusCode::BAD_REQUEST, "invalid_request")
    );
}

fn tts(r: &Rig, voice: &str) -> tokio::task::JoinHandle<(StatusCode, Value)> {
    let (app, body) = (
        r.app.clone(),
        json!({"text": "hello", "voice": voice, "lang": "en"}),
    );
    tokio::spawn(async move { send(app, "POST", "/v1/tts", body).await })
}

#[tokio::test]
async fn removing_files_waits_for_the_running_job_and_fails_the_queued_one() {
    let r = rig_with(|m| vec![m.join("weights")], Duration::from_millis(200)).await;
    std::fs::create_dir_all(r.models().join("weights")).unwrap();
    std::fs::write(r.models().join("weights/a.bin"), vec![0u8; 100]).unwrap();
    let a = tts(&r, "anna-1");
    tokio::time::sleep(Duration::from_millis(30)).await;
    let b = tts(&r, "anna-1");
    tokio::time::sleep(Duration::from_millis(30)).await;
    let (s, m) = call(&r, "DELETE", "/api/models/mock-cloned/files", Value::Null).await;
    assert_eq!((s, m["state"].as_str()), (StatusCode::OK, Some("disabled")));
    assert!(!r.models().join("weights").exists());
    assert_eq!(
        a.await.unwrap().0,
        StatusCode::OK,
        "the running job finished"
    );
    let (sb, vb) = b.await.unwrap();
    assert_eq!(
        (sb, error_code(&vb)),
        (StatusCode::BAD_REQUEST, "engine_disabled")
    );
    let state =
        r.st.engines
            .by_name("mock-cloned")
            .unwrap()
            .model_info()
            .state;
    assert_eq!(state, "unloaded", "nothing reloaded the engine");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_engines_turned_off_at_once_leave_one_on() {
    for _ in 0..100 {
        let r = rig(|_| vec![]).await;
        toggle(&r, "mock", false).await;
        let off = |name: &'static str| {
            let app = r.app.clone();
            tokio::spawn(async move {
                let uri = format!("/api/models/{name}");
                send(app, "PATCH", &uri, json!({"enabled": false})).await.0
            })
        };
        let (a, b) = (off("mock-cloned"), off("mock-fixed"));
        let mut codes = [a.await.unwrap(), b.await.unwrap()];
        codes.sort();
        assert_eq!(codes, [StatusCode::OK, StatusCode::CONFLICT]);
        assert_eq!(r.st.engines.enabled().count(), 1);
    }
}

#[tokio::test]
async fn with_the_default_engine_off_v1_requests_use_the_effective_default_voice() {
    let r = rig(|_| vec![]).await;
    toggle(&r, "mock-fixed", false).await;
    assert_eq!(toggle(&r, "mock", false).await.0, StatusCode::OK);
    let (s, v) = call(&r, "POST", "/v1/tts", json!({"text": "Hi.", "lang": "en"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let speech = json!({"input": "Hi.", "voice": "alloy"});
    let (s, v) = call(&r, "POST", "/v1/audio/speech", speech).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn an_unknown_voice_is_unknown_not_engine_disabled_when_the_default_is_off() {
    let r = rig(|_| vec![]).await;
    toggle(&r, "mock", false).await;
    let body = json!({"text": "Hi.", "voice": "nobody", "lang": "en"});
    let (s, v) = call(&r, "POST", "/v1/tts", body).await;
    assert_eq!(
        (s, error_code(&v)),
        (StatusCode::BAD_REQUEST, "unknown_voice")
    );
}

#[tokio::test]
async fn cloning_without_an_engine_says_engine_disabled_when_the_cloner_is_off() {
    let r = rig(|_| vec![]).await;
    toggle(&r, "mock-cloned", false).await;
    let b = "XB";
    let body =
        format!("--{b}\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\nx\r\n--{b}--\r\n");
    let req = Request::builder()
        .method("POST")
        .uri("/api/voices")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={b}"),
        )
        .body(Body::from(body))
        .unwrap();
    let res = r.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let v: Value =
        serde_json::from_slice(&to_bytes(res.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(error_code(&v), "engine_disabled");
}

#[tokio::test]
async fn removing_files_succeeds_when_the_models_dir_is_gone() {
    let r = rig(|m| vec![m.join("weights")]).await;
    std::fs::remove_dir_all(r.models()).unwrap();
    let (s, m) = call(&r, "DELETE", "/api/models/mock-cloned/files", Value::Null).await;
    assert_eq!((s, m["state"].as_str()), (StatusCode::OK, Some("disabled")));
}

#[tokio::test]
async fn resuming_or_editing_a_job_of_a_turned_off_engine_says_engine_disabled() {
    let r = rig_with(|_| vec![], Duration::from_millis(100)).await;
    let job = json!({"text": "Hello there.", "voice": "anna-1", "lang": "en"});
    let (s, v) = call(&r, "POST", "/api/jobs", job).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let (s, v) = call(&r, "POST", &format!("/api/jobs/{id}/pause"), Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    toggle(&r, "mock-cloned", false).await;
    for (method, uri, body) in [
        ("POST", format!("/api/jobs/{id}/resume"), json!({})),
        ("POST", format!("/api/jobs/{id}/chunks/0/skip"), Value::Null),
        (
            "PATCH",
            format!("/api/jobs/{id}/chunks/0"),
            json!({"text": "New."}),
        ),
    ] {
        let (s, v) = call(&r, method, &uri, body).await;
        assert_eq!(
            (s, error_code(&v)),
            (StatusCode::BAD_REQUEST, "engine_disabled"),
            "{uri}"
        );
    }
}

// ---- s1: a document resting between chunks ----
async fn doc_in_rest(r: &Rig) -> String {
    let s = "This is a fairly long sentence that keeps going so the chunker has to split it here. ";
    let text: String = s.repeat(40);
    let job = json!({"text": text, "voice": "anna-1", "lang": "en", "throttle_ms": 20000});
    let (st, v) = call(r, "POST", "/api/jobs", job).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let t = Instant::now();
    loop {
        let (_, v) = call(r, "GET", &format!("/api/jobs/{id}"), Value::Null).await;
        if v["done_chunks"].as_i64().unwrap_or(0) >= 1 {
            assert!(v["total_chunks"].as_i64().unwrap() > 1, "{v}");
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "{v}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    id
}

fn raw_state(r: &Rig) -> &'static str {
    r.st.engines
        .by_name("mock-cloned")
        .unwrap()
        .model_info()
        .state
}

#[tokio::test]
async fn turning_off_during_a_document_rest_unloads() {
    let r = rig(|m| vec![m.join("weights")]).await;
    doc_in_rest(&r).await;
    assert_eq!(raw_state(&r), "ready");
    assert_eq!(toggle(&r, "mock-cloned", false).await.0, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        raw_state(&r),
        "unloaded",
        "model still loaded after turning off"
    );
}

#[tokio::test]
async fn removing_files_during_a_document_rest_works() {
    let r = rig(|m| vec![m.join("weights")]).await;
    std::fs::create_dir_all(r.models().join("weights")).unwrap();
    doc_in_rest(&r).await;
    let t = Instant::now();
    let (s, v) = call(&r, "DELETE", "/api/models/mock-cloned/files", Value::Null).await;
    assert!(
        t.elapsed() < Duration::from_secs(4),
        "slow: {:?}",
        t.elapsed()
    );
    assert_eq!(s, StatusCode::OK, "{v}");
}

/// s1: the job pauses with the switch-off message instead of retrying.
#[tokio::test]
async fn a_document_resting_when_its_engine_is_turned_off_pauses() {
    let r = rig(|m| vec![m.join("weights")]).await;
    let id = doc_in_rest(&r).await;
    toggle(&r, "mock-cloned", false).await;
    let t = Instant::now();
    loop {
        let (_, v) = call(&r, "GET", &format!("/api/jobs/{id}"), Value::Null).await;
        if v["status"] == "paused_error" {
            assert!(
                v["error_message"].as_str().unwrap().contains("Cloner"),
                "{v}"
            );
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(4), "{v}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// s6: while a download/load winds down after Off the entry reports the real state.
#[tokio::test]
async fn a_turned_off_engine_that_is_still_busy_reports_its_real_state() {
    let r = rig(|m| vec![m.join("weights")]).await;
    doc_in_rest(&r).await;
    toggle(&r, "mock-cloned", false).await;
    let (_, v) = call(&r, "GET", "/api/models", Value::Null).await;
    let m = v
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["engine"] == "mock-cloned")
        .unwrap();
    assert_eq!(m["enabled"], false);
    assert_ne!(m["state"], "error");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let (_, v) = call(&r, "GET", "/api/models", Value::Null).await;
    let m = v
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["engine"] == "mock-cloned")
        .unwrap();
    assert_eq!(m["state"], "disabled");
}

/// s-nit: `/api/config` languages come from an enabled engine, not the (turned-off) default.
#[tokio::test]
async fn config_languages_follow_the_enabled_engines() {
    let r = rig(|_| vec![]).await;
    toggle(&r, "mock", false).await;
    toggle(&r, "mock-cloned", false).await;
    let (_, v) = call(&r, "GET", "/api/config", Value::Null).await;
    assert!(v["langs"].as_array().unwrap().contains(&json!("xx")), "{v}");
}

// ---- c21: re-coding, default voice label, engine-off errors ----
fn stale_voice(r: &Rig) {
    let meta = Voice {
        id: "stale-1".into(),
        name: "Stale".into(),
        language: "en".into(),
        ref_text: "Hi".into(),
        notes: String::new(),
        created: "2026-01-01T00:00:00Z".into(),
        engine: "mock-cloned".into(),
    };
    r.st.cloned[0]
        .create(meta, b"RIFF", vec![0.1; 100], vec![])
        .unwrap();
}

async fn recoded(r: &Rig) -> bool {
    let e = r.st.engines.by_name("mock-cloned").unwrap();
    for _ in 0..400 {
        let v = e.voices().get("stale-1");
        if v.and_then(|v| v.downcast::<tonic_studio::voices::ClonedVoice>().ok())
            .is_some_and(|v| !v.codes.is_empty())
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    false
}

#[tokio::test]
async fn a_stale_voice_is_recoded() {
    let r = rig(|_| vec![]).await;
    stale_voice(&r);
    assert!(recoded(&r).await);
}

/// s1: a lookup while the engine is off must not use up the one re-code.
#[tokio::test]
async fn a_stale_voice_touched_while_off_is_recoded_after_turn_on() {
    let r = rig(|_| vec![]).await;
    toggle(&r, "mock-cloned", false).await;
    stale_voice(&r);
    let body = json!({"default_voice": "stale-1"});
    let (s, v) = call(&r, "PATCH", "/api/settings", body).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    tokio::time::sleep(Duration::from_millis(50)).await;
    toggle(&r, "mock-cloned", true).await;
    let body = json!({"text": "Hi.", "voice": "stale-1", "lang": "en"});
    let (s, v) = call(&r, "POST", "/v1/tts", body).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(recoded(&r).await, "never re-coded after turn-on");
}

/// s3: the stored default's label and engine, found while its engine is off.
#[tokio::test]
async fn settings_name_the_stored_default_voice_and_its_engine() {
    let r = rig(|_| vec![]).await;
    let (_, s) = call(&r, "GET", "/api/settings", Value::Null).await;
    assert!(s.get("default_voice_label").is_none() && s.get("default_voice_engine").is_none());
    let (_, s) = call(
        &r,
        "PATCH",
        "/api/settings",
        json!({"default_voice": "anna-1"}),
    )
    .await;
    assert_eq!(
        (&s["default_voice_label"], &s["default_voice_engine"]),
        (&json!("Anna Display"), &json!("Cloner"))
    );
    toggle(&r, "mock-cloned", false).await;
    let (_, s) = call(&r, "GET", "/api/settings", Value::Null).await;
    assert_eq!(
        (&s["default_voice_label"], &s["default_voice_engine"]),
        (&json!("Anna Display"), &json!("Cloner"))
    );
    let (_, s) = call(
        &r,
        "PATCH",
        "/api/settings",
        json!({"default_voice": "xx-female"}),
    )
    .await;
    assert_eq!(
        (&s["default_voice_label"], &s["default_voice_engine"]),
        (&json!("Xx / female"), &json!("Mock"))
    );
    let (_, s) = call(&r, "PATCH", "/api/settings", json!({"default_voice": ""})).await;
    assert!(s.get("default_voice_label").is_none() && s.get("default_voice_engine").is_none());
}

/// s-nit: style import with Supertonic off is `engine_disabled`, not 501.
#[tokio::test]
async fn importing_a_style_with_the_styles_engine_off_says_engine_disabled() {
    let r = rig(|_| vec![]).await;
    toggle(&r, "mock", false).await;
    let style = json!({"name": "Mine", "style_ttl": {"dims": [1, 1, 1], "data": [[[0.5]]]},
        "style_dp": {"dims": [1, 1, 1], "data": [[[0.5]]]}});
    let (s, v) = call(&r, "POST", "/v1/styles/import", style).await;
    assert_eq!(
        (s, error_code(&v)),
        (StatusCode::BAD_REQUEST, "engine_disabled")
    );
}

/// s-nit: a voice of a turned-off engine is `engine_disabled` even with a language it lacks.
#[tokio::test]
async fn engine_off_is_reported_before_the_language() {
    let r = rig(|_| vec![]).await;
    toggle(&r, "mock-fixed", false).await;
    let body = json!({"text": "Hi.", "voice": "xx-female", "lang": "zz"});
    let (s, v) = call(&r, "POST", "/v1/tts", body).await;
    assert_eq!(
        (s, error_code(&v)),
        (StatusCode::BAD_REQUEST, "engine_disabled")
    );
}
