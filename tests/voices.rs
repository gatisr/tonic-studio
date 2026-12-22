//! Cloned-voice API (`/api/voices`) on the mock backend with a real `ClonedStore`.
mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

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
use tonic_studio::engine_spec::VoiceKind;
use tonic_studio::engines::Engines;
use tonic_studio::mock::{MockBackend, mock_spec, mock_styles};
use tonic_studio::scheduler::EngineStatus;
use tonic_studio::voices::VoiceLookup;
use tonic_studio::voices::store::ClonedStore;

const BOUNDARY: &str = "XBOUNDARYX";

fn config(dir: &Path) -> Config {
    Config {
        host: "127.0.0.1".into(),
        port: 0,
        models_dir: dir.join("models"),
        model_url: None,
        data_dir: dir.join("data"),
        output_dir: dir.join("output"),
        default_lang: "lv".into(),
        default_voice: "M3".into(),
        default_steps: 2,
        default_speed: 1.0,
        ort_threads: 1,
        default_throttle_ms: 0,
        chunk_timeout_secs: 5,
        keep_chunk_files: false,
        auto_resume_jobs: false,
        allowed_hosts: vec![],
    }
}

async fn app_in(dir: &Path, kind: VoiceKind) -> (AppState, Router) {
    app_with(dir, kind, false).await
}

/// `with_styles`: a second, Styles engine next to the cloning one (its style names are taken).
async fn app_with(dir: &Path, kind: VoiceKind, with_styles: bool) -> (AppState, Router) {
    app_voice(dir, kind, with_styles, "M3").await
}

/// `default_voice`: the server's `DEFAULT_VOICE`.
async fn app_voice(
    dir: &Path,
    kind: VoiceKind,
    with_styles: bool,
    default_voice: &str,
) -> (AppState, Router) {
    let backend = Box::new(MockBackend::new(Duration::ZERO).0);
    app_backend(dir, kind, with_styles, default_voice, backend).await
}

