//! Several engines at once: a Styles engine (`mock`, the default) and a Cloned one
//! (`mock-cloned`, other rate, steps and languages), each with its own scheduler.
mod common;

use std::path::Path;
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
use tonic_studio::engine_spec::{StepRange, VoiceKind};
use tonic_studio::engines::Engines;
use tonic_studio::mock::{MockLogs, mock_cloned, mock_engine, mock_spec, mock_styles};
use tonic_studio::scheduler::EngineStatus;
use tonic_studio::voices::VoiceLookup;
use tonic_studio::voices::store::ClonedStore;

const RATE_A: u32 = 44_100;
const RATE_B: u32 = 24_000;
const STEPS_B: StepRange = StepRange {
    default: 16,
    min: 4,
    max: 32,
};
const CHUNK_CHARS_B: std::ops::RangeInclusive<usize> = 20..=250;
const BOUNDARY: &str = "XBOUNDARYX";

struct Rig {
    app: Router,
    st: AppState,
    a: MockLogs,
    b: MockLogs,
    _dir: common::TempDir,
}

fn config(dir: &Path) -> Config {
    Config {
        host: "127.0.0.1".into(),
        port: 0,
        models_dir: dir.join("models"),
        model_url: None,
        data_dir: dir.join("data"),
        output_dir: dir.join("output"),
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
    }
}

fn spec_a() -> tonic_studio::engine_spec::EngineSpec {
    mock_spec(VoiceKind::Styles)
}

fn spec_b() -> tonic_studio::engine_spec::EngineSpec {
    let mut s = mock_spec(VoiceKind::Cloned);
    s.name = "mock-cloned";
    s.sample_rate = RATE_B;
    s.steps = STEPS_B;
    s.chunk_chars = CHUNK_CHARS_B;
    s.languages = [("en", "English"), ("na", "Neutral")]
        .map(|(c, n)| (c.into(), n.into()))
        .to_vec();
    s
}

async fn rig(b_step_delay: Duration) -> Rig {
    let dir = common::TempDir::new("st-engines");
    let config = Arc::new(config(dir.path()));
    let styles = mock_styles();
    let store = ClonedStore::load(config.data_dir.join("voices"), "mock-cloned");
    let (sa, a) = mock_engine(spec_a(), styles.clone(), Duration::ZERO);
    let (sb, b) = mock_engine(spec_b(), Arc::new(store.clone()), b_step_delay);
    store.attach(sb.clone());
    let engines = Engines::new(vec![sa, sb]).unwrap();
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
    let app = router(st.clone());
    Rig {
        app,
        st,
        a,
        b,
        _dir: dir,
    }
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, Vec<u8>) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (status, body.to_vec())
}

fn json_of(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap()
}

fn req(method: &str, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn get(uri: &str) -> Request<Body> {
    Request::get(uri).body(Body::empty()).unwrap()
}

/// Sample rate in the header of a WAV.
fn wav_rate(wav: &[u8]) -> u32 {
    u32::from_le_bytes(wav[24..28].try_into().unwrap())
}

fn calls(log: &Mutex<Vec<u32>>) -> Vec<u32> {
    log.lock().unwrap().clone()
}

fn wav24(secs: u32) -> Vec<u8> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 24_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut out = std::io::Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(&mut out, spec).unwrap();
    for i in 0..24_000 * secs {
        w.write_sample(((i % 100) as i16) * 100).unwrap();
    }
    w.finalize().unwrap();
    out.into_inner()
}

fn clone_request(name: &str) -> Request<Body> {
    let mut body = Vec::new();
    for (k, v) in [("name", name), ("language", "en"), ("ref_text", "Hello.")] {
        let part =
            format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n");
        body.extend(part.into_bytes());
    }
    body.extend(format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"audio\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\n").into_bytes());
    body.extend(wav24(3));
    body.extend(format!("\r\n--{BOUNDARY}--\r\n").into_bytes());
    Request::post("/api/voices")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .unwrap()
}

/// Creates the cloned voice "Anna" in the cloning engine; returns its id.
async fn clone_anna(r: &Rig) -> String {
    let (s, b) = send(&r.app, clone_request("Anna")).await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    json_of(&b)["id"].as_str().unwrap().to_string()
}

async fn tts(r: &Rig, body: Value) -> (StatusCode, Vec<u8>) {
    send(&r.app, req("POST", "/v1/tts", body)).await
}

