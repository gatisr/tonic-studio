//! `/api/transcribe` over HTTP on the mock state; the Whisper server is a local stub.
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use serde_json::Value;
use tower::ServiceExt;

use tonic_studio::api::{AppState, router};
use tonic_studio::config::Config;
use tonic_studio::db::Db;
use tonic_studio::documents::JobManager;
use tonic_studio::engine::SynthBackend;
use tonic_studio::engine_spec::VoiceKind;
use tonic_studio::engines::Engines;
use tonic_studio::mock::{MockBackend, mock_spec, mock_styles};

const BOUNDARY: &str = "XBOUNDARYX";
const MAX_UPLOAD: usize = 10 * 1024 * 1024;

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

async fn app() -> (AppState, Router) {
    let dir = std::env::temp_dir().join(format!("st-transcribe-{}", uuid::Uuid::new_v4()));
    let config = Arc::new(config(&dir));
    let styles = mock_styles();
    let backend = MockBackend::new(Duration::ZERO).0;
    let scheduler = tonic_studio::mock::spawn_once(
        Arc::new(mock_spec(VoiceKind::Styles)),
        styles.clone(),
        move || Ok(Box::new(backend) as Box<dyn SynthBackend>),
    );
    let engines = Engines::new(vec![scheduler]).unwrap();
    let jobs = JobManager::new(
        Db::open_in_memory().unwrap(),
        engines.clone(),
        config.clone(),
    );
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
    let app = router(st.clone());
    (st, app)
}

fn upload(fields: &[(&str, &str)], audio: Option<&[u8]>) -> Request<Body> {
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
    Request::post("/api/transcribe")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .unwrap()
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let b = to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

fn wav() -> Vec<u8> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut out = std::io::Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(&mut out, spec).unwrap();
    for i in 0..16_000 {
        w.write_sample(((i % 100) as i16) * 100).unwrap();
    }
    w.finalize().unwrap();
    out.into_inner()
}

fn configure(st: &AppState, url: &str) {
    for (k, v) in [("whisper_kind", "openai"), ("whisper_url", url)] {
        st.jobs.db.set_setting(k, v).unwrap();
    }
}

/// A server that answers every request with `status` and `body`, then closes.
async fn stub(status: &str, body: &'static str) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/audio/transcriptions", l.local_addr().unwrap());
    let status = status.to_string();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = vec![0; 65_536];
                let _ = s.read(&mut buf).await;
                let _ = s.write_all(reply.as_bytes()).await;
            });
        }
    });
    url
}

fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn bad_requests_are_400_or_413() {
    let (st, app) = app().await;
    let (s, _) = send(&app, upload(&[], None)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "missing audio");
    let big = vec![0u8; MAX_UPLOAD + 1];
    let (s, _) = send(&app, upload(&[], Some(&big))).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    let (s, v) = send(&app, upload(&[], Some(&wav()))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "not configured");
    assert_eq!(code(&v), "invalid_request");
    configure(&st, "http://127.0.0.1:1/v1/audio/transcriptions");
    let long = "x".repeat(65);
    let (s, _) = send(&app, upload(&[("language", &long)], Some(&wav()))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "language too long");
    let (s, _) = send(&app, upload(&[], Some(b"not a wav"))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "Invalid");
}

#[tokio::test]
async fn whisper_answers_pass_through_and_failures_are_502() {
    let (st, app) = app().await;
    configure(&st, &stub("200 OK", r#"{"text": " Sveiki. "}"#).await);
    let (s, v) = send(&app, upload(&[], Some(&wav()))).await;
    assert_eq!((s, v["text"].as_str()), (StatusCode::OK, Some("Sveiki.")));
    configure(&st, &stub("500 Internal Server Error", "boom").await);
    let (s, v) = send(&app, upload(&[], Some(&wav()))).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY);
    assert_eq!(code(&v), "bad_gateway");
}
