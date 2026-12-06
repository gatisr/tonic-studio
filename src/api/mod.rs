//! HTTP server: `/v1/*` (drop-in supertonic serve) + `/api/*` (studio) + `/` UI.
pub mod activity;
pub mod error;
pub mod studio;
pub mod v1;

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Context;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequest, Multipart, Request, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router, middleware};
use tokio_util::sync::CancellationToken;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa_axum::router::{OpenApiRouter, UtoipaMethodRouterExt};
use utoipa_axum::routes;

use crate::config::Config;
use crate::db::Db;
use crate::documents::JobManager;
use crate::engine::{OnnxBackend, SynthBackend};
use crate::scheduler::Scheduler;
use crate::styles::StyleStore;
use error::ApiError;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub styles: Arc<StyleStore>,
    pub scheduler: Scheduler,
    pub jobs: Arc<JobManager>,
    /// Cancelled on shutdown so long-lived SSE streams end and graceful shutdown completes.
    pub shutdown: CancellationToken,
    pub activity: Arc<activity::ActivityLog>,
}

const MB: usize = 1024 * 1024;

/// Raw bytes.
// Spec-only: the body type of binary responses (audio, ZIP) and multipart file fields.
#[derive(utoipa::ToSchema)]
#[schema(value_type = String, format = Binary)]
#[allow(dead_code)]
pub struct Binary(Vec<u8>);

/// Spec metadata; paths and schemas come from the `#[utoipa::path]` handlers in [`router`].
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Tonic Studio API",
        description = "Supertonic 3 TTS server: the `supertonic serve` v1 API (wire-compatible with \
v1.3.1, plus an OpenAI-shaped `/v1/audio/speech`; used by the Home Assistant TTS integration) and \
the document studio API of the embedded web UI, which turns long texts (pasted text, `.epub`, \
`.docx`, `.txt`, `.md`) into one chaptered MP3 with a background job queue.

All paths are relative to wherever the app is served (also behind Home Assistant ingress / \
reverse-proxy sub-paths). No authentication; browser pages of other sites may only call the \
speech endpoints (`/v1/tts`, `/v1/tts/batch`, `/v1/audio/speech`), other writes from them get \
403 `forbidden`, as does any request whose `Host` is a public DNS name not in \
`ALLOWED_HOSTS`. Every 4xx/5xx on `/v1/*` and `/api/*` uses the \
`Error` envelope. WAV is 44.1 kHz 16-bit mono PCM; `/v1` MP3 is 128 kbps, studio documents use \
the job's `bitrate_kbps`.",
        license(name = "MIT", identifier = "MIT"),
    ),
    external_docs(url = "https://github.com/gatisr/tonic-studio", description = "Source code"),
    components(schemas(error::ErrorBody)), // referenced by the shared error responses
    security(()), // no authentication
    servers((url = ".", description = "The host and path this document is served from")),
    tags(
        (name = v1::TAG, description = "`supertonic serve` compatible text-to-speech endpoints, \
voice styles and an OpenAI speech alias. Requests run at realtime priority, ahead of document jobs."),
        (name = studio::TAG, description = "Document studio: create long-form TTS jobs, control \
them (pause, resume, finish partially, edit or skip stuck chunks), follow progress over SSE and \
download the chaptered MP3."),
    ),
)]
struct ApiDoc;