#[tokio::test]
async fn routes_by_voice() {
    let r = rig(Duration::ZERO).await;
    let anna = clone_anna(&r).await;
    let (s, wav) = tts(&r, json!({"text": "Hi.", "voice": "M2", "lang": "en"})).await;
    assert_eq!((s, wav_rate(&wav)), (StatusCode::OK, RATE_A));
    assert_eq!((calls(&r.a.1).len(), calls(&r.b.1).len()), (1, 0));
    let (s, wav) = tts(&r, json!({"text": "Hi.", "voice": anna, "lang": "en"})).await;
    assert_eq!((s, wav_rate(&wav)), (StatusCode::OK, RATE_B));
    assert_eq!((calls(&r.a.1).len(), calls(&r.b.1).len()), (1, 1));
    // OpenAI speech: the alias maps to a built-in style of the Styles engine.
    let (s, _) = send(
        &r.app,
        req(
            "POST",
            "/v1/audio/speech",
            json!({"input": "Hi.", "voice": "nova"}),
        ),
    )
    .await;
    assert_eq!((s, calls(&r.a.1).len()), (StatusCode::OK, 2));
    let (s, b) = tts(&r, json!({"text": "Hi.", "voice": "Nobody"})).await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "{}",
        String::from_utf8_lossy(&b)
    );
    assert_eq!(json_of(&b)["error"]["code"], "unknown_voice");
}

#[tokio::test]
async fn steps_default_and_clamp_per_engine() {
    let r = rig(Duration::ZERO).await;
    let anna = clone_anna(&r).await;
    for (voice, steps) in [
        ("M1", None),
        ("M1", Some(1)),
        (&*anna, None),
        (&*anna, Some(1)),
        (&*anna, Some(100)),
    ] {
        let mut body = json!({"text": "Hi.", "voice": voice, "lang": "en"});
        if let Some(n) = steps {
            body["steps"] = json!(n);
        }
        assert_eq!(tts(&r, body).await.0, StatusCode::OK);
    }
    assert_eq!(calls(&r.a.1), [10, 1]);
    assert_eq!(calls(&r.b.1), [16, 4, 32]);
}

