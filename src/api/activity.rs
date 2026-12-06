//! Recent API calls, kept in memory in a bounded buffer: once full, the oldest entry drops off,
//! so the log never grows without limit (and is empty again after a restart).
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{Method, header};
use axum::middleware::Next;
use axum::response::Response;
use serde::Serialize;
use utoipa::ToSchema;

use super::AppState;

pub const CAPACITY: usize = 500;

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Entry {
    /// Increasing per entry; lets clients spot new entries.
    #[schema(example = 42)]
    pub id: u64,
    /// Unix milliseconds.
    pub ts_ms: u64,
    #[schema(example = "POST")]
    pub method: String,
    #[schema(example = "/v1/tts")]
    pub path: String,
    #[schema(example = 200)]
    pub status: u16,
    /// Time until the response headers (whole synthesis for `/v1/tts`).
    #[schema(example = 850)]
    pub duration_ms: u64,
    /// User-Agent (e.g. Home Assistant's aiohttp vs a browser), truncated.
    pub client: Option<String>,
    /// Error message for 4xx/5xx responses.
    #[schema(example = "job or chunk not found")]
    pub error: Option<String>,
    /// Length of the synthesized audio, for speech responses.
    #[schema(example = 5340)]
    pub audio_ms: Option<u64>,
}

/// Response extension a speech handler sets so the log can show the audio length.
#[derive(Clone, Copy)]
pub struct AudioMs(pub u64);

/// Last assigned id + entries.
#[derive(Debug, Default)]
pub struct ActivityLog(Mutex<(u64, VecDeque<Entry>)>);

impl ActivityLog {
    /// Assigns the next id, overwriting `e.id`.
    fn push(&self, mut e: Entry) {
        if let Ok(mut g) = self.0.lock() {
            let (last, q) = &mut *g;
            *last += 1;
            e.id = *last;
            if q.len() >= CAPACITY {
                q.pop_front();
            }
            q.push_back(e);
        }
    }

    /// Newest first.
    pub fn recent(&self) -> Vec<Entry> {
        self.0
            .lock()
            .map(|g| g.1.iter().rev().cloned().collect())
            .unwrap_or_default()
    }
}

/// Every `/v1` call except health polling, every `/api` change, and any `/v1` or `/api` error
/// (helpers that change nothing: server errors only).
/// Reads (`GET /api/...`: listings, audio, SSE) and static files (incl. browser probes such as
/// `/.well-known/...` 404s) would only drown the log.
fn worth_logging(method: &Method, path: &str, status: u16) -> bool {
    let (v1, api) = (path.starts_with("/v1/"), path.starts_with("/api/"));
    // Studio helpers called while typing or picking (Try it, voice preview, file parse) change
    // nothing; their 4xx (a half-typed regex) would flood the log and evict real API calls.
    let scratch = matches!(
        path,
        "/api/normalizers/test" | "/api/preview" | "/api/parse"
    );
    (v1 || api)
        && (status >= 500
            || !scratch
                && (status >= 400
                    || (v1 && path != "/v1/health")
                    || (api && method != Method::GET)))
}

pub async fn record(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let (method, path) = (req.method().clone(), req.uri().path().to_string());
    let client = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(80).collect());
    // The Studio page's own reads (voice list etc.) would add a row per page load: skip them.
    let own_page_read = method == Method::GET && super::from_own_page(req.headers()) == Some(true);
    let t0 = Instant::now();
    let mut res = next.run(req).await;
    let status = res.status().as_u16();
    if worth_logging(&method, &path, status) && !(own_page_read && status < 400) {
        let duration_ms = t0.elapsed().as_millis() as u64;
        let mut error = None;
        // Only error bodies: success bodies may be audio streams or SSE.
        if status >= 400 {
            (res, error) = error_message(res).await;
        }
        st.activity.push(Entry {
            id: 0,
            ts_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            method: method.to_string(),
            path: path.chars().take(200).collect(), // URIs may be ~64 KB
            status,
            duration_ms,
            client,
            error,
            audio_ms: res.extensions().get::<AudioMs>().map(|a| a.0),
        });
    }
    res
}

/// `error.message` from the JSON envelope (truncated), plus the response rebuilt from the read
/// bytes. Never fails: an unreadable or non-envelope body just yields `None`.
async fn error_message(res: Response) -> (Response, Option<String>) {
    let (mut parts, body) = res.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH); // recomputed from the new body
    // shortcut: an error body over 16 KiB is dropped (envelopes are tiny), stream it if that changes.
    let bytes = to_bytes(body, 16 * 1024).await.unwrap_or_default();
    let message = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| {
            v["error"]["message"]
                .as_str()
                .map(|m| m.chars().take(300).collect())
        });
    (Response::from_parts(parts, Body::from(bytes)), message)
}

#[derive(Serialize, ToSchema)]
pub struct ActivityList {
    #[schema(example = 500)]
    capacity: usize,
    /// Newest first.
    entries: Vec<Entry>,
}

/// Recent API calls
///
/// In-memory, bounded log of the last 500 API calls (oldest dropped first, cleared on restart).
/// Logged: every `/v1` call except `/v1/health`, every non-GET `/api` call, and every `/v1`/`/api` error
/// response; not the successful GETs of the Studio page itself (its `Referer` matches `Host`).
#[utoipa::path(get, path = "/api/logs", tag = super::studio::TAG, operation_id = "list_logs",
    responses((status = 200, body = ActivityList)))]
pub async fn list(State(st): State<AppState>) -> Json<ActivityList> {
    Json(ActivityList {
        capacity: CAPACITY,
        entries: st.activity.recent(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_and_newest_first() {
        let log = ActivityLog::default();
        for i in 0..CAPACITY + 10 {
            log.push(Entry {
                id: 0,
                ts_ms: i as u64,
                method: "POST".into(),
                path: "/v1/tts".into(),
                status: 200,
                duration_ms: 1,
                client: None,
                error: None,
                audio_ms: None,
            });
        }
        let r = log.recent();
        assert_eq!(r.len(), CAPACITY);
        assert_eq!(r[0].ts_ms, (CAPACITY + 9) as u64);
        assert_eq!(r[CAPACITY - 1].ts_ms, 10, "oldest 10 dropped");
        assert_eq!(
            r[0].id,
            (CAPACITY + 10) as u64,
            "ids keep counting past eviction"
        );
        assert_eq!(r[CAPACITY - 1].id, 11);
    }

    #[test]
    fn filter() {
        assert!(worth_logging(&Method::POST, "/v1/tts", 200));
        assert!(!worth_logging(&Method::GET, "/v1/health", 200));
        assert!(worth_logging(&Method::POST, "/api/jobs", 201));
        assert!(!worth_logging(&Method::GET, "/api/jobs", 200));
        assert!(worth_logging(&Method::GET, "/api/jobs/x", 404));
        assert!(!worth_logging(&Method::GET, "/app.js", 200));
        assert!(!worth_logging(&Method::POST, "/api/normalizers/test", 400));
        assert!(worth_logging(&Method::POST, "/api/preview", 503));
        assert!(
            !worth_logging(&Method::GET, "/.well-known/x.json", 404),
            "browser probe"
        );
        assert!(worth_logging(&Method::GET, "/v1/health", 503));
    }
}