/// Full router (used by `serve` and by integration tests with a mock backend).
/// Routes are registered from their `#[utoipa::path]` annotations, so each one is in the
/// OpenAPI spec served at `GET /openapi.json`.
pub fn router(state: AppState) -> Router {
    let upload = DefaultBodyLimit::max(200 * MB);
    let (api, spec) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(v1::health))
        .routes(routes!(v1::styles))
        .routes(routes!(v1::import_style).layer(DefaultBodyLimit::max(10 * MB)))
        .routes(routes!(v1::tts))
        .routes(routes!(v1::speech))
        .routes(routes!(v1::batch))
        .routes(routes!(studio::config))
        .routes(routes!(studio::preview))
        .routes(routes!(studio::parse).layer(upload))
        .routes(routes!(studio::events))
        .routes(routes!(studio::list_jobs, studio::create_job).layer(upload))
        .routes(routes!(
            studio::get_job,
            studio::update_job,
            studio::delete_job
        ))
        .routes(routes!(studio::pause))
        .routes(routes!(studio::resume))
        .routes(routes!(studio::finish_partial))
        .routes(routes!(studio::list_chunks))
        .routes(routes!(studio::edit_chunk))
        .routes(routes!(studio::skip_chunk))
        .routes(routes!(studio::chunk_audio))
        .routes(routes!(studio::stream))
        .routes(routes!(studio::download))
        .routes(routes!(studio::chapters_zip))
        .routes(routes!(activity::list))
        .routes(routes!(studio::list_files))
        .routes(routes!(studio::download_file, studio::delete_file))
        .routes(routes!(studio::delete_voice))
        .routes(routes!(studio::move_to_front))
        .routes(routes!(studio::get_settings, studio::patch_settings))
        .routes(routes!(
            studio::get_normalizers,
            studio::put_normalizers,
            studio::delete_normalizers
        ))
        .routes(routes!(studio::test_normalizers))
        .layer(middleware::map_response(error::envelope))
        .split_for_parts();
    api.route(
        "/openapi.json",
        get(move || std::future::ready(Json(spec.clone()))),
    )
    .fallback(fallback)
    // inside `record`: rejections are logged too
    .layer(middleware::from_fn_with_state(state.clone(), guard))
    .layer(middleware::from_fn_with_state(
        state.clone(),
        activity::record,
    ))
    .with_state(state)
    // Other sites' pages may call only the speech endpoints; the rest (voice paths, jobs) stays
    // unreadable to them.
    .layer(
        CorsLayer::permissive()
            .allow_origin(AllowOrigin::predicate(|_, req| is_public(req.uri.path()))),
    )
    .layer(TraceLayer::new_for_http())
}

/// Whether a browser request comes from a page of this server: its `Origin` (sent on every
/// cross-origin request and on same-origin writes), else its `Referer`, against `Host`. Never
/// `X-Forwarded-Host`: a page may send that header to `/v1` after a CORS preflight. `None`: not
/// from a page (curl, Home Assistant). Not `Sec-Fetch-Site`: browsers send it only to https and
/// localhost.
pub(crate) fn from_own_page(h: &HeaderMap) -> Option<bool> {
    let src = h.get(header::ORIGIN).or_else(|| h.get(header::REFERER))?;
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok());
    let src = src.to_str().ok().and_then(|s| s.parse::<Uri>().ok());
    // `Origin: null` (sandboxed frames, file://) has no authority, and no host can't match: foreign.
    Some(src.is_some_and(|u| {
        u.authority()
            .zip(host)
            .is_some_and(|(a, h)| a.as_str().eq_ignore_ascii_case(h))
    }))
}

/// DNS-rebinding guard: a site whose name its owner re-points at this server is same-origin, so
/// only names that public DNS can't hand out are trusted (IP addresses, `localhost`, single-label
/// names, `.localhost`, `.local`, `.lan`, `.home.arpa`, `.internal`), plus `ALLOWED_HOSTS`
/// (`*` = any).
fn host_allowed(host: &str, allowed: &[String]) -> bool {
    let Ok(authority) = host.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    let name = authority
        .host()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    name.parse::<std::net::IpAddr>().is_ok()
        || !name.contains('.')
        || [".localhost", ".local", ".lan", ".home.arpa", ".internal"]
            .iter()
            .any(|s| name.ends_with(s))
        || allowed.iter().any(|a| a == "*" || *a == name)
}

