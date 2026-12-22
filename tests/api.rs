//! HTTP integration tests on `router(state)` with the mock backend (no network, no weights).
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

use tonic_studio::api::{AppState, router};
use tonic_studio::config::Config;
use tonic_studio::db::Db;
use tonic_studio::documents::JobManager;
use tonic_studio::engine::{SynthBackend, SynthError};
use tonic_studio::engine_spec::ModelMode;
use tonic_studio::engine_spec::VoiceKind;
use tonic_studio::engines::Engines;
use tonic_studio::mock::{MockBackend, mock_cloned, mock_spec, mock_styles};
use tonic_studio::scheduler::{EngineStatus, Scheduler};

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
        allowed_hosts: vec!["tts.example.com".into()],
    }
}

type Prepare =
    Box<dyn Fn(&tonic_studio::engine_spec::Progress) -> anyhow::Result<()> + Send + Sync>;

fn state_with(load_delay: Duration) -> (AppState, common::TempDir) {
    state_prepared(load_delay, Box::new(|_| Ok(())))
}

fn state_prepared(load_delay: Duration, prepare: Prepare) -> (AppState, common::TempDir) {
    state_backend(prepare, move || {
        std::thread::sleep(load_delay);
        Box::new(MockBackend::new(Duration::ZERO).0)
    })
}

/// Backend that reports its worker died on every synth.
struct LostBackend;

impl SynthBackend for LostBackend {
    fn sample_rate(&self) -> u32 {
        44_100
    }

