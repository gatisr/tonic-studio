//! Two cloning engines (a Cloned and a Builtin one with `clones`): one store each, routing,
//! `engine` form field, storage folders and restart.
mod common;

use std::sync::{Arc, Mutex};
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
use tonic_studio::voices::store::ClonedStore;
use tonic_studio::voices::{FixedAndCloned, FixedVoices};

const BOUNDARY: &str = "XBOUNDARYX";

struct Rig {
    app: Router,
    fixed_log: Arc<Mutex<Vec<String>>>,
    cloned_log: Arc<Mutex<Vec<String>>>,
}

/// Wired like `serve_with`: `voices/` for the Cloned engine, `voices-mock-fixed/` for the other.
async fn rig(dir: &std::path::Path) -> Rig {
    let config = Arc::new(Config {
        models_dir: dir.join("models"),
        data_dir: dir.join("data"),
        default_lang: "en".into(),
        default_steps: 2,
        ..Config::from_env()
    });
    let mut cloned_spec = mock_spec(VoiceKind::Cloned);
    cloned_spec.name = "mock-cloned";
    let mut fixed_spec = mock_spec(VoiceKind::Builtin);
    fixed_spec.name = "mock-fixed";
    fixed_spec.clones = true;
    let styles = mock_styles();
    let (s1, s2) = (
        ClonedStore::load(config.data_dir.join("voices"), "mock-cloned"),
        ClonedStore::load(config.data_dir.join("voices-mock-fixed"), "mock-fixed"),
    );
    let fixed = FixedVoices(fixed_spec.fixed_voices.clone());
    let a = mock_engine(mock_spec(VoiceKind::Styles), styles.clone(), Duration::ZERO).0;
    let (b, (cloned_log, _)) = mock_engine(cloned_spec, Arc::new(s1.clone()), Duration::ZERO);
    let both = Arc::new(FixedAndCloned(fixed, s2.clone()));
    let (c, (fixed_log, _)) = mock_engine(fixed_spec, both, Duration::ZERO);
    s1.attach(b.clone());
    s2.attach(c.clone());
    let engines = Engines::new(vec![a, b, c]).unwrap();
    let jobs = JobManager::new(
        Db::open_in_memory().unwrap(),
        engines.clone(),
        config.clone(),
    );
    let st = AppState {
        config,
        styles,
        cloned: vec![s1, s2],
        engines,
        jobs,
        shutdown: Default::default(),
        activity: Default::default(),
        started: Instant::now(),
    };
    while (st.engines.iter()).any(|s| s.status() == EngineStatus::Loading) {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    Rig {
        app: router(st),
        fixed_log,
        cloned_log,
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

fn wav() -> Vec<u8> {
    wav_of(72_000)
}

fn wav_of(samples: u32) -> Vec<u8> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 24_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut out = std::io::Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(&mut out, spec).unwrap();
    for i in 0..samples {
        w.write_sample(((i % 100) as i16) * 100).unwrap();
    }
    w.finalize().unwrap();
    out.into_inner()
}

fn create_req(name: &str, engine: Option<&str>) -> Request<Body> {
    create_req_text(name, engine, "Hello.")
}

fn create_req_text(name: &str, engine: Option<&str>, text: &str) -> Request<Body> {
    let mut fields = vec![("name", name), ("language", "en"), ("ref_text", text)];
    fields.extend(engine.map(|e| ("engine", e)));
    multipart("POST", "/api/voices", &fields, wav())
}

fn multipart(method: &str, uri: &str, fields: &[(&str, &str)], audio: Vec<u8>) -> Request<Body> {
    let mut body = Vec::new();
    for (k, v) in fields {
        body.extend(
            format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n")
                .into_bytes(),
        );
    }
    body.extend(format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"audio\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\n").into_bytes());
    body.extend(audio);
    body.extend(format!("\r\n--{BOUNDARY}--\r\n").into_bytes());
    Request::builder()
        .method(method)
        .uri(uri)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .unwrap()
}

async fn make(app: &Router, name: &str, engine: Option<&str>) -> String {
    let (s, v) = send(app, create_req(name, engine)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    v["id"].as_str().unwrap().into()
}

#[tokio::test]
async fn two_cloning_engines() {
    let dir = common::TempDir::new("st-multi-clone");
    let r = rig(dir.path()).await;
    let a = make(&r.app, "Anna", None).await; // default: first cloning engine
    let b = make(&r.app, "Bruno", Some("mock-fixed")).await;
    let data = dir.path().join("data");
    assert!(data.join("voices").join(&a).join("voice.json").exists());
    assert!(
        data.join("voices-mock-fixed")
            .join(&b)
            .join("voice.json")
            .exists()
    );

    let (_, list) = send(&r.app, json_req("GET", "/api/voices", json!(null))).await;
    let engines: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|v| (v["id"].as_str().unwrap(), v["engine"].as_str().unwrap()))
        .collect();
    assert_eq!(
        engines,
        [(a.as_str(), "mock-cloned"), (b.as_str(), "mock-fixed")]
    );

    let (_, styles) = send(&r.app, json_req("GET", "/v1/styles", json!(null))).await;
    assert!(
        styles["styles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == b.as_str()
                && s["engine"] == "mock-fixed"
                && s["kind"] == "cloned")
    );
    let (_, engines) = send(&r.app, json_req("GET", "/api/engines", json!(null))).await;
    let cloning: Vec<_> = engines
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["cloning"].clone())
        .collect();
    assert_eq!(cloning, [false, true, true]);

    for (voice, text) in [
        (a.as_str(), "To Anna."),
        (b.as_str(), "To Bruno."),
        ("xx-male", "To fixed."),
    ] {
        let body = json!({"text": text, "voice": voice, "lang": "en"});
        let (s, _) = send(&r.app, json_req("POST", "/v1/tts", body)).await;
        assert_eq!(s, StatusCode::OK);
    }
    assert_eq!(*r.cloned_log.lock().unwrap(), ["To Anna."]);
    assert_eq!(*r.fixed_log.lock().unwrap(), ["To Bruno.", "To fixed."]);

    // A name taken by a voice of any other engine, or by the engine's own fixed voices, is 409.
    for engine in [None, Some("mock-fixed")] {
        let (s, _) = send(&r.app, create_req("xx-male", engine)).await;
        assert_eq!(s, StatusCode::CONFLICT, "{engine:?}");
    }
    let (s, _) = send(&r.app, create_req("Zed", Some("mock"))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = send(&r.app, create_req("Zed", Some("nope"))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // By-id endpoints find the right store.
    let uri = format!("/api/voices/{b}");
    let (s, v) = send(&r.app, json_req("PATCH", &uri, json!({"notes": "n"}))).await;
    assert_eq!((s, &v["engine"]), (StatusCode::OK, &json!("mock-fixed")));
    let (s, _) = send(&r.app, json_req("PATCH", &uri, json!({"language": "xx"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = send(
        &r.app,
        json_req("GET", &format!("{uri}/audio"), json!(null)),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    // Restart: a new state over the same data dir keeps both.
    drop(r);
    let r2 = rig(dir.path()).await;
    let (_, list) = send(&r2.app, json_req("GET", "/api/voices", json!(null))).await;
    assert_eq!(list.as_array().unwrap().len(), 2);

    let (s, _) = send(&r2.app, json_req("DELETE", &uri, json!(null))).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(!data.join("voices-mock-fixed").join(&b).exists());
    assert!(data.join("voices").join(&a).exists());
    let (s, _) = send(&r2.app, json_req("GET", &uri, json!(null))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// `clone_needs_text`: required for the engine that reads it, optional (empty is fine) otherwise.
#[tokio::test]
async fn ref_text_is_required_only_when_the_engine_reads_it() {
    let dir = common::TempDir::new("st-multi-text");
    let r = rig(dir.path()).await;
    let (s, _) = send(&r.app, create_req_text("A", Some("mock-cloned"), " ")).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, v) = send(&r.app, create_req_text("B", Some("mock-fixed"), "")).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["ref_text"], "");
    let uri = format!("/api/voices/{}", v["id"].as_str().unwrap());
    let (s, _) = send(&r.app, json_req("PATCH", &uri, json!({"ref_text": ""}))).await;
    assert_eq!(s, StatusCode::OK);
    let (s, c) = send(&r.app, create_req("C", Some("mock-cloned"))).await;
    assert_eq!(s, StatusCode::CREATED);
    let uri = format!("/api/voices/{}", c["id"].as_str().unwrap());
    let (s, _) = send(&r.app, json_req("PATCH", &uri, json!({"ref_text": ""}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (_, es) = send(
        &r.app,
        Request::get("/api/engines").body(Body::empty()).unwrap(),
    )
    .await;
    let needs: Vec<_> = es
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["clone_needs_text"].clone())
        .collect();
    assert_eq!(needs, [json!(false), json!(true), json!(false)]);
}

/// Each engine declares its reference window in `/api/engines`; a recording shorter than the
/// engine's minimum is 400 on create and on audio replacement (2.5 s: fine for 2 s, not for 3 s).
#[tokio::test]
async fn clone_secs_is_exposed_and_the_minimum_is_enforced() {
    let dir = common::TempDir::new("st-multi-secs");
    let r = rig(dir.path()).await;
    let (_, es) = send(
        &r.app,
        Request::get("/api/engines").body(Body::empty()).unwrap(),
    )
    .await;
    let secs: Vec<_> = es
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["clone_secs"].clone())
        .collect();
    let (default, fixed) = (json!({"min": 2, "max": 30}), json!({"min": 3, "max": 20}));
    assert_eq!(secs, [default.clone(), default, fixed]);

    let short = || wav_of(60_000);
    let fields = |n| {
        vec![
            ("name", n),
            ("language", "en"),
            ("ref_text", "x"),
            ("engine", "mock-fixed"),
        ]
    };
    let (s, v) = send(
        &r.app,
        multipart("POST", "/api/voices", &fields("Short"), short()),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v.to_string().contains("at least 3 seconds"), "{v}");
    let ok = make(&r.app, "Long", Some("mock-fixed")).await;
    let uri = format!("/api/voices/{ok}/audio");
    let (s, _) = send(&r.app, multipart("PUT", &uri, &[], short())).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = send(&r.app, multipart("PUT", &uri, &[], wav())).await;
    assert_eq!(s, StatusCode::OK);
    let f = [("name", "Mid"), ("language", "en"), ("ref_text", "x")];
    let (s, v) = send(&r.app, multipart("POST", "/api/voices", &f, short())).await;
    assert_eq!(s, StatusCode::CREATED, "{v}"); // the default engine takes 2.5 s
}

/// A cloned voice cannot be renamed to a fixed voice of its own engine (create says 409 too).
#[tokio::test]
async fn rename_to_an_own_fixed_voice_is_409() {
    let dir = common::TempDir::new("st-multi-rename");
    let r = rig(dir.path()).await;
    let id = make(&r.app, "Bruno", Some("mock-fixed")).await;
    let uri = format!("/api/voices/{id}");
    let (s, _) = send(&r.app, json_req("PATCH", &uri, json!({"name": "xx-male"}))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = send(&r.app, json_req("PATCH", &uri, json!({"name": "Bruno2"}))).await;
    assert_eq!(s, StatusCode::OK);
}