/// The stateless speech endpoints, open to other sites (CORS and the CSRF guard).
fn is_public(path: &str) -> bool {
    matches!(path, "/v1/tts" | "/v1/tts/batch" | "/v1/audio/speech")
}

/// No auth, so two guards. Host: see [`host_allowed`] (requests without `Host`, e.g. HTTP/1.0
/// tools, pass). CSRF: other pages (other sites, or other ports of the same host) must not change
/// state (jobs, files, rules, custom voices); only the stateless TTS endpoints accept their writes.
async fn guard(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if let Some(host) = req.headers().get(header::HOST) {
        let host = host.to_str().unwrap_or_default();
        if !host_allowed(host, &st.config.allowed_hosts) {
            let msg = format!(
                "The host name in '{host}' is not allowed. Add the name (without port) to \
                 ALLOWED_HOSTS and restart."
            );
            if !(path.starts_with("/v1/") || path.starts_with("/api/")) {
                return (StatusCode::FORBIDDEN, msg).into_response(); // a browser tab: plain text
            }
            return ApiError::new(StatusCode::FORBIDDEN, "forbidden", msg).into_response();
        }
    }
    let foreign = from_own_page(req.headers()) == Some(false);
    if foreign && !is_public(path) && !req.method().is_safe() {
        return ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "blocked: this request came from another site, which may only synthesize speech (behind \
             a reverse proxy, make it pass the original Host header)",
        )
        .into_response();
    }
    next.run(req).await
}

async fn fallback(uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path();
    let is_api = ["/v1", "/api"]
        .iter()
        .any(|p| path == *p || path.starts_with(&format!("{p}/")));
    if is_api {
        return ApiError::not_found(format!("no route for {path}")).into_response();
    }
    crate::ui::asset(path.trim_start_matches('/'), &headers)
}

pub(crate) fn is_multipart(req: &Request) -> bool {
    req.headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.trim_start()
                .to_ascii_lowercase()
                .starts_with("multipart/form-data")
        })
}

/// Multipart body: text fields by name + the `file` field as (file name, bytes).
pub(crate) struct Form {
    pub fields: HashMap<String, String>,
    pub file: Option<(String, Bytes)>,
}

pub(crate) async fn read_form(req: Request) -> Result<Form, ApiError> {
    let mut mp = Multipart::from_request(req, &())
        .await
        .map_err(|e| ApiError::rejection(e.status(), e.body_text()))?;
    let mp_err = |e: axum::extract::multipart::MultipartError| {
        ApiError::rejection(e.status(), e.body_text())
    };
    let mut form = Form {
        fields: HashMap::new(),
        file: None,
    };
    while let Some(field) = mp.next_field().await.map_err(mp_err)? {
        let name = field.name().unwrap_or_default().to_string();
        if name == "file" {
            let file_name = field.file_name().unwrap_or("upload").to_string();
            form.file = Some((file_name, field.bytes().await.map_err(mp_err)?));
        } else {
            form.fields
                .insert(name, field.text().await.map_err(mp_err)?);
        }
    }
    Ok(form)
}

/// Wire everything: data dirs, DB, style store, scheduler (loader = ensure_models +
/// styles.reload + OnnxBackend::load), job manager, then serve.
pub async fn serve(config: Config) -> anyhow::Result<()> {
    serve_with(config, |cfg| {
        Ok(Box::new(OnnxBackend::load(
            &cfg.models_dir,
            cfg.ort_threads,
        )?))
    })
    .await
}