    fn synth(
        &mut self,
        _text: &str,
        _lang: &str,
        _voice: &tonic_studio::engine::VoiceData,
        _steps: u32,
        _speed: f32,
        _cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Vec<f32>, SynthError> {
        Err(SynthError::ModelLost("worker died".into()))
    }
}

fn state_backend(
    prepare: Prepare,
    backend: impl Fn() -> Box<dyn SynthBackend> + Send + Sync + 'static,
) -> (AppState, common::TempDir) {
    let dir = common::TempDir::new("st-api");
    let config = Arc::new(config(dir.path()));
    let styles = mock_styles();
    let spec = mock_spec(VoiceKind::Styles);
    let scheduler = Scheduler::spawn_with(
        Arc::new(spec),
        styles.clone(),
        ModelMode::Pinned,
        prepare,
        Box::new(move || Ok(backend())),
    );
    let engines = Engines::new(vec![scheduler]).unwrap();
    let db = Db::open_in_memory().unwrap();
    let jobs = JobManager::new(db, engines.clone(), config.clone());
    let st = AppState {
        config,
        styles,
        cloned: vec![],
        engines,
        jobs,
        shutdown: Default::default(),
        activity: Default::default(),
        started: std::time::Instant::now(),
    };
    (st, dir)
}

async fn ready() -> (AppState, Router, common::TempDir) {
    let (st, dir) = state_with(Duration::ZERO);
    while st.engines.default().status() == EngineStatus::Loading {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let app = router(st.clone());
    (st, app, dir)
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, String, Vec<u8>) {
    let res = app.clone().oneshot(req).await.unwrap();
    let ctype = res
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    let status = res.status();
    let body = to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, ctype, body)
}

fn get(uri: &str) -> Request<Body> {
    Request::get(uri).body(Body::empty()).unwrap()
}

fn post_json(uri: &str, v: Value) -> Request<Body> {
    Request::post(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(v.to_string()))
        .unwrap()
}

fn json_of(body: &[u8]) -> Value {
    serde_json::from_slice(body).unwrap()
}

fn assert_envelope(status: StatusCode, body: &[u8], want: StatusCode, code: Option<&str>) {
    assert_eq!(status, want, "{}", String::from_utf8_lossy(body));
    let v = json_of(body);
    assert!(v["error"]["message"].is_string(), "{v}");
    assert!(v["error"]["type"].is_string(), "{v}");
    if let Some(code) = code {
        assert_eq!(v["error"]["code"], code, "{v}");
    }
}

#[tokio::test]
async fn health_loading_then_ok() {
    let (st, _dir) = state_with(Duration::from_millis(300));
    let app = router(st.clone());
    let (s, _, b) = send(&app, get("/v1/health")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(json_of(&b)["status"], "loading");
    // Synthesis while loading -> 503 envelope.
    let (s, _, b) = send(&app, post_json("/v1/tts", json!({"text": "Hi."}))).await;
    assert_envelope(
        s,
        &b,
        StatusCode::SERVICE_UNAVAILABLE,
        Some("model_loading"),
    );

    while st.engines.default().status() == EngineStatus::Loading {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let (_, _, b) = send(&app, get("/v1/health")).await;
    let v = json_of(&b);
    assert_eq!(v["status"], "ok");
    assert_eq!(v["model"], "supertonic-3");
    assert_eq!(v["sample_rate"], 44100);
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["voices_loaded"], 10);
}

#[tokio::test]
async fn styles_shape() {
    let (_, app, _dir) = ready().await;
    let (s, _, b) = send(&app, get("/v1/styles")).await;
    assert_eq!(s, StatusCode::OK);
    let styles = json_of(&b)["styles"].as_array().unwrap().clone();
    assert_eq!(styles.len(), 10);
    assert!(styles.contains(
        &json!({"name": "M3", "engine": "mock", "kind": "builtin", "label": "M3", "path": null})
    ));
}

#[tokio::test]
async fn tts_wav_and_mp3() {
    let (_, app, _dir) = ready().await;
    let req = json!({"text": "Ūdens noplūde virtuvē. Otrs teikums.", "voice": "M3", "lang": "lv", "steps": 2});
    let (s, ct, b) = send(&app, post_json("/v1/tts", req)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ct, "audio/wav");
    assert_eq!(&b[..4], b"RIFF");
    assert_eq!(&b[8..12], b"WAVE");

    let req = json!({"text": "Hello there.", "response_format": "mp3", "steps": 1});
    let (s, ct, b) = send(&app, post_json("/v1/tts", req)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ct, "audio/mpeg");
    assert!(!b.is_empty());
}

#[tokio::test]
async fn openai_speech_alias() {
    let (_, app, _dir) = ready().await;
    // OpenAI's speed range is wider than the model's: clamped, not rejected.
    let req = json!({"model": "tts-1", "input": "Hello.", "voice": "coral", "speed": 0.25});
    let (s, ct, b) = send(&app, post_json("/v1/audio/speech", req)).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    assert_eq!(ct, "audio/mpeg");
}

#[tokio::test]
async fn batch_two_items() {
    let (_, app, _dir) = ready().await;
    let req = json!({"items": [{"text": "One."}, {"text": "Two.", "response_format": "mp3"}]});
    let (s, _, b) = send(&app, post_json("/v1/tts/batch", req)).await;
    assert_eq!(s, StatusCode::OK);
    let items = json_of(&b)["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["format"], "wav");
    assert_eq!(items[1]["format"], "mp3");
    assert_eq!(items[0]["sample_rate"], 44100);
    assert!(items[0]["duration_s"].as_f64().unwrap() > 0.0);
    assert!(
        items[0]["audio_base64"]
            .as_str()
            .unwrap()
            .starts_with("UklGR")
    ); // "RIFF"
}

#[tokio::test]
async fn silence_is_capped_per_request_and_batch() {
    let (_, app, _dir) = ready().await;
    // One ~17-char sentence per 20-char chunk, 10 s of silence after each.
    let item = |n: usize| json!({"text": "Short words here. ".repeat(n), "max_chunk_length": 20, "silence_duration": 10.0});
    let (s, _, b) = send(&app, post_json("/v1/tts", item(30))).await;
    assert_envelope(s, &b, StatusCode::BAD_REQUEST, None);
    assert!(String::from_utf8_lossy(&b).contains("too much silence"));
    // Each item alone is under the cap, together they are not: refused before any synthesis.
    let (s, _, b) = send(
        &app,
        post_json("/v1/tts/batch", json!({"items": [item(8), item(8)]})),
    )
    .await;
    assert_envelope(s, &b, StatusCode::BAD_REQUEST, None);
    assert!(String::from_utf8_lossy(&b).contains("too much silence"));
}

#[tokio::test]
async fn error_envelopes() {
    let (_, app, _dir) = ready().await;
    let (s, _, b) = send(
        &app,
        post_json("/v1/tts", json!({"text": "Hi.", "voice": "nope"})),
    )
    .await;
    assert_envelope(s, &b, StatusCode::BAD_REQUEST, Some("unknown_voice"));
    let (s, _, b) = send(
        &app,
        post_json("/v1/tts", json!({"text": "Hi.", "speed": 5.0})),
    )
    .await;
    assert_envelope(s, &b, StatusCode::BAD_REQUEST, Some("invalid_request"));
    let (s, _, b) = send(
        &app,
        post_json("/v1/tts", json!({"text": "Hi.", "lang": "xx"})),
    )
    .await;
    assert_envelope(s, &b, StatusCode::BAD_REQUEST, None);
    let (s, _, b) = send(&app, post_json("/v1/tts", json!({"text": "  "}))).await;
    assert_envelope(s, &b, StatusCode::BAD_REQUEST, None);
    let long = "Teikums. ".repeat(2000);
    let (s, _, b) = send(&app, post_json("/v1/tts", json!({"text": long}))).await;
    assert_envelope(s, &b, StatusCode::BAD_REQUEST, Some("invalid_request"));

    let bad = Request::post("/v1/tts")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{not json"))
        .unwrap();
    let (s, ct, b) = send(&app, bad).await;
    assert!(ct.starts_with("application/json"));
    assert_envelope(s, &b, StatusCode::BAD_REQUEST, None);

    let (s, _, b) = send(&app, get("/v1/nope")).await;
    assert_envelope(s, &b, StatusCode::NOT_FOUND, Some("not_found"));
    let (s, _, b) = send(&app, get("/v1/tts")).await;
    assert_envelope(s, &b, StatusCode::METHOD_NOT_ALLOWED, None);

    // Another site's page can't change Studio state (no auth → CSRF guard).
    let settings = |origin: &str| {
        Request::patch("/api/settings")
            .header(header::HOST, "192.168.1.10:7788")
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"api_priority": true}"#))
            .unwrap()
    };
    // Another port on the same host is another origin.
    let (s, _, b) = send(&app, settings("http://192.168.1.10:8123")).await;
    assert_envelope(s, &b, StatusCode::FORBIDDEN, Some("forbidden"));
    let (s, _, _) = send(&app, settings("http://192.168.1.10:7788")).await;
    assert_eq!(s, StatusCode::OK, "the Studio's own page");
    // Same for /v1 writes other than synthesis (custom voices).
    let csrf = Request::post("/v1/styles/import")
        .header(header::ORIGIN, "https://evil.example")
        .body(Body::from("{}"))
        .unwrap();
    let (s, _, b) = send(&app, csrf).await;
    assert_envelope(s, &b, StatusCode::FORBIDDEN, Some("forbidden"));
    // Synthesis is open to other sites.
    let mut tts = post_json("/v1/tts", json!({"text": "Hi.", "voice": "M1"}));
    tts.headers_mut()
        .insert(header::ORIGIN, "https://evil.example".parse().unwrap());
    let cors = header::ACCESS_CONTROL_ALLOW_ORIGIN;
    let res = app.clone().oneshot(tts).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().contains_key(&cors));
    // ...but can't read anything else (e.g. custom voice paths).
    let styles = Request::get("/v1/styles")
        .header(header::ORIGIN, "https://evil.example")
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(styles).await.unwrap();
    assert!(!res.headers().contains_key(&cors));

    // DNS rebinding: public names need ALLOWED_HOSTS (cases: `host_allowlist` unit test).
    for (host, ok) in [("evil.example:7788", false), ("tts.example.com", true)] {
        let req = Request::get("/v1/styles")
            .header(header::HOST, host)
            .body(Body::empty())
            .unwrap();
        let (s, _, b) = send(&app, req).await;
        if ok {
            assert_eq!(s, StatusCode::OK, "{host}");
        } else {
            assert_envelope(s, &b, StatusCode::FORBIDDEN, Some("forbidden"));
        }
    }
}

#[tokio::test]
async fn import_style_round_trip() {
    let (_, app, _dir) = ready().await;
    let style = json!({"name": "Mine",
        "style_ttl": {"dims": [1, 1, 1], "data": [[[0.5]]]},
        "style_dp": {"dims": [1, 1, 1], "data": [0.1]}});
    let (s, _, b) = send(&app, post_json("/v1/styles/import", style.clone())).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let v = json_of(&b);
    assert_eq!(v["name"], "Mine");
    assert!(v["stored_at"].as_str().unwrap().ends_with("Mine.json"));

    let (_, _, b) = send(&app, get("/v1/styles")).await;
    let styles = json_of(&b)["styles"].as_array().unwrap().clone();
    assert!(
        styles
            .iter()
            .any(|s| s["name"] == "Mine" && s["kind"] == "custom")
    );

    // Exists without overwrite -> 400; multipart with ?overwrite=true -> ok.
    let (s, _, b) = send(&app, post_json("/v1/styles/import", style.clone())).await;
    assert_envelope(s, &b, StatusCode::BAD_REQUEST, None);
    let boundary = "XBOUNDARY";
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"Mine.json\"\r\nContent-Type: application/json\r\n\r\n{style}\r\n--{boundary}--\r\n"
    );
    let req = Request::post("/v1/styles/import?overwrite=true")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap();
    let (s, _, b) = send(&app, req).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    assert_eq!(json_of(&b)["name"], "Mine");

    // Imported voices can be removed from the UI; builtins can't.
    let del = |uri: &str| Request::delete(uri).body(Body::empty()).unwrap();
    let (s, _, b) = send(&app, del("/api/voices/M1")).await;
    assert_envelope(s, &b, StatusCode::BAD_REQUEST, None);
    let (s, _, _) = send(&app, del("/api/voices/Mine")).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, _, b) = send(&app, get("/v1/styles")).await;
    assert!(!String::from_utf8_lossy(&b).contains("\"Mine\""));
}