async fn app_backend(
    dir: &Path,
    kind: VoiceKind,
    with_styles: bool,
    default_voice: &str,
    backend: Box<dyn SynthBackend>,
) -> (AppState, Router) {
    let mut config = config(dir);
    config.default_voice = default_voice.into();
    let config = Arc::new(config);
    let styles = mock_styles();
    let cloned = (kind == VoiceKind::Cloned)
        .then(|| ClonedStore::load(config.data_dir.join("voices"), "mock"));
    let voices: Arc<dyn VoiceLookup> = match &cloned {
        Some(c) => Arc::new(c.clone()),
        None => styles.clone(),
    };
    let scheduler =
        tonic_studio::mock::spawn_once(Arc::new(mock_spec(kind)), voices, move || Ok(backend));
    if let Some(c) = &cloned {
        c.attach(scheduler.clone());
    }
    let mut all = vec![scheduler];
    if with_styles {
        let mut spec = mock_spec(VoiceKind::Styles);
        spec.name = "mock-styles";
        let b = MockBackend::new(Duration::ZERO).0;
        all.push(tonic_studio::mock::spawn_once(
            Arc::new(spec),
            styles.clone(),
            move || Ok(Box::new(b) as Box<dyn SynthBackend>),
        ));
    }
    let engines = Engines::new(all).unwrap();
    let jobs = JobManager::new(
        Db::open_in_memory().unwrap(),
        engines.clone(),
        config.clone(),
    );
    let st = AppState {
        config,
        styles,
        cloned: cloned.into_iter().collect(),
        engines,
        jobs,
        shutdown: Default::default(),
        activity: Default::default(),
        started: std::time::Instant::now(),
    };
    while st
        .engines
        .iter()
        .any(|s| s.status() == EngineStatus::Loading)
    {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let app = router(st.clone());
    (st, app)
}

fn tmp() -> common::TempDir {
    common::TempDir::new("st-voices")
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, Vec<u8>) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    (
        status,
        to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
}

fn json_of(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap()
}

fn wav(rate: u32, channels: u16, secs: u32) -> Vec<u8> {
    let spec = hound::WavSpec {
        channels,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut out = std::io::Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(&mut out, spec).unwrap();
    for i in 0..rate * secs * u32::from(channels) {
        w.write_sample(((i % 100) as i16) * 100).unwrap();
    }
    w.finalize().unwrap();
    out.into_inner()
}

fn form(method: &str, uri: &str, fields: &[(&str, &str)], audio: Option<&[u8]>) -> Request<Body> {
    let mut body = Vec::new();
    for (k, v) in fields {
        body.extend(
            format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n")
                .into_bytes(),
        );
    }
    if let Some(a) = audio {
        body.extend(format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"audio\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\n").into_bytes());
        body.extend(a);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{BOUNDARY}--\r\n").into_bytes());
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

const FIELDS: [(&str, &str); 3] = [
    ("name", "Anna Ķirsis"),
    ("language", "lv"),
    ("ref_text", "Labdien."),
];

fn plain(method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    let b = body.map_or(Body::empty(), |v| Body::from(v.to_string()));
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(b)
        .unwrap()
}

async fn create(app: &Router) -> Value {
    let (s, b) = send(
        app,
        form("POST", "/api/voices", &FIELDS, Some(&wav(24_000, 1, 3))),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    json_of(&b)
}

#[tokio::test]
async fn crud_round_trip() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Cloned).await;
    let v = create(&app).await;
    let id = v["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("anna-"), "{id}");
    assert_eq!(v["engine"], "mock");
    let folder = dir.path().join("data/voices").join(&id);
    for f in ["voice.json", "ref.wav", "codes.bin"] {
        assert!(folder.join(f).exists(), "{f}");
    }
    let (_, b) = send(&app, plain("GET", "/api/voices", None)).await;
    assert_eq!(json_of(&b).as_array().unwrap().len(), 1);
    let (s, b) = send(&app, plain("GET", &format!("/api/voices/{id}/audio"), None)).await;
    assert_eq!((s, b), (StatusCode::OK, wav(24_000, 1, 3)));
    let (s, b) = send(
        &app,
        plain(
            "PATCH",
            &format!("/api/voices/{id}"),
            Some(json!({"notes": "n", "name": " B "})),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        (json_of(&b)["name"].clone(), json_of(&b)["notes"].clone()),
        (json!("B"), json!("n"))
    );
    let (s, _) = send(
        &app,
        plain(
            "PATCH",
            &format!("/api/voices/{id}"),
            Some(json!({"language": "xx"})),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let put = form(
        "PUT",
        &format!("/api/voices/{id}/audio"),
        &[("ref_text", "Jauns.")],
        Some(&wav(24_000, 1, 5)),
    );
    let (s, b) = send(&app, put).await;
    assert_eq!(
        (s, json_of(&b)["ref_text"].clone()),
        (StatusCode::OK, json!("Jauns."))
    );
    let (s, _) = send(&app, plain("DELETE", &format!("/api/voices/{id}"), None)).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(!folder.exists());
    let (s, _) = send(&app, plain("GET", &format!("/api/voices/{id}"), None)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn bad_ids_are_rejected() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Cloned).await;
    for id in ["..", "%2E%2E%2Fetc", "A", "a%2Fb", "x".repeat(41).as_str()] {
        let (s, _) = send(&app, plain("GET", &format!("/api/voices/{id}"), None)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{id}");
        let (s, _) = send(&app, plain("DELETE", &format!("/api/voices/{id}"), None)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{id}");
    }
}

#[tokio::test]
async fn bad_uploads_are_rejected() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Cloned).await;
    let big = vec![0u8; 11 * 1024 * 1024];
    let (s, _) = send(&app, form("POST", "/api/voices", &FIELDS, Some(&big))).await;
    assert!(
        s == StatusCode::PAYLOAD_TOO_LARGE || s == StatusCode::BAD_REQUEST,
        "{s}"
    );
    for bad in [
        wav(44_100, 1, 3),
        wav(24_000, 2, 3),
        wav(24_000, 1, 1),
        b"nope".to_vec(),
    ] {
        let (s, _) = send(&app, form("POST", "/api/voices", &FIELDS, Some(&bad))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    let good = wav(24_000, 1, 3);
    for fields in [
        [("name", " "), ("language", "lv"), ("ref_text", "x")],
        [("name", "A"), ("language", "zz"), ("ref_text", "x")],
        [("name", "A"), ("language", "lv"), ("ref_text", " ")],
    ] {
        let (s, _) = send(&app, form("POST", "/api/voices", &fields, Some(&good))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    let (_, b) = send(&app, plain("GET", "/api/voices", None)).await;
    assert!(json_of(&b).as_array().unwrap().is_empty());
}

#[tokio::test]
async fn deleting_the_default_voice_clears_it() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Cloned).await;
    let id = create(&app).await["id"].as_str().unwrap().to_string();
    let (s, _) = send(
        &app,
        plain(
            "PATCH",
            "/api/settings",
            Some(json!({"default_voice": "nope"})),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, b) = send(
        &app,
        plain("PATCH", "/api/settings", Some(json!({"default_voice": id}))),
    )
    .await;
    assert_eq!(
        (s, json_of(&b)["default_voice"].clone()),
        (StatusCode::OK, json!(id))
    );
    let (_, b) = send(&app, plain("GET", "/api/config", None)).await;
    assert_eq!(json_of(&b)["default_voice"], id);
    send(&app, plain("DELETE", &format!("/api/voices/{id}"), None)).await;
    let (_, b) = send(&app, plain("GET", "/api/settings", None)).await;
    assert!(json_of(&b).get("default_voice").is_none());
}

#[tokio::test]
async fn styles_engine_cannot_clone() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Styles).await;
    let (s, b) = send(
        &app,
        form("POST", "/api/voices", &FIELDS, Some(&wav(24_000, 1, 3))),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_IMPLEMENTED);
    assert!(String::from_utf8_lossy(&b).contains("/v1/styles/import"));
    let (s, b) = send(&app, plain("GET", "/api/voices", None)).await;
    assert_eq!((s, json_of(&b)), (StatusCode::OK, json!([])));
}

#[tokio::test]
async fn missing_codes_are_recreated_lazily() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Cloned).await;
    let id = create(&app).await["id"].as_str().unwrap().to_string();
    let folder = dir.path().join("data/voices").join(&id);
    std::fs::remove_file(folder.join("codes.bin")).unwrap();
    // A fresh store over the same folder (restart): codes are missing, so `get` still answers.
    let store = ClonedStore::load(dir.path().join("data/voices"), "mock");
    let dir2 = tmp();
    let (st2, _) = app_in(dir2.path(), VoiceKind::Cloned).await;
    store.attach(st2.engines.default().clone());
    assert!(store.get(&id).is_some());
    for _ in 0..200 {
        if folder.join("codes.bin").exists()
            && std::fs::read_to_string(folder.join("voice.json"))
                .unwrap()
                .contains("\"mock\"")
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("codes were not re-created");
}

/// Backend that counts `clone_voice` calls; each takes `delay` and then fails or returns `b"old"`.
struct Coder {
    calls: Arc<std::sync::atomic::AtomicUsize>,
    delay: Duration,
    fail: bool,
}

impl SynthBackend for Coder {
    fn sample_rate(&self) -> u32 {
        24_000
    }
    fn synth(
        &mut self,
        _: &str,
        _: &str,
        _: &tonic_studio::engine::VoiceData,
        _: u32,
        _: f32,
        _: &tokio_util::sync::CancellationToken,
    ) -> Result<Vec<f32>, tonic_studio::engine::SynthError> {
        Ok(Vec::new())
    }
    fn clone_voice(&mut self, _: &[f32]) -> Result<Vec<u8>, tonic_studio::engine::SynthError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(self.delay);
        if self.fail {
            return Err(tonic_studio::engine::SynthError::Unsupported);
        }
        Ok(b"old".to_vec())
    }
}

/// A store over a folder holding one voice made by another engine, so every `get` finds it stale.
async fn stale_store(
    delay: Duration,
    fail: bool,
) -> (
    Arc<ClonedStore>,
    String,
    common::TempDir,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Cloned).await;
    let id = create(&app).await["id"].as_str().unwrap().to_string();
    let folder = dir.path().join("data/voices");
    let store = ClonedStore::load(folder.clone(), "other");
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let backend = Coder {
        calls: calls.clone(),
        delay,
        fail,
    };
    let sched = tonic_studio::mock::spawn_once(
        Arc::new(mock_spec(VoiceKind::Cloned)),
        Arc::new(store.clone()),
        move || Ok(Box::new(backend) as Box<dyn SynthBackend>),
    );
    store.attach(sched.clone());
    while sched.status() == EngineStatus::Loading {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    (store, id, dir, calls)
}

#[tokio::test]
async fn failed_recoding_is_not_retried_per_request() {
    let (store, id, _, calls) = stale_store(Duration::ZERO, true).await;
    for _ in 0..5 {
        assert!(store.get(&id).is_some());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn stale_recoding_does_not_overwrite_newer_codes() {
    let (store, id, dir, calls) = stale_store(Duration::from_millis(300), false).await;
    assert!(store.get(&id).is_some());
    while calls.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let audio = wav(24_000, 1, 3);
    let pcm = vec![0.1; 72_000];
    store
        .update(&id, |_| {}, Some((&audio, pcm, b"new".to_vec())))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        std::fs::read(dir.path().join("data/voices").join(&id).join("codes.bin")).unwrap(),
        b"new"
    );
}

fn set_bits(mut w: Vec<u8>, bits: u16) -> Vec<u8> {
    w[34..36].copy_from_slice(&bits.to_le_bytes());
    w
}

#[tokio::test]
async fn odd_sample_formats_are_rejected() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Cloned).await;
    let mut nan = std::io::Cursor::new(Vec::new());
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 24_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::new(&mut nan, spec).unwrap();
    for _ in 0..72_000 {
        w.write_sample(f32::NAN).unwrap();
    }
    w.finalize().unwrap();
    for bad in [
        set_bits(wav(24_000, 1, 3), 0),
        set_bits(wav(24_000, 1, 3), 65),
        set_bits(wav(24_000, 1, 3), 33),
        nan.into_inner(),
    ] {
        let (s, _) = send(&app, form("POST", "/api/voices", &FIELDS, Some(&bad))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn deleting_the_default_style_clears_it() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Styles).await;
    let style = json!({"name": "Mine",
        "style_ttl": {"dims": [1, 1, 1], "data": [[[0.5]]]},
        "style_dp": {"dims": [1, 1, 1], "data": [0.1]}});
    let (s, _) = send(&app, plain("POST", "/v1/styles/import", Some(style))).await;
    assert_eq!(s, StatusCode::OK);
    let set = json!({"default_voice": "Mine"});
    let (s, _) = send(&app, plain("PATCH", "/api/settings", Some(set))).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = send(&app, plain("DELETE", "/api/voices/Mine", None)).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, b) = send(&app, plain("GET", "/api/settings", None)).await;
    assert!(json_of(&b).get("default_voice").is_none());
}

#[tokio::test]
async fn batch_without_voice_uses_the_default_voice() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Cloned).await;
    create(&app).await;
    let req = json!({"items": [{"text": "One."}]});
    let r = Request::post("/v1/tts/batch")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(req.to_string()))
        .unwrap();
    let (s, b) = send(&app, r).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
}

#[tokio::test]
async fn cloned_engine_rejects_style_import() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Cloned).await;
    let (s, b) = send(
        &app,
        plain("POST", "/v1/styles/import", Some(json!({"name": "X"}))),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_IMPLEMENTED);
    assert!(String::from_utf8_lossy(&b).contains("/api/voices"));
}