/// [`serve`] with another synthesis backend (e.g. a CoreML one). `load_backend` runs on
/// the inference thread after the models are downloaded.
pub async fn serve_with<F>(config: Config, load_backend: F) -> anyhow::Result<()>
where
    F: FnOnce(&Config) -> anyhow::Result<Box<dyn SynthBackend>> + Send + 'static,
{
    let config = Arc::new(config);
    let custom_dir = config.custom_styles_dir();
    for dir in [&config.data_dir, &config.output_dir, &custom_dir] {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    crate::preprocess::load_rules(&config.data_dir);
    let db = Db::open(config.data_dir.join("studio.db"))?;
    // Builtins may not exist yet (first-run download); the loader reloads them.
    let styles = Arc::new(
        StyleStore::load(&config.models_dir, &custom_dir).unwrap_or_else(|e| {
            tracing::warn!("styles not loaded yet: {e:#}");
            StyleStore::default()
        }),
    );
    let (cfg, st, rt) = (
        config.clone(),
        styles.clone(),
        tokio::runtime::Handle::current(),
    );
    let scheduler = Scheduler::spawn(styles.clone(), move || {
        // Checks every file (not just one marker), so an interrupted first download resumes.
        rt.block_on(crate::download::ensure_models(
            &cfg.models_dir,
            cfg.model_url.as_deref(),
        ))?;
        st.reload(&cfg.models_dir, &cfg.custom_styles_dir())?;
        if st.get(&cfg.default_voice).is_none() {
            tracing::warn!(
                "DEFAULT_VOICE={:?} is not a loaded voice (names are case-sensitive)",
                cfg.default_voice
            );
        }
        let backend = load_backend(&cfg)?;
        tracing::info!("engine ready ({} voices)", st.len());
        Ok(backend)
    });
    let jobs = JobManager::new(db, scheduler.clone(), styles.clone(), config.clone());
    jobs.start()?;
    let shutdown = CancellationToken::new();
    let state = AppState {
        config: config.clone(),
        styles,
        scheduler,
        jobs,
        shutdown: shutdown.clone(),
        activity: Default::default(),
    };
    let listener = tokio::net::TcpListener::bind((config.host.as_str(), config.port))
        .await
        .with_context(|| format!("bind {}:{}", config.host, config.port))?;
    tracing::info!("listening on http://{}", listener.local_addr()?);
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            tracing::info!("shutting down");
            shutdown.cancel();
        })
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = term => {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_allowlist() {
        let allowed = ["tts.example.com".to_string()];
        for (host, ok) in [
            ("evil.example:7788", false),
            ("tts.example.com:443", true),
            ("TTS.Example.com.", true),
            ("[::1]:7788", true),
            ("10.0.0.5", true),
            ("nas", true),
            ("nas.local", true),
            ("app.localhost", true),
            ("box.internal", true),
            ("bad host", false),
        ] {
            assert_eq!(host_allowed(host, &allowed), ok, "{host}");
        }
        assert!(host_allowed("evil.example", &["*".into()]));
    }

    #[test]
    fn own_page() {
        let h = |pairs: &[(header::HeaderName, &str)]| {
            let mut m = HeaderMap::new();
            for (k, v) in pairs {
                m.insert(k, v.parse().unwrap());
            }
            from_own_page(&m)
        };
        let host = (header::HOST, "nas:7788");
        assert_eq!(h(std::slice::from_ref(&host)), None, "curl, Home Assistant");
        assert_eq!(
            h(&[host.clone(), (header::ORIGIN, "http://NAS:7788")]),
            Some(true)
        );
        assert_eq!(
            h(&[host.clone(), (header::ORIGIN, "http://nas:8123")]),
            Some(false)
        );
        assert_eq!(h(&[host.clone(), (header::ORIGIN, "null")]), Some(false));
        assert_eq!(
            h(&[host, (header::REFERER, "http://nas:7788/x")]),
            Some(true)
        );
        assert_eq!(
            h(&[(header::ORIGIN, "http://nas:7788")]),
            Some(false),
            "no Host"
        );
        let spoof = [
            (header::HOST, "nas:7788"),
            (header::ORIGIN, "https://evil.example"),
            (
                header::HeaderName::from_static("x-forwarded-host"),
                "evil.example",
            ),
        ];
        assert_eq!(h(&spoof), Some(false));
    }
}
