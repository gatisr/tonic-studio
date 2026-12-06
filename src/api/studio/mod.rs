//! Studio API (`/api/*`; documented by the `#[utoipa::path]` annotations, `GET /openapi.json`).
mod files;
mod jobs;
mod rules;

pub use files::*;
pub use jobs::*;
pub use rules::*;

use std::convert::Infallible;

use axum::Json;
use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_stream::wrappers::BroadcastStream;
use utoipa::ToSchema;

use super::error::{ApiError, BadRequest, ServerError, Unavailable};
use super::v1::{Synthesized, TtsRequest, engine_status, synthesize};
use super::{AppState, Binary};
use crate::documents::{JobEvent, JobSettings, check_settings};
use crate::preprocess::{self, LANGS};
use crate::scheduler::Priority;

pub const TAG: &str = "Studio";

type ApiResult<T> = Result<T, ApiError>;

/// Server defaults (from environment variables), supported languages and build info.
#[derive(Serialize, ToSchema)]
#[schema(example = json!({
    "default_lang": "en", "default_voice": "M3", "default_steps": 8, "default_speed": 1.0,
    "default_throttle_ms": 1500, "langs": ["ar", "bg", "cs", "en", "na"], "engine_status": "ok", "engine_error": null,
    "version": "1.3.0", "build_date": "2026-12-06",
    "repository": "https://github.com/gatisr/tonic-studio"
}))]
pub struct StudioConfig {
    /// `DEFAULT_LANG`.
    default_lang: String,
    /// `DEFAULT_VOICE`.
    default_voice: String,
    /// `DEFAULT_STEPS`.
    default_steps: u32,
    /// `DEFAULT_SPEED`.
    default_speed: f32,
    /// `DEFAULT_THROTTLE_MS`.
    default_throttle_ms: u64,
    /// Supported language codes; `na` = language-neutral.
    langs: &'static [&'static str],
    /// `loading`, `ok` or `error` (as `GET /v1/health`).
    engine_status: &'static str,
    /// Why the engine failed to load (only when `engine_status` is `error`).
    #[schema(example = json!(null))]
    engine_error: Option<String>,
    /// Server version.
    version: &'static str,
    /// Build date, UTC `YYYY-MM-DD`.
    build_date: &'static str,
    /// Source repository URL.
    repository: &'static str,
}

/// Studio defaults, engine status and build info
#[utoipa::path(get, path = "/api/config", tag = TAG, responses((status = 200, body = StudioConfig)))]
pub async fn config(State(st): State<AppState>) -> Json<StudioConfig> {
    let c = &st.config;
    Json(StudioConfig {
        default_lang: c.default_lang.clone(),
        default_voice: c.default_voice.clone(),
        default_steps: c.default_steps,
        default_speed: c.default_speed,
        default_throttle_ms: c.default_throttle_ms,
        langs: LANGS,
        engine_status: engine_status(&st),
        engine_error: match st.scheduler.status() {
            crate::scheduler::EngineStatus::Failed(m) => Some(m),
            _ => None,
        },
        version: env!("CARGO_PKG_VERSION"),
        build_date: env!("BUILD_DATE"),
        repository: env!("CARGO_PKG_REPOSITORY"),
    })
}

/// Missing fields use the server defaults (`GET /api/config`); send `{}` for all defaults.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[schema(example = json!({"voice": "M3", "lang": "en", "text": "Water leak detected in the kitchen.", "steps": 8, "speed": 1.0}))]
pub struct PreviewRequest {
    /// Default: `DEFAULT_VOICE`.
    voice: Option<String>,
    /// Default: `DEFAULT_LANG`.
    lang: Option<String>,
    /// Default: the language's `sample` text rule.
    text: Option<String>,
    /// Default: `DEFAULT_STEPS`.
    #[schema(minimum = 1, maximum = 50)]
    steps: Option<u32>,
    /// Default: `DEFAULT_SPEED`.
    #[schema(minimum = 0.7, maximum = 2.0)]
    speed: Option<f32>,
}