#[tokio::test]
async fn rename_to_a_name_of_another_engine_is_409() {
    let dir = tmp();
    let (_, app) = app_with(dir.path(), VoiceKind::Cloned, true).await;
    let id = create(&app).await["id"].as_str().unwrap().to_string();
    let uri = format!("/api/voices/{id}");
    let (s, _) = send(&app, plain("PATCH", &uri, Some(json!({"name": "M1"})))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = send(&app, plain("PATCH", &uri, Some(json!({"name": "Free"})))).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn audio_and_ref_text_of_a_voice_in_use_are_locked() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Cloned).await;
    let id = create(&app).await["id"].as_str().unwrap().to_string();
    let uri = format!("/api/voices/{id}");
    let job = json!({"text": "Hello there.", "voice": id, "lang": "en"});
    let (s, b) = send(&app, plain("POST", "/api/jobs", Some(job))).await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    let put = form(
        "PUT",
        &format!("{uri}/audio"),
        &[],
        Some(&wav(24_000, 1, 5)),
    );
    let (s, b) = send(&app, put).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(json_of(&b)["error"]["code"], "invalid_request");
    let (s, _) = send(
        &app,
        plain("PATCH", &uri, Some(json!({"ref_text": "Cits."}))),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Fields that do not feed synthesis stay editable.
    let (s, _) = send(&app, plain("PATCH", &uri, Some(json!({"notes": "n"})))).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn two_engines_delete_a_style_and_reject_unknown_names() {
    let dir = tmp();
    let (_, app) = app_with(dir.path(), VoiceKind::Cloned, true).await;
    let style = json!({"name": "Mine",
        "style_ttl": {"dims": [1, 1, 1], "data": [[[0.5]]]},
        "style_dp": {"dims": [1, 1, 1], "data": [0.1]}});
    let (s, _) = send(&app, plain("POST", "/v1/styles/import", Some(style))).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = send(&app, plain("DELETE", "/api/voices/Mine", None)).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, b) = send(&app, plain("GET", "/v1/styles", None)).await;
    assert!(!String::from_utf8_lossy(&b).contains("Mine"));
    let (s, b) = send(&app, plain("DELETE", "/api/voices/nope", None)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&b).contains("unknown_voice"));
}

