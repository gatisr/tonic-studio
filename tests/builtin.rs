//! An engine with its own fixed voices (`VoiceKind::Builtin`) next to a Styles and a Cloned one.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod common;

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
use tonic_studio::mock::{mock_cloned, mock_engine, mock_spec, mock_styles};
use tonic_studio::scheduler::EngineStatus;
use tonic_studio::voices::store::ClonedStore;
use tonic_studio::voices::{FixedVoices, VoiceLookup};

const BOUNDARY: &str = "XBOUNDARYX";

struct Rig {
    app: Router,
    styles: Arc<tonic_studio::styles::StyleStore>,
    fixed_log: Arc<Mutex<Vec<String>>>,
    _dir: common::TempDir,
}

async fn rig() -> Rig {
    let dir = common::TempDir::new("st-builtin");
    let config = Arc::new(Config {
        host: "127.0.0.1".into(),
        port: 0,
        models_dir: dir.path().join("models"),
        model_url: None,
        data_dir: dir.path().join("data"),
        output_dir: dir.path().join("output"),
        default_lang: "en".into(),
        default_voice: "M3".into(),
        default_steps: 2,
        default_speed: 1.0,
        ort_threads: 1,
        default_throttle_ms: 0,
        chunk_timeout_secs: 5,
        keep_chunk_files: false,
        auto_resume_jobs: false,
        allowed_hosts: vec![],
    });
    let styles = mock_styles();
    let mut cloned_spec = mock_spec(VoiceKind::Cloned);
    cloned_spec.name = "mock-cloned";
    let store = ClonedStore::load(config.data_dir.join("voices"), "mock-cloned");
    let mut fixed_spec = mock_spec(VoiceKind::Builtin);
    fixed_spec.name = "mock-fixed";
    let fixed = Arc::new(FixedVoices(fixed_spec.fixed_voices.clone()));
    let (a, _) = mock_engine(mock_spec(VoiceKind::Styles), styles.clone(), Duration::ZERO);
    let (b, _) = mock_engine(cloned_spec, Arc::new(store.clone()), Duration::ZERO);
    let (c, (fixed_log, _)) = mock_engine(fixed_spec, fixed, Duration::ZERO);
    let engines = Engines::new(vec![a, b, c]).unwrap();
    let jobs = JobManager::new(
        Db::open_in_memory().unwrap(),
        engines.clone(),
        config.clone(),
    );
    let st = AppState {
        config,
        styles: styles.clone(),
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
    let app = router(st);
    Rig {
        app,
        styles,
        fixed_log,
        _dir: dir,
    }
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let b = to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

fn json_req(method: &str, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn form(fields: &[(&str, &str)]) -> Request<Body> {
    let mut body = String::new();
    for (k, v) in fields {
        body +=
            &format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n");
    }
    body += &format!("--{BOUNDARY}--\r\n");
    Request::builder()
        .method("POST")
        .uri("/api/voices")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .unwrap()
}

fn style_json(name: &str) -> Value {
    json!({"name": name, "style_ttl": {"dims": [1, 1, 1], "data": [[[0.5]]]},
           "style_dp": {"dims": [1, 1, 1], "data": [0.5]}})
}

#[test]
fn fixed_voices_lookup() {
    let f = FixedVoices(vec!["lv-male".into(), "lv-female".into()]);
    let v = f.get("lv-female").unwrap();
    assert_eq!(
        tonic_studio::voices::fixed_voice_of(&v).unwrap(),
        "lv-female"
    );
    assert!(f.get("lv-other").is_none());
    let list = f.list();
    let names: Vec<_> = list.iter().map(|v| v.0.as_str()).collect();
    assert_eq!(names, ["lv-female", "lv-male"]);
    assert!(
        list.iter()
            .all(|v| v.1 == tonic_studio::styles::StyleKind::Builtin && v.2.is_none())
    );
    let other: tonic_studio::engine::VoiceData = Arc::new(1u8);
    assert!(tonic_studio::voices::fixed_voice_of(&other).is_err());
}

#[tokio::test]
async fn tts_routes_to_the_builtin_engine_and_lists_voices() {
    let r = rig().await;
    let body = json!({"text": "Hello fixed.", "voice": "xx-male", "lang": "en"});
    let (s, _) = send(&r.app, json_req("POST", "/v1/tts", body)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(*r.fixed_log.lock().unwrap(), ["Hello fixed."]);
    let (_, v) = send(&r.app, json_req("GET", "/v1/styles", json!(null))).await;
    let e = v["styles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "xx-female")
        .unwrap();
    assert_eq!(
        (&e["engine"], &e["kind"], &e["path"]),
        (&json!("mock-fixed"), &json!("builtin"), &Value::Null)
    );
}

#[tokio::test]
async fn engines_report_voice_kind() {
    let r = rig().await;
    let (_, v) = send(&r.app, json_req("GET", "/api/engines", json!(null))).await;
    let kinds: Vec<_> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["voice_kind"].clone())
        .collect();
    assert_eq!(kinds, ["styles", "cloned", "builtin"]);
    assert_eq!(v[1]["cloning"], true);
    assert_eq!(v[2]["cloning"], false);
}

#[tokio::test]
async fn builtin_names_are_taken_for_create_rename_import_and_mix() {
    let r = rig().await;
    let (s, _) = send(
        &r.app,
        json_req("POST", "/v1/styles/import", style_json("xx-male")),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "import");
    let mix = json!({"name": "xx-male", "parts": [{"style": "M1", "weight": 1}, {"style": "F1", "weight": 1}]});
    let (s, _) = send(&r.app, json_req("POST", "/v1/styles/mix", mix)).await;
    assert_eq!(s, StatusCode::CONFLICT, "mix");
    // Both checks run before the voice or the audio is looked at.
    let patch = json_req("PATCH", "/api/voices/nobody", json!({"name": "xx-male"}));
    assert_eq!(send(&r.app, patch).await.0, StatusCode::CONFLICT, "rename");
    let create = form(&[("name", "xx-male"), ("language", "en"), ("ref_text", "Hi.")]);
    assert_eq!(send(&r.app, create).await.0, StatusCode::CONFLICT, "create");
}

#[tokio::test]
async fn deleting_a_builtin_voice_is_400() {
    let r = rig().await;
    let (s, v) = send(
        &r.app,
        json_req("DELETE", "/api/voices/xx-male", json!(null)),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(
        v["error"]["message"],
        "built-in voice 'xx-male' can't be deleted"
    );
}

/// A custom style that already shadows a builtin voice of another engine can be replaced.
#[tokio::test]
async fn overwrite_of_a_custom_style_shadowing_a_builtin_voice() {
    use tonic_studio::styles::{StyleEntry, StyleKind};
    let r = rig().await;
    let m1 = r.styles.entries.read().unwrap().get("M1").unwrap().clone();
    let custom = StyleEntry {
        kind: StyleKind::Custom,
        ..m1
    };
    r.styles
        .entries
        .write()
        .unwrap()
        .insert("xx-male".into(), custom);
    let import = |q| {
        json_req(
            "POST",
            &format!("/v1/styles/import{q}"),
            style_json("xx-male"),
        )
    };
    let (s, v) = send(&r.app, import("")).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}"); // exists, no overwrite
    assert_eq!(
        send(&r.app, import("?overwrite=true")).await.0,
        StatusCode::OK
    );
    let mix = json!({"name": "xx-male", "overwrite": true,
        "parts": [{"style": "M1", "weight": 1}, {"style": "F1", "weight": 1}]});
    let (s, v) = send(&r.app, json_req("POST", "/v1/styles/mix", mix)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn default_voice_may_be_builtin() {
    let r = rig().await;
    let (s, v) = send(
        &r.app,
        json_req(
            "PATCH",
            "/api/settings",
            json!({"default_voice": "xx-female"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, _) = send(
        &r.app,
        json_req("POST", "/v1/tts", json!({"text": "No voice."})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(*r.fixed_log.lock().unwrap(), ["No voice."]);
}

#[tokio::test]
async fn startup_checks_for_builtin_engines() {
    let spec = |name: &'static str, voices: &[&str]| {
        let mut s = mock_spec(VoiceKind::Builtin);
        s.name = name;
        s.fixed_voices = voices.iter().map(|v| v.to_string()).collect();
        s
    };
    let one = |s| mock_engine(s, mock_cloned(&[]) as Arc<dyn VoiceLookup>, Duration::ZERO).0;
    let two = Engines::new(vec![one(spec("a", &["x"])), one(spec("b", &["y"]))]);
    assert!(two.is_err(), "two Builtin engines");
    assert!(
        Engines::new(vec![one(spec("a", &["M1"]))]).is_err(),
        "Supertonic name"
    );
    assert!(
        Engines::new(vec![one(spec("a", &["x", "x"]))]).is_err(),
        "duplicate"
    );
    assert!(Engines::new(vec![one(spec("a", &["x"]))]).is_ok());
}