#[tokio::test]
async fn studio_defaults_per_engine() {
    let r = rig(Duration::ZERO).await;
    let anna = clone_anna(&r).await;
    for voice in ["M1", &anna] {
        let (s, _) = send(
            &r.app,
            req(
                "POST",
                "/api/preview",
                json!({"voice": voice, "lang": "en"}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
    }
    // DEFAULT_STEPS (2) for the default engine, the engine's own default for the other.
    assert_eq!((calls(&r.a.1), calls(&r.b.1)), (vec![2], vec![16]));
}

#[tokio::test]
async fn language_unsupported_by_the_voice_engine() {
    let r = rig(Duration::ZERO).await;
    let anna = clone_anna(&r).await;
    let (s, _) = tts(&r, json!({"text": "Hallo.", "voice": "M1", "lang": "de"})).await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = tts(&r, json!({"text": "Hallo.", "voice": anna, "lang": "de"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let msg = json_of(&b)["error"]["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        msg.contains("unsupported lang 'de'") && msg.contains("mock-cloned"),
        "{msg}"
    );
    let job = json!({"text": "Hallo.", "voice": anna, "lang": "de"});
    assert_eq!(
        send(&r.app, req("POST", "/api/jobs", job)).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn batch_uses_each_items_engine() {
    let r = rig(Duration::ZERO).await;
    let anna = clone_anna(&r).await;
    let items = json!({"items": [
        {"text": "One.", "voice": "M1", "lang": "en"},
        {"text": "Two.", "voice": anna, "lang": "en"},
    ]});
    let (s, b) = send(&r.app, req("POST", "/v1/tts/batch", items)).await;
    assert_eq!(s, StatusCode::OK);
    let rates: Vec<u64> = json_of(&b)["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["sample_rate"].as_u64().unwrap())
        .collect();
    assert_eq!(rates, [u64::from(RATE_A), u64::from(RATE_B)]);
    assert_eq!((calls(&r.a.1).len(), calls(&r.b.1).len()), (1, 1));
}

#[tokio::test]
async fn health_styles_and_default_voice() {
    let r = rig(Duration::ZERO).await;
    let anna = clone_anna(&r).await;
    let (_, b) = send(&r.app, get("/v1/health")).await;
    let h = json_of(&b);
    assert_eq!(
        (&h["voices_loaded"], &h["sample_rate"]),
        (&json!(10), &json!(RATE_A))
    );
    let (_, b) = send(&r.app, get("/v1/styles")).await;
    let list = json_of(&b)["styles"].as_array().unwrap().clone();
    let of = |e: &str| list.iter().filter(|v| v["engine"] == e).count();
    assert_eq!((of("mock"), of("mock-cloned")), (10, 1));
    // Without `voice`: M1 (Supertonic) until the setting names a voice of the other engine.
    let (_, wav) = tts(&r, json!({"text": "Hi.", "lang": "en"})).await;
    assert_eq!(wav_rate(&wav), RATE_A);
    let patch = req("PATCH", "/api/settings", json!({"default_voice": anna}));
    assert_eq!(send(&r.app, patch).await.0, StatusCode::OK);
    let (_, wav) = tts(&r, json!({"text": "Hi.", "lang": "en"})).await;
    assert_eq!(wav_rate(&wav), RATE_B);
}

#[tokio::test]
async fn document_job_with_a_cloned_voice() {
    let r = rig(Duration::ZERO).await;
    let anna = clone_anna(&r).await;
    let job = json!({"text": "First sentence. Second sentence.", "voice": anna, "lang": "en"});
    let (s, b) = send(&r.app, req("POST", "/api/jobs", job)).await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    let v = json_of(&b);
    assert_eq!(v["steps"], 16, "the voice engine's default");
    let uri = format!("/api/jobs/{}", v["id"].as_str().unwrap());
    for _ in 0..500 {
        let (_, b) = send(&r.app, get(&uri)).await;
        if json_of(&b)["status"] == "completed" {
            assert!(calls(&r.a.1).is_empty() && calls(&r.b.1).iter().all(|s| *s == 16));
            assert!(!calls(&r.b.1).is_empty());
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the document did not complete");
}

#[tokio::test]
async fn name_collision_is_409() {
    let r = rig(Duration::ZERO).await;
    // A cloned voice named like a style of the other engine.
    let (s, _) = send(&r.app, clone_request("M1")).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let id = clone_anna(&r).await;
    // A style named like a cloned voice.
    let (s, _) = send(
        &r.app,
        req("POST", "/v1/styles/import", json!({"name": id})),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    // Deleting goes to the owner of the voice.
    let del = |n: &str| {
        Request::delete(format!("/api/voices/{n}"))
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(send(&r.app, del(&id)).await.0, StatusCode::NO_CONTENT);
    assert!(r.st.engines.for_voice(&id).is_none() && r.st.engines.for_voice("M1").is_some());
}

#[tokio::test]
async fn startup_checks() {
    let cloned = || mock_cloned(&[]) as Arc<dyn VoiceLookup>;
    let one = |name: &'static str, kind| {
        let mut s = mock_spec(kind);
        s.name = name;
        mock_engine(s, cloned(), Duration::ZERO).0
    };
    assert!(Engines::new(vec![]).is_err(), "no engines");
    let two_cloned = Engines::new(vec![
        one("a", VoiceKind::Cloned),
        one("b", VoiceKind::Cloned),
    ]);
    assert!(two_cloned.is_err(), "two Cloned engines");
    let same = Engines::new(vec![
        one("a", VoiceKind::Styles),
        one("a", VoiceKind::Cloned),
    ]);
    assert!(same.is_err(), "duplicate names");
    let ok = Engines::new(vec![
        one("a", VoiceKind::Styles),
        one("b", VoiceKind::Cloned),
    ])
    .unwrap();
    assert!(ok.by_name("b").is_some() && ok.cloning().is_some() && ok.default().spec().name == "a");
    // serve_with refuses before it touches anything.
    let dir = common::TempDir::new("st-engines");
    let cfg = config(dir.path());
    assert!(tonic_studio::api::serve_with(cfg, vec![]).await.is_err());
    let cfg = config(dir.path());
    let specs = vec![mock_spec(VoiceKind::Cloned), spec_b()];
    assert!(tonic_studio::api::serve_with(cfg, specs).await.is_err());
}

#[tokio::test]
async fn engines_run_in_parallel() {
    let r = rig(Duration::from_millis(100)).await;
    let anna = clone_anna(&r).await;
    // 20 steps x 100 ms in the cloning engine.
    let slow = tokio::spawn({
        let app = r.app.clone();
        async move {
            let body = json!({"text": "Hi.", "voice": anna, "lang": "en", "steps": 20});
            let t = Instant::now();
            (
                send(&app, req("POST", "/v1/tts", body)).await.0,
                t.elapsed(),
            )
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let t = Instant::now();
    let (s, _) = tts(&r, json!({"text": "Hi.", "voice": "M1", "lang": "en"})).await;
    let fast = t.elapsed();
    assert_eq!(s, StatusCode::OK);
    assert!(!slow.is_finished(), "the slow job must still run");
    let (s, slow_time) = slow.await.unwrap();
    assert_eq!(s, StatusCode::OK);
    assert!(fast < slow_time / 2, "{fast:?} vs {slow_time:?}");
}

#[tokio::test]
async fn job_steps_clamp_to_the_voice_engine_range() {
    let r = rig(Duration::ZERO).await;
    let anna = clone_anna(&r).await;
    let job = json!({"text": "Hello there.", "voice": anna, "lang": "en", "steps": 50});
    let (s, b) = send(&r.app, req("POST", "/api/jobs", job)).await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    let v = json_of(&b);
    assert_eq!(v["steps"], STEPS_B.max, "create clamps to the engine max");
    let uri = format!("/api/jobs/{}", v["id"].as_str().unwrap());
    let (s, b) = send(&r.app, req("PATCH", &uri, json!({"steps": 1}))).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    assert_eq!(
        json_of(&b)["steps"],
        STEPS_B.min,
        "PATCH clamps to the engine min"
    );
    // Not returning with the job running: the worker would recreate the removed temp dir.
    send(&r.app, req("POST", &format!("{uri}/pause"), json!({}))).await;
    while json_of(&send(&r.app, get(&uri)).await.1)["status"] != "paused" {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// `api_priority` off: a document converting on the cloning engine doesn't hold up `/v1` on the
/// other engine, but one on the same engine still does.
#[tokio::test]
async fn api_priority_off_waits_only_for_the_same_engine() {
    let r = rig(Duration::from_millis(100)).await;
    let anna = clone_anna(&r).await;
    r.st.jobs.set_api_priority(false).unwrap();
    let text = "Another sentence here. ".repeat(40);
    let job = json!({"text": text, "voice": anna, "lang": "en", "steps": 8});
    let (s, _) = send(&r.app, req("POST", "/api/jobs", job)).await;
    assert_eq!(s, StatusCode::CREATED);
    while r.st.jobs.converting().is_none() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let t = Instant::now();
    let (s, _) = tts(&r, json!({"text": "Hi.", "voice": "M1", "lang": "en"})).await;
    assert_eq!(s, StatusCode::OK);
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    let t = Instant::now();
    let same = tts(&r, json!({"text": "Hi.", "voice": anna, "lang": "en"}));
    assert!(
        tokio::time::timeout(Duration::from_millis(600), same)
            .await
            .is_err()
    );
    assert!(t.elapsed() >= Duration::from_millis(600));
}

/// An edited chunk obeys the job voice engine's own chunk length limit, not only the global one.
#[tokio::test]
async fn edited_chunk_respects_the_voice_engines_limit() {
    let r = rig(Duration::from_millis(300)).await;
    let anna = clone_anna(&r).await;
    let text = "Another sentence here. ".repeat(20);
    let job = json!({"text": text, "voice": anna, "lang": "en"});
    let (_, b) = send(&r.app, req("POST", "/api/jobs", job)).await;
    let uri = format!("/api/jobs/{}", json_of(&b)["id"].as_str().unwrap());
    send(&r.app, req("POST", &format!("{uri}/pause"), json!({}))).await;
    while json_of(&send(&r.app, get(&uri)).await.1)["status"] != "paused" {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let long = "a".repeat(*CHUNK_CHARS_B.end() + 1);
    let (s, _) = send(
        &r.app,
        req("PATCH", &format!("{uri}/chunks/0"), json!({"text": long})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

/// `/v1` reads the default voice from memory: a setting written behind the cache's back is not
/// seen (a DB read here would stall `/v1` behind a long write transaction).
#[tokio::test]
async fn v1_default_voice_comes_from_the_cache_not_the_db() {
    let r = rig(Duration::ZERO).await;
    let anna = clone_anna(&r).await;
    r.st.jobs.db.set_setting("default_voice", &anna).unwrap();
    let (_, wav) = tts(&r, json!({"text": "Hi.", "lang": "en"})).await;
    assert_eq!(wav_rate(&wav), RATE_A);
    r.st.jobs.set_default_voice(&anna).unwrap();
    let (_, wav) = tts(&r, json!({"text": "Hi.", "lang": "en"})).await;
    assert_eq!(wav_rate(&wav), RATE_B);
}

/// `/v1/tts` caps its chunks to the voice engine's own `chunk_chars`, whatever the caller asks.
#[tokio::test]
async fn v1_chunks_are_capped_to_the_voice_engines_limit() {
    let r = rig(Duration::ZERO).await;
    let anna = clone_anna(&r).await;
    let text = "Another sentence here. ".repeat(100);
    for extra in [json!({}), json!({"max_chunk_length": 1000})] {
        r.b.0.lock().unwrap().clear();
        let mut body = json!({"text": text, "voice": anna, "lang": "en"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let (s, _) = tts(&r, body).await;
        assert_eq!(s, StatusCode::OK);
        let chunks = r.b.0.lock().unwrap().clone();
        assert!(chunks.len() > 1, "{extra}: not chunked");
        let longest = chunks.iter().map(|c| c.chars().count()).max().unwrap();
        assert!(
            longest <= *CHUNK_CHARS_B.end(),
            "{extra}: chunk of {longest} chars"
        );
    }
}