#[tokio::test]
async fn get_voice_without_a_cloning_engine_is_501() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Styles).await;
    let (s, _) = send(&app, plain("GET", "/api/voices/M1", None)).await;
    assert_eq!(s, StatusCode::NOT_IMPLEMENTED);
}

#[tokio::test]
async fn v1_without_voice_keeps_the_engine_defaults_when_default_voice_is_unknown() {
    let dir = tmp();
    let (_, app) = app_voice(dir.path(), VoiceKind::Styles, false, "X9").await;
    let speech = plain("POST", "/v1/audio/speech", Some(json!({"input": "Hi"})));
    let (s, b) = send(&app, speech).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&b).contains("unknown_voice"));
    let (s, b) = send(&app, plain("POST", "/v1/tts", Some(json!({"text": "Hi"})))).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
}

/// A job created while the slow re-coding of a PUT runs locks the voice: the PUT must fail.
#[tokio::test]
async fn audio_put_rechecks_the_lock_after_cloning() {
    let coder = Coder {
        calls: Default::default(),
        delay: Duration::from_millis(500),
        fail: false,
    };
    let dir = tmp();
    let (st, app) = app_backend(dir.path(), VoiceKind::Cloned, false, "M3", Box::new(coder)).await;
    let id = create(&app).await["id"].as_str().unwrap().to_string();
    let before = std::fs::read(st.cloned[0].audio_path(&id).unwrap()).unwrap();
    let put = form(
        "PUT",
        &format!("/api/voices/{id}/audio"),
        &[("ref_text", "Jauns teksts.")],
        Some(&wav(24_000, 1, 5)),
    );
    let (app2, id2) = (app.clone(), id.clone());
    let task = tokio::spawn(async move { send(&app2, put).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let job = json!({"text": "Hello there.", "voice": id2, "lang": "en"});
    let (s, b) = send(&app, plain("POST", "/api/jobs", Some(job))).await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    let (s, b) = task.await.unwrap();
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(json_of(&b)["error"]["code"], "invalid_request");
    let store = &st.cloned[0];
    assert_eq!(
        std::fs::read(store.audio_path(&id).unwrap()).unwrap(),
        before
    );
    assert_ne!(store.voice(&id).unwrap().ref_text, "Jauns teksts.");
}

fn style(a: f64, b: f64) -> Value {
    json!({"style_ttl": {"dims": [1, 1, 1], "data": [[[a]]]},
           "style_dp": {"dims": [1, 1, 1], "data": [b]}})
}

async fn import(app: &Router, name: &str, mut v: Value) {
    v["name"] = name.into();
    let (s, b) = send(app, plain("POST", "/v1/styles/import", Some(v))).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
}

fn mix_body(name: &str, parts: &[(&str, Value)]) -> Value {
    let parts: Vec<Value> = parts
        .iter()
        .map(|(s, w)| json!({"style": s, "weight": w}))
        .collect();
    json!({"name": name, "parts": parts})
}

async fn mix(app: &Router, body: Value) -> (StatusCode, Value) {
    let (s, b) = send(app, plain("POST", "/v1/styles/mix", Some(body))).await;
    (s, json_of(&b))
}

#[tokio::test]
async fn style_mix_is_the_weighted_sum_stored_and_usable() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Styles).await;
    import(&app, "A", style(1.0, 10.0)).await;
    import(&app, "B", style(5.0, 2.0)).await;
    let body = mix_body("Blend", &[("A", json!(3)), ("B", json!(1))]);
    let (s, v) = mix(&app, body.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "Blend");
    let saved = std::fs::read_to_string(v["stored_at"].as_str().unwrap()).unwrap();
    let saved: Value = serde_json::from_str(&saved).unwrap();
    let nums = |t: &Value| -> Vec<f64> {
        t["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap())
            .collect()
    };
    // 0.75 * 1 + 0.25 * 5 and 0.75 * 10 + 0.25 * 2.
    assert_eq!(nums(&saved["style_ttl"]), [2.0]);
    assert_eq!(nums(&saved["style_dp"]), [8.0]);
    assert_eq!(saved["style_ttl"]["dims"], json!([1, 1, 1]));
    let tts = json!({"text": "Hi", "voice": "Blend", "lang": "en"});
    let (s, _) = send(&app, plain("POST", "/v1/tts", Some(tts))).await;
    assert_eq!(s, StatusCode::OK);

    let (s, v) = mix(&app, body.clone()).await;
    assert_eq!(
        (s, &v["error"]["code"]),
        (StatusCode::CONFLICT, &json!("conflict"))
    );
    let mut again = body;
    again["overwrite"] = true.into();
    again["parts"][0]["weight"] = 1.into();
    assert_eq!(mix(&app, again).await.0, StatusCode::OK);
}

#[tokio::test]
async fn style_mix_rejects_bad_requests() {
    let dir = tmp();
    let (st, app) = app_in(dir.path(), VoiceKind::Styles).await;
    let two = |w: Value| [("M1", json!(1)), ("F1", w)];
    let five = ["M1", "M2", "M3", "M4", "M5"].map(|n| (n, json!(1)));
    let bad = [
        mix_body("X", &[("M1", json!(1))]),
        mix_body("X", &five),
        mix_body("X", &two(json!(0))),
        mix_body("X", &two(json!(-1))),
        mix_body("X", &two(json!("NaN"))),
        mix_body("X", &[("M1", json!(1)), ("Nope", json!(1))]),
        mix_body("M2", &two(json!(1))),
        mix_body("bad name!", &two(json!(1))),
        mix_body("X", &[("M1", json!(1e308)), ("F1", json!(1e308))]),
    ];
    for b in bad {
        let (s, v) = mix(&app, b.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b} -> {v}");
    }
    // Different tensor dims.
    let wide = tonic_studio::styles::Style {
        ttl: ndarray::Array3::zeros((1, 1, 2)),
        dp: ndarray::Array3::zeros((1, 1, 1)),
    };
    let entry = tonic_studio::styles::StyleEntry {
        style: Arc::new(wide),
        kind: tonic_studio::styles::StyleKind::Custom,
        path: None,
    };
    st.styles
        .entries
        .write()
        .unwrap()
        .insert("Wide".into(), entry);
    let (s, _) = mix(&app, mix_body("X", &[("M1", json!(1)), ("Wide", json!(1))])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn style_mix_needs_a_styles_engine_and_a_free_name() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Cloned).await;
    let body = mix_body("X", &[("M1", json!(1)), ("F1", json!(1))]);
    let (s, v) = mix(&app, body).await;
    assert_eq!(
        (s, &v["error"]["code"]),
        (StatusCode::NOT_IMPLEMENTED, &json!("unsupported"))
    );

    let dir = tmp();
    let (_, app) = app_with(dir.path(), VoiceKind::Cloned, true).await;
    let id = create(&app).await["id"].as_str().unwrap().to_string();
    let (s, _) = mix(&app, mix_body(&id, &[("M1", json!(1)), ("F1", json!(1))])).await;
    assert_eq!(s, StatusCode::CONFLICT);
}

/// A voice with codes of another engine is still the owner store's voice: the list and the
/// persisted `voice.json` say so (never ""), and the foreign codes file cannot vouch for it.
#[tokio::test]
async fn stale_voice_reports_and_persists_the_owner_engine() {
    let (store, id, dir, _) = stale_store(Duration::ZERO, true).await;
    assert_eq!(store.voices()[0].engine, "other");
    store.update(&id, |v| v.notes = "n".into(), None).unwrap();
    let folder = dir.path().join("data/voices").join(&id);
    let meta: Value =
        serde_json::from_slice(&std::fs::read(folder.join("voice.json")).unwrap()).unwrap();
    assert_eq!(meta["engine"], "other");
    assert!(!folder.join("codes.bin").exists(), "foreign codes removed");
}

/// A text-only edit keeps the voice object, so a running re-code still recognises it.
#[tokio::test]
async fn editing_notes_keeps_the_voice_object() {
    let (store, id, _dir, _) = stale_store(Duration::ZERO, true).await;
    let before = store.get(&id).unwrap();
    store.update(&id, |v| v.notes = "n".into(), None).unwrap();
    let after = store.get(&id).unwrap();
    assert!(std::ptr::addr_eq(Arc::as_ptr(&before), Arc::as_ptr(&after)));
}

fn clone_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for f in std::fs::read_dir(from).unwrap().flatten() {
        std::fs::copy(f.path(), to.join(f.file_name())).unwrap();
    }
}