/// Voice preview
///
/// Short WAV sample of a voice. Runs at preview priority (after `/v1` requests, before document
/// chunks).
#[utoipa::path(post, path = "/api/preview", tag = TAG, request_body = PreviewRequest, responses(
    (status = 200, description = "WAV audio.", body = inline(Binary), content_type = "audio/wav"),
    BadRequest, ServerError, Unavailable,
))]
pub async fn preview(
    State(st): State<AppState>,
    Json(r): Json<PreviewRequest>,
) -> ApiResult<Synthesized> {
    let c = &st.config;
    let lang = r.lang.unwrap_or_else(|| c.default_lang.clone());
    let text = r
        .text
        .filter(|t| !t.trim().is_empty())
        .or_else(|| preprocess::sample_text(&lang))
        .ok_or_else(|| {
            ApiError::bad_request(format!(
                "no sample text for '{lang}': add one under Text rules, or send `text`"
            ))
        })?;
    // Same limits as document jobs (it previews their settings), not the wider `/v1` ones.
    let (steps, speed) = (
        r.steps.unwrap_or(c.default_steps),
        r.speed.unwrap_or(c.default_speed),
    );
    check_settings(&JobSettings {
        steps: Some(steps),
        speed: Some(speed),
        throttle_ms: None,
    })?;
    let req = TtsRequest {
        text,
        voice: Some(nonempty(r.voice).unwrap_or_else(|| c.default_voice.clone())),
        lang: Some(lang),
        steps: Some(steps),
        speed: Some(speed),
        response_format: Some("wav".into()),
        ..Default::default()
    };
    synthesize(&st, Priority::Preview, req).await
}

/// Studio settings (persisted).
#[derive(Debug, Serialize, ToSchema)]
pub struct Settings {
    /// "API first": `/v1` requests (Home Assistant etc.) go ahead of document chunks — they wait
    /// at most for the chunk being generated. `false`: they wait while a document is converting
    /// (announcements may time out during long conversions). Default `true`.
    api_priority: bool,
}

/// Fields to change; omitted fields stay as they are.
#[derive(Debug, Deserialize, ToSchema)]
#[schema(example = json!({"api_priority": false}))]
pub struct SettingsPatch {
    api_priority: Option<bool>,
}

fn settings(st: &AppState) -> Settings {
    Settings {
        api_priority: st.jobs.api_priority(),
    }
}

/// Studio settings
#[utoipa::path(get, path = "/api/settings", tag = TAG, responses((status = 200, body = Settings)))]
pub async fn get_settings(State(st): State<AppState>) -> Json<Settings> {
    Json(settings(&st))
}

/// Change Studio settings
#[utoipa::path(patch, path = "/api/settings", tag = TAG, request_body = SettingsPatch, responses(
    (status = 200, description = "The updated settings.", body = Settings), BadRequest, ServerError,
))]
pub async fn patch_settings(
    State(st): State<AppState>,
    Json(p): Json<SettingsPatch>,
) -> ApiResult<Json<Settings>> {
    if let Some(on) = p.api_priority {
        st.jobs.set_api_priority(on)?;
        tracing::info!("API priority {}", if on { "on" } else { "off" });
    }
    Ok(Json(settings(&st)))
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn sse_event(ev: &JobEvent) -> Option<Event> {
    match ev {
        JobEvent::Job(job) => Event::default().event("job").json_data(job).ok(),
        JobEvent::Deleted(id) => Event::default()
            .event("deleted")
            .json_data(json!({ "id": id }))
            .ok(),
    }
}

/// Live job events (SSE)
///
/// Server-Sent Events stream, then live events until the client disconnects or the server shuts
/// down. Keep-alive comments are sent periodically.
///
/// - `event: snapshot` / `data: {"jobs": [<JobView>...]}`: first event of every connection; the
///   complete current list (replace any local copy with it).
/// - `event: job` / `data: <JobView JSON>`: sent on every status or settings change and after
///   every finished chunk.
/// - `event: deleted` / `data: {"id": "<job id>"}`: the job was deleted.
///
/// A client that falls too far behind is disconnected; `EventSource` reconnects by itself and gets
/// a fresh snapshot.
#[utoipa::path(get, path = "/api/events", tag = TAG, responses(
    (status = 200, description = "Event stream.", body = String, content_type = "text/event-stream",
        example = json!("event: snapshot\ndata: {\"jobs\":[{\"id\":\"5f0c2d1e-...\",\"status\":\"queued\"}]}\n\nevent: job\ndata: {\"id\":\"5f0c2d1e-...\",\"status\":\"running\",\"done_chunks\":40}\n\nevent: deleted\ndata: {\"id\":\"5f0c2d1e-...\"}\n\n")),
    ServerError,
))]
pub async fn events(
    State(st): State<AppState>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let rx = st.jobs.subscribe(); // subscribe before listing so nothing is missed
    let jobs = st.jobs.clone();
    let list = tokio::task::spawn_blocking(move || jobs.list()).await??;
    let snapshot = Event::default()
        .event("snapshot")
        .json_data(json!({ "jobs": list }))
        .ok();
    // Lagged → end the stream: the client reconnects and resyncs from a new snapshot.
    let live = BroadcastStream::new(rx)
        .take_while(|r| std::future::ready(r.is_ok()))
        .filter_map(|r| std::future::ready(r.ok().as_ref().and_then(sse_event)));
    let events = futures::stream::iter(snapshot)
        .chain(live)
        .map(Ok)
        .take_until(st.shutdown.clone().cancelled_owned());
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}