#[tokio::test]
async fn voice_of_an_unfinished_document_cannot_be_replaced() {
    let (_, app, _dir) = ready().await; // worker not started: the job stays queued
    let style = json!({"name": "Mine",
        "style_ttl": {"dims": [1, 1, 1], "data": [[[0.5]]]},
        "style_dp": {"dims": [1, 1, 1], "data": [0.1]}});
    let (s, _, _) = send(&app, post_json("/v1/styles/import", style.clone())).await;
    assert_eq!(s, StatusCode::OK);
    let job = json!({"text": "Hello there.", "voice": "Mine", "lang": "en"});
    let (s, _, _) = send(&app, post_json("/api/jobs", job)).await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, _, b) = send(&app, post_json("/v1/styles/import?overwrite=true", style)).await;
    assert_envelope(s, &b, StatusCode::BAD_REQUEST, None);
    assert!(String::from_utf8_lossy(&b).contains("unfinished document"));
}

#[tokio::test]
async fn ui_and_config() {
    let (_, app, _dir) = ready().await;
    let res = app.clone().oneshot(get("/")).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        res.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-cache");
    assert!(res.headers().get("x-frame-options").is_none());
    let (s, _, _) = send(&app, get("/nope.js")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // JS/CSS are revalidated too (a stale app.js next to a new index.html breaks the UI).
    let res = app.clone().oneshot(get("/app.js")).await.unwrap();
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-cache");
    let etag = res.headers()[header::ETAG].clone();
    let req = Request::get("/app.js")
        .header(header::IF_NONE_MATCH, etag)
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);

    let (s, _, b) = send(&app, get("/api/config")).await;
    assert_eq!(s, StatusCode::OK);
    let v = json_of(&b);
    assert_eq!(v["default_lang"], "lv");
    assert_eq!(v["engine_status"], "ok");
    assert!(v["engine_error"].is_null());
    assert!(v["langs"].as_array().unwrap().contains(&json!("na")));
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert!(v["repository"].as_str().unwrap().starts_with("https://"));
    let date = regex::Regex::new(r"^\d{4}-\d{2}-\d{2}$").unwrap();
    assert!(date.is_match(v["build_date"].as_str().unwrap()), "{v}");

    let (s, ct, b) = send(&app, post_json("/api/preview", json!({}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ct, "audio/wav");
    assert_eq!(&b[..4], b"RIFF");
}

#[tokio::test]
async fn openapi_spec_lists_every_route() {
    let (st, app, _dir) = ready().await;
    let (s, ct, b) = send(&app, get("/openapi.json")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ct, "application/json");
    let v = json_of(&b);
    assert!(
        v["openapi"].as_str().unwrap().starts_with("3."),
        "{}",
        v["openapi"]
    );
    assert_eq!(v["info"]["version"], env!("CARGO_PKG_VERSION"));
    let routes: &[(&str, &[&str])] = &[
        ("/v1/health", &["get"]),
        ("/v1/styles", &["get"]),
        ("/v1/styles/import", &["post"]),
        ("/v1/styles/mix", &["post"]),
        ("/v1/tts", &["post"]),
        ("/v1/audio/speech", &["post"]),
        ("/v1/tts/batch", &["post"]),
        ("/api/config", &["get"]),
        ("/api/engines", &["get"]),
        ("/api/models", &["get"]),
        ("/api/models/{engine}", &["patch"]),
        ("/api/models/{engine}/load", &["post"]),
        ("/api/models/{engine}/unload", &["post"]),
        ("/api/preview", &["post"]),
        ("/api/parse", &["post"]),
        ("/api/events", &["get"]),
        ("/api/logs", &["get"]),
        ("/api/jobs", &["get", "post"]),
        ("/api/jobs/{id}", &["get", "patch", "delete"]),
        ("/api/jobs/{id}/pause", &["post"]),
        ("/api/jobs/{id}/resume", &["post"]),
        ("/api/jobs/{id}/finish-partial", &["post"]),
        ("/api/jobs/{id}/move-to-front", &["post"]),
        ("/api/jobs/{id}/chunks", &["get"]),
        ("/api/jobs/{id}/chunks/{idx}", &["patch"]),
        ("/api/jobs/{id}/chunks/{idx}/skip", &["post"]),
        ("/api/jobs/{id}/chunks/{idx}/audio", &["get"]),
        ("/api/jobs/{id}/stream", &["get"]),
        ("/api/jobs/{id}/download", &["get"]),
        ("/api/jobs/{id}/download/chapters.zip", &["get"]),
        ("/api/files", &["get"]),
        ("/api/files/{name}", &["get", "delete"]),
        ("/api/models/{engine}/files", &["delete"]),
        ("/api/voices", &["get", "post"]),
        ("/api/voices/{name}", &["get", "patch", "delete"]),
        ("/api/voices/{name}/audio", &["get", "put"]),
        ("/api/settings", &["get", "patch"]),
        ("/api/transcribe", &["post"]),
        ("/api/transcribe/status", &["get"]),
        ("/api/stats", &["get"]),
        ("/api/normalizers", &["get", "put", "delete"]),
        ("/api/normalizers/test", &["post"]),
    ];
    let paths = v["paths"].as_object().unwrap();
    assert_eq!(paths.len(), routes.len(), "{:?}", paths.keys());
    for (path, methods) in routes {
        let ops = paths[*path]
            .as_object()
            .unwrap_or_else(|| panic!("{path} missing"));
        let mut got: Vec<&str> = ops.keys().map(String::as_str).collect();
        let mut want = methods.to_vec();
        got.sort_unstable();
        want.sort_unstable();
        assert_eq!(got, want, "{path}");
        let tag = if path.starts_with("/v1/") {
            "Supertonic v1 (drop-in)"
        } else {
            "Studio"
        };
        for op in ops.values() {
            assert_eq!(op["tags"][0], tag, "{path}");
        }
    }
    assert!(v["components"]["schemas"]["Error"].is_object());
    assert!(st.activity.recent().is_empty(), "spec fetch is not logged");
}

// ---- Studio job API (real JobManager worker, mock backend) ----

async fn started() -> (AppState, Router, common::TempDir) {
    let (st, app, dir) = ready().await;
    st.jobs.start().unwrap();
    (st, app, dir)
}

/// Wait until every job finished: a worker still running would recreate the removed temp dir.
async fn jobs_done(app: &Router) {
    for _ in 0..500 {
        let (_, _, b) = send(app, get("/api/jobs")).await;
        if json_of(&b)["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|j| j["status"] == "completed")
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("jobs did not finish");
}

#[tokio::test]

async fn jobs_crud() {
    let (_, app, _dir) = started().await;
    let req = json!({"title": "Grāmata", "text": "Pirmais teikums. Otrais teikums.", "voice": "M1", "lang": "lv"});
    let (s, _, b) = send(&app, post_json("/api/jobs", req)).await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    let job = json_of(&b);
    let id = job["id"].as_str().unwrap().to_string();
    assert_eq!(job["title"], "Grāmata");

    let (s, _, b) = send(&app, get("/api/jobs")).await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        json_of(&b)["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|j| j["id"] == id)
    );

    let (s, _, b) = send(&app, get(&format!("/api/jobs/{id}"))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(json_of(&b)["id"], id);

    let (s, _, b) = send(&app, get(&format!("/api/jobs/{id}/chunks"))).await;
    assert_eq!(s, StatusCode::OK);
    let text: Vec<String> = json_of(&b)["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(text.join(" "), "Pirmais teikums. Otrais teikums.");

    let (s, _, b) = send(&app, get("/api/jobs/does-not-exist")).await;
    assert_envelope(s, &b, StatusCode::NOT_FOUND, Some("not_found"));
    let (s, _, b) = send(&app, get("/api/jobs/does-not-exist/chunks")).await;
    assert_envelope(s, &b, StatusCode::NOT_FOUND, Some("not_found"));

    let (s, _, b) = send(
        &app,
        post_json(&format!("/api/jobs/{id}/move-to-front"), json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    assert!(json_of(&b)["priority"].as_i64().unwrap() > 0);
    let (s, _, b) = send(&app, post_json("/api/jobs/nope/move-to-front", json!({}))).await;
    assert_envelope(s, &b, StatusCode::NOT_FOUND, Some("not_found"));

    // Title is optional: defaults to the text's first line.
    let req = json!({"text": "# Ziņojums par ūdeni\n\nTeksts.", "voice": "M1", "lang": "lv"});
    let (s, _, b) = send(&app, post_json("/api/jobs", req)).await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    assert_eq!(json_of(&b)["title"], "Ziņojums par ūdeni");

    let (s, _, b) = send(&app, post_json("/api/jobs", json!({"text": ""}))).await;
    assert_envelope(s, &b, StatusCode::BAD_REQUEST, None);
    jobs_done(&app).await;
}

#[tokio::test]

async fn sse_starts_with_a_snapshot() {
    let (_, app, _dir) = started().await;
    let req = json!({"title": "SSE", "text": "Viens teikums."});
    let (s, _, _) = send(&app, post_json("/api/jobs", req)).await;
    assert_eq!(s, StatusCode::CREATED);

    let res = app.clone().oneshot(get("/api/events")).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        res.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let mut body = res.into_body().into_data_stream();
    let first = tokio::time::timeout(Duration::from_secs(5), futures::StreamExt::next(&mut body))
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&first);
    assert!(text.contains("event: snapshot"), "{text}");
    assert!(text.contains("\"title\":\"SSE\""), "{text}");
    jobs_done(&app).await;
}

#[tokio::test]
async fn activity_log_records_api_calls() {
    let (_, app, _dir) = ready().await;
    let (s, _, _) = send(
        &app,
        post_json("/v1/tts", json!({"text": "Sveiki.", "voice": "M1"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    send(&app, get("/v1/health")).await; // polling is not logged
    let mut own = get("/v1/styles"); // nor the Studio page's own reads
    own.headers_mut()
        .insert(header::HOST, "nas:7788".parse().unwrap());
    own.headers_mut().insert(
        header::REFERER,
        "http://nas:7788/#activity".parse().unwrap(),
    );
    send(&app, own).await;
    let (_, _, _) = send(&app, get("/api/jobs/missing")).await; // errors are
    let (s, _, b) = send(&app, get("/api/logs")).await;
    assert_eq!(s, StatusCode::OK);
    let log = json_of(&b);
    let paths: Vec<(&str, u64)> = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["path"].as_str().unwrap(), e["status"].as_u64().unwrap()))
        .collect();
    assert_eq!(paths, vec![("/api/jobs/missing", 404), ("/v1/tts", 200)]);
    let (newest, older) = (&log["entries"][0], &log["entries"][1]);
    assert!(newest["id"].as_u64().unwrap() > older["id"].as_u64().unwrap());
    assert!(
        !newest["error"].as_str().unwrap().is_empty(),
        "404 message recorded"
    );
    assert!(older["error"].is_null());
    assert_eq!(log["capacity"], 500);
}

#[tokio::test]
async fn output_files_stay_visible_and_manageable() {
    let (_, app, _dir) = started().await;
    let req = json!({"title": "Fails", "text": "Pirmais. Otrais.", "voice": "M1", "lang": "lv"});
    let (_, _, b) = send(&app, post_json("/api/jobs", req)).await;
    let id = json_of(&b)["id"].as_str().unwrap().to_string();
    let mut job = Value::Null;
    for _ in 0..300 {
        job = json_of(&send(&app, get(&format!("/api/jobs/{id}"))).await.2);
        if job["status"] == "completed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let name = job["output_file"]
        .as_str()
        .expect("job shows its MP3")
        .to_string();
    assert!(job["output_bytes"].as_u64().unwrap() > 0);

    let files = |b: &[u8]| json_of(b)["files"].as_array().unwrap().clone();
    let (_, _, b) = send(&app, get("/api/files")).await;
    assert_eq!(files(&b)[0]["name"], name.as_str());
    assert_eq!(files(&b)[0]["job_id"], id.as_str());

    // Delete the document but keep the MP3: it stays listed, now without a document.
    let del = |uri: &str| Request::delete(uri).body(Body::empty()).unwrap();
    let (s, _, _) = send(&app, del(&format!("/api/jobs/{id}?delete_output=false"))).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, _, b) = send(&app, get("/api/files")).await;
    assert_eq!(files(&b)[0]["name"], name.as_str());
    assert!(files(&b)[0]["job_id"].is_null());

    let (s, headers, b) = send(&app, get(&format!("/api/files/{name}"))).await;
    assert_eq!(s, StatusCode::OK);
    assert!(!b.is_empty() && headers.contains("audio/mpeg"));
    let (s, _, b) = send(&app, get("/api/files/..%2Fstudio.db")).await;
    assert!(
        s == StatusCode::BAD_REQUEST || s == StatusCode::NOT_FOUND,
        "{s} {}",
        String::from_utf8_lossy(&b)
    );
    let (s, _, b) = send(&app, del("/api/files/nope.mp3")).await;
    assert_envelope(s, &b, StatusCode::NOT_FOUND, Some("not_found"));

    let (s, _, _) = send(&app, del(&format!("/api/files/{name}"))).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, _, b) = send(&app, get("/api/files")).await;
    assert!(files(&b).is_empty());
}

#[tokio::test]
async fn api_priority_setting_round_trip() {
    let (_, app, _dir) = started().await;
    let (s, _, b) = send(&app, get("/api/settings")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(json_of(&b)["api_priority"], true, "on by default");

    let patch = |v: Value| {
        Request::patch("/api/settings")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string()))
            .unwrap()
    };
    let (s, _, b) = send(&app, patch(json!({"api_priority": false}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(json_of(&b)["api_priority"], false);
    let (_, _, b) = send(&app, get("/api/settings")).await;
    assert_eq!(json_of(&b)["api_priority"], false, "persisted");

    // Off + no document converting: API requests still run right away.
    let (s, ct, _) = send(
        &app,
        post_json("/v1/tts", json!({"text": "Sveiki.", "voice": "M1"})),
    )
    .await;
    assert_eq!((s, ct.as_str()), (StatusCode::OK, "audio/wav"));

    let (s, _, b) = send(&app, patch(json!({"api_priority": "nope"}))).await;
    assert!(s.is_client_error(), "{s} {}", String::from_utf8_lossy(&b));
    let (_, _, b) = send(&app, patch(json!({}))).await;
    assert_eq!(
        json_of(&b)["api_priority"],
        false,
        "empty patch changes nothing"
    );
}

/// One test: the rules are process-wide. Uses a nonsense token so parallel tests never see it.
#[tokio::test]
async fn normalizer_rules_edit_test_and_reset() {
    let (st, app, _dir) = ready().await;
    let put = |v: Value| {
        Request::put("/api/normalizers")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string()))
            .unwrap()
    };
    let test = |v: Value| post_json("/api/normalizers/test", v);
    let file = tonic_studio::preprocess::rules_path(&st.config.data_dir);
    std::fs::create_dir_all(&st.config.data_dir).unwrap();

    let (s, _, b) = send(&app, get("/api/normalizers")).await;
    assert_eq!(s, StatusCode::OK);
    let builtin = json_of(&b);
    assert_eq!(builtin["custom"], false);
    // Precomposed as written, not NFKD.
    assert!(
        builtin["rules"]["lv"].to_string().contains('ā'),
        "{builtin}"
    );

    // Invalid rules -> 400, nothing saved.
    for bad in [
        json!({"*": {"regex": [["(", "x"]]}}),
        json!({"xx": {"replace": [["a", "b"]]}}),
        json!({"*": {"replace": [["", "b"]]}}),
        json!({"*": {"replace": "nope"}}),
        json!({"*": {"regexes": []}}),
    ] {
        let (s, _, b) = send(&app, put(json!({"rules": bad}))).await;
        assert_envelope(s, &b, StatusCode::BAD_REQUEST, Some("invalid_request"));
    }
    assert!(!file.exists());

    // Draft rules: applied, not saved.
    let draft = json!({"*": {"replace": [["qzxqz", "Ābols"]]}});
    let (s, _, b) = send(
        &app,
        test(json!({"text": "a qzxqz", "lang": "en", "rules": draft})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    assert_eq!(json_of(&b)["text"], "a Ābols", "NFC for display");
    let (_, _, b) = send(&app, test(json!({"text": "a qzxqz", "lang": "en"}))).await;
    assert_eq!(json_of(&b)["text"], "a qzxqz");

    // Test endpoint input checks.
    let long = "a".repeat(10_001);
    for bad in [
        json!({"text": "x", "lang": "xx"}),
        json!({"text": long, "lang": "en"}),
        json!({"text": "x", "lang": "en", "rules": {"*": {"regex": [["[", ""]]}}}),
    ] {
        let (s, _, b) = send(&app, test(bad)).await;
        assert_envelope(s, &b, StatusCode::BAD_REQUEST, Some("invalid_request"));
    }

    // Save: built-in plus the token rule; the test endpoint uses it.
    let mut rules = builtin["rules"].clone();
    rules["*"]["replace"]
        .as_array_mut()
        .unwrap()
        .push(json!(["qzxqz", "Ābols"]));
    let (s, _, b) = send(&app, put(json!({"rules": rules}))).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let saved = json_of(&b);
    assert_eq!(saved["custom"], true);
    assert_eq!(saved["rules"], rules);
    let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(on_disk, rules);
    let (_, _, b) = send(&app, test(json!({"text": "a qzxqz", "lang": "lv"}))).await;
    assert_eq!(json_of(&b)["text"], "a Ābols");
    let (_, _, b) = send(&app, get("/api/normalizers")).await;
    assert_eq!(json_of(&b), saved);

    // Restore built-in: file gone, rule gone; deleting again is fine.
    for _ in 0..2 {
        let (s, _, b) = send(
            &app,
            Request::delete("/api/normalizers")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        assert_eq!(json_of(&b), builtin);
    }
    assert!(!file.exists());
    let (_, _, b) = send(&app, test(json!({"text": "a qzxqz", "lang": "lv"}))).await;
    assert_eq!(json_of(&b)["text"], "a qzxqz");
}

#[tokio::test]
async fn cloned_engine_through_the_router() {
    let (backend, _) = MockBackend::new(Duration::ZERO);
    let mut spec = mock_spec(VoiceKind::Cloned);
    spec.name = "mock-cloned";
    spec.languages.retain(|(c, _)| c != "na"); // no "na": a request without lang must still work
    let dir = common::TempDir::new("st-api");
    let config = Arc::new(config(dir.path()));
    let scheduler =
        tonic_studio::mock::spawn_once(Arc::new(spec), mock_cloned(&["Anna"]), move || {
            Ok(Box::new(backend) as Box<dyn SynthBackend>)
        });
    let engines = Engines::new(vec![scheduler]).unwrap();
    let jobs = JobManager::new(
        Db::open_in_memory().unwrap(),
        engines.clone(),
        config.clone(),
    );
    let st = AppState {
        config,
        styles: mock_styles(),
        cloned: vec![],
        engines,
        jobs,
        shutdown: Default::default(),
        activity: Default::default(),
        started: std::time::Instant::now(),
    };
    while st.engines.default().status() == EngineStatus::Loading {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let app = router(st);
    let (status, _, body) = send(&app, get("/api/engines")).await;
    assert_eq!(status, StatusCode::OK);
    let v = json_of(&body);
    assert_eq!(v.as_array().unwrap().len(), 1);
    let v = &v[0];
    assert_eq!(v["cloning"], true);
    assert_eq!(v["steps"], json!({"default": 10, "min": 1, "max": 100}));
    assert_eq!(v["chunk_chars"], json!({"min": 20, "max": 1000}));
    // A default engine other than Supertonic reports its own name.
    let (_, h) = send_json(&app, get("/v1/health")).await;
    assert_eq!(h["model"], "mock-cloned");
    let (_, _, body) = send(&app, get("/v1/styles")).await;
    assert_eq!(
        json_of(&body)["styles"],
        json!([{"name": "Anna", "engine": "mock-cloned", "kind": "cloned", "label": "Anna", "path": null}])
    );
    let (status, _, _) = send(
        &app,
        post_json(
            "/v1/audio/speech",
            json!({"input": "Hello there.", "voice": "alloy"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, ctype, _) = send(
        &app,
        post_json(
            "/v1/tts",
            json!({"text": "Hello there.", "voice": "Anna", "lang": "en"}),
        ),
    )
    .await;
    assert_eq!((status, ctype.as_str()), (StatusCode::OK, "audio/wav"));
    let (status, _, _) = send(
        &app,
        post_json("/v1/tts", json!({"text": "Hello there.", "voice": "Anna"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "no lang: the engine's own language");
    let (status, _, body) = send(
        &app,
        post_json("/v1/tts", json!({"text": "Hi", "voice": "M1"})),
    )
    .await;
    assert_envelope(
        status,
        &body,
        StatusCode::BAD_REQUEST,
        Some("unknown_voice"),
    );
}

async fn send_json(app: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let (status, _, body) = send(app, req).await;
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn model_endpoints_and_settings_apply_live() {
    let (_st, app, _dir) = ready().await;
    let (_, m) = send_json(&app, get("/api/models")).await;
    let m = &m[0];
    assert_eq!(
        (m["state"].as_str(), m["mode"].as_str()),
        (Some("ready"), Some("pinned"))
    );
    assert!(m["error"].is_null() && m["download_pct"].is_null());

    let (_, m) = send_json(&app, post_json("/api/models/mock/unload", json!({}))).await;
    assert_eq!(m["mode"], "pinned");
    loop {
        let (_, m) = send_json(&app, get("/api/models")).await;
        if m[0]["state"] == "unloaded" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    // Unloaded still reports "ok" and the next job loads the model.
    let (_, h) = send_json(&app, get("/v1/health")).await;
    assert_eq!(h["status"], "ok");
    let (status, _, _) = send(
        &app,
        post_json("/v1/tts", json!({"text": "hi", "voice": "M1"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let patch = |v: Value| {
        Request::patch("/api/models/mock")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string()))
            .unwrap()
    };
    let (status, s) = send_json(&app, patch(json!({"mode": "idle", "idle_minutes": 7}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (s["mode"].as_str(), s["idle_minutes"].as_u64()),
        (Some("idle"), Some(7))
    );
    let (_, m) = send_json(&app, get("/api/models")).await;
    let m = &m[0];
    assert_eq!(
        (m["mode"].as_str(), m["idle_minutes"].as_u64()),
        (Some("idle"), Some(7))
    );
    for bad in [
        json!({"idle_minutes": 0}),
        json!({"idle_minutes": 1441}),
        json!({"mode": "x"}),
    ] {
        let (status, _) = send_json(&app, patch(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn stats_without_child_has_null_child() {
    let (_st, app, _dir) = ready().await;
    let (status, _, body) = send(&app, get("/api/stats")).await;
    assert_eq!(status, StatusCode::OK);
    let v = json_of(&body);
    let v = &v["engines"][0];
    assert!(v["child"].is_null(), "{v}");
    assert_eq!(v["name"], "mock");
    let v = json_of(&body);
    assert!(v["server"]["footprint_mb"].as_f64().unwrap() > 0.0, "{v}");
    assert!(v["uptime_s"].is_u64(), "{v}");
}

#[tokio::test]
async fn failed_engine_answers_v1_with_its_load_failure_for_any_voice() {
    let prepare = Box::new(|_: &tonic_studio::engine_spec::Progress| anyhow::bail!("no network"));
    let (st, _dir) = state_prepared(Duration::ZERO, prepare);
    while st.engines.default().status() == EngineStatus::Loading {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let app = router(st);
    for voice in ["M3", "nope"] {
        let req = json!({"text": "Hi.", "voice": voice});
        let (s, _, b) = send(&app, post_json("/v1/tts", req)).await;
        assert_envelope(
            s,
            &b,
            StatusCode::INTERNAL_SERVER_ERROR,
            Some("inference_error"),
        );
        assert!(String::from_utf8_lossy(&b).contains("no network"));
    }
}

#[tokio::test]
async fn model_lost_is_503_with_its_code() {
    let (st, _dir) = state_backend(Box::new(|_| Ok(())), || Box::new(LostBackend));
    while st.engines.default().status() == EngineStatus::Loading {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let app = router(st);
    let (s, _, b) = send(&app, post_json("/v1/tts", json!({"text": "Hi."}))).await;
    assert_envelope(s, &b, StatusCode::SERVICE_UNAVAILABLE, Some("model_lost"));
}