/// Folders that are not a valid voice (bad id, name != id, no voice.json) are skipped on load.
#[tokio::test]
async fn load_skips_folders_that_are_not_valid_voices() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Cloned).await;
    let id = create(&app).await["id"].as_str().unwrap().to_string();
    let root = dir.path().join("data/voices");
    let good = root.join(&id);
    clone_folder(&good, &root.join("other-name"));
    clone_folder(&good, &root.join("no-meta"));
    std::fs::remove_file(root.join("no-meta/voice.json")).unwrap();
    clone_folder(&good, &root.join("bad-id"));
    let meta = std::fs::read_to_string(good.join("voice.json")).unwrap();
    let bad = meta.replace(&id, "../y");
    std::fs::write(root.join("bad-id/voice.json"), bad).unwrap();
    let store = ClonedStore::load(root, mock_spec(VoiceKind::Cloned).name);
    let ids: Vec<String> = store.voices().into_iter().map(|v| v.id).collect();
    assert_eq!(ids, [id]);
}

/// A failing write must leave the old audio and `voice.json` as they were.
#[tokio::test]
async fn failed_audio_update_keeps_the_old_voice_on_disk() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Cloned).await;
    let id = create(&app).await["id"].as_str().unwrap().to_string();
    let folder = dir.path().join("data/voices").join(&id);
    let store = ClonedStore::load(
        dir.path().join("data/voices"),
        mock_spec(VoiceKind::Cloned).name,
    );
    let (wav_before, meta_before) = (
        std::fs::read(folder.join("ref.wav")).unwrap(),
        std::fs::read(folder.join("voice.json")).unwrap(),
    );
    std::fs::create_dir(folder.join("codes.tmp")).unwrap(); // the codes write cannot succeed
    let new_wav = wav(24_000, 1, 4);
    let edit = |v: &mut tonic_studio::voices::meta::Voice| v.ref_text = "new text".into();
    let r = store.update(&id, edit, Some((&new_wav, vec![0.0; 4], vec![1, 2, 3])));
    assert!(r.is_err());
    assert_eq!(std::fs::read(folder.join("ref.wav")).unwrap(), wav_before);
    assert_eq!(
        std::fs::read(folder.join("voice.json")).unwrap(),
        meta_before
    );
}

#[test]
fn new_id_is_an_ascii_slug_with_a_suffix() {
    use tonic_studio::voices::validate::{new_id, valid_id};
    let slug = |n: &str| new_id(n).rsplit_once('-').unwrap().0.to_string();
    assert_eq!(slug("Ānna  Lee!!"), "nna-lee");
    assert_eq!(slug("a---b"), "a-b");
    assert_eq!(slug("ščž"), "voice");
    assert_eq!(slug(&"x".repeat(50)), "x".repeat(30));
    assert_eq!(slug(&format!("{} y", "x".repeat(29))), "x".repeat(29));
    assert!(valid_id(&new_id(&"x".repeat(50))));
}

#[test]
fn rfc3339_converts_known_dates() {
    use tonic_studio::voices::validate::rfc3339;
    assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
    assert_eq!(rfc3339(951_868_799), "2000-02-29T23:59:59Z");
    assert_eq!(rfc3339(1_709_208_000), "2024-02-29T12:00:00Z");
    assert_eq!(rfc3339(4_107_542_400), "2100-03-01T00:00:00Z");
    assert_eq!(rfc3339(4_102_444_799), "2099-12-31T23:59:59Z");
}

/// A name differing only by case from a custom style cannot be fixed with `overwrite`, so the
/// answer names the exact name instead of hinting at `overwrite`.
#[tokio::test]
async fn style_mix_case_variant_of_a_custom_name_points_to_the_exact_name() {
    let dir = tmp();
    let (_, app) = app_in(dir.path(), VoiceKind::Styles).await;
    import(&app, "A", style(1.0, 10.0)).await;
    import(&app, "B", style(5.0, 2.0)).await;
    import(&app, "Mine", style(2.0, 2.0)).await;
    for overwrite in [false, true] {
        let mut body = mix_body("mine", &[("A", json!(1)), ("B", json!(1))]);
        body["overwrite"] = json!(overwrite);
        let (s, v) = mix(&app, body).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("exact name 'Mine'")
        );
    }
}
