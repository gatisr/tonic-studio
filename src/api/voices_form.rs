//! Request helpers of the voice API: errors, id/language checks, multipart upload.
use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Request};
use axum::http::StatusCode;

use super::error::ApiError;
use super::{AppState, read_form};
use crate::scheduler::Scheduler;
use crate::voices::meta::StoreError;
use crate::voices::store::ClonedStore;
use crate::voices::validate::{MAX_UPLOAD_BYTES, REF_SAMPLE_RATE, parse_wav, valid_id};

pub(super) type ApiResult<T> = Result<T, ApiError>;

/// Multipart overhead allowed on top of the audio limit.
pub(super) const FORM_SLACK_BYTES: usize = 1024 * 1024;

pub(super) fn body_limit() -> DefaultBodyLimit {
    DefaultBodyLimit::max(MAX_UPLOAD_BYTES + FORM_SLACK_BYTES)
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        let conflict = |m: &str| ApiError::new(StatusCode::CONFLICT, "conflict", m);
        match e {
            StoreError::NotFound => ApiError::not_found("voice not found"),
            StoreError::Exists => conflict("a voice with this id exists"),
            StoreError::Io(e) => {
                tracing::error!("voice store: {e}");
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "voice storage failed",
                )
            }
        }
    }
}

fn unsupported() -> ApiError {
    ApiError::new(
        StatusCode::NOT_IMPLEMENTED,
        "unsupported",
        "this engine cannot clone voices; import custom .json styles via /v1/styles/import",
    )
}

/// No cloning engine is on: `engine_disabled` when one exists but is off, else `unsupported`.
fn none_on(st: &AppState) -> ApiError {
    let off = st.engines.iter().find(|s| s.spec().clones);
    off.map_or_else(unsupported, |s| ApiError::engine_disabled(s.spec().display))
}

/// The engine to clone with (default: the first cloning engine) and its store.
pub(super) fn cloner<'a>(
    st: &'a AppState,
    name: Option<&str>,
) -> ApiResult<(&'a Scheduler, &'a Arc<ClonedStore>)> {
    let engine = match name {
        None => st.engines.cloning().ok_or_else(|| none_on(st))?,
        Some(n) => st
            .engines
            .by_name(n)
            .filter(|s| s.spec().clones)
            .ok_or_else(|| ApiError::bad_request(format!("engine '{n}' cannot clone voices")))?,
    };
    if !engine.enabled() {
        return Err(ApiError::engine_disabled(engine.spec().display));
    }
    store_for(st, engine)
}

fn store_for<'a>(
    st: &'a AppState,
    engine: &Scheduler,
) -> ApiResult<(&'a Scheduler, &'a Arc<ClonedStore>)> {
    let store = (st.cloned.iter())
        .find(|c| c.engine() == engine.spec().name)
        .ok_or_else(unsupported)?;
    let engine = st.engines.by_name(store.engine()).ok_or_else(unsupported)?;
    Ok((engine, store))
}

/// The engine and store that hold voice `id`; 501 without any cloning engine, 404 if unknown.
pub(super) fn owner<'a>(
    st: &'a AppState,
    id: &str,
) -> ApiResult<(&'a Scheduler, &'a Arc<ClonedStore>)> {
    if st.cloned.is_empty() {
        return Err(unsupported());
    }
    let id = checked_id(id)?;
    let store = (st.cloned.iter())
        .find(|c| c.voice(id).is_some())
        .ok_or(StoreError::NotFound)?;
    store_for(
        st,
        st.engines.by_name(store.engine()).ok_or_else(unsupported)?,
    )
}

pub(super) fn checked_id(id: &str) -> ApiResult<&str> {
    if valid_id(id) {
        Ok(id)
    } else {
        Err(ApiError::bad_request("invalid voice id"))
    }
}

pub(super) fn language(engine: &Scheduler, code: &str) -> ApiResult<String> {
    let code = code.trim();
    if engine.spec().supports_lang(code) {
        return Ok(code.to_string());
    }
    Err(ApiError::bad_request(format!(
        "unsupported language '{code}'"
    )))
}

/// Multipart: text fields plus the `audio` file.
pub(super) struct Upload {
    pub(super) fields: HashMap<String, String>,
    pub(super) audio: Option<axum::body::Bytes>,
}

pub(super) async fn read_upload(req: Request) -> ApiResult<Upload> {
    let form = read_form(req, "audio").await?;
    Ok(Upload {
        fields: form.fields,
        audio: form.file.map(|(_, bytes)| bytes),
    })
}

/// Runs blocking file work (up to 10 MB writes) off the async runtime.
pub(super) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> ApiResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                e.to_string(),
            )
        })?
        .map_err(Into::into)
}

/// The uploaded recording as samples; 400 when shorter than the engine's minimum.
pub(super) fn reference(up: &Upload, engine: &Scheduler) -> ApiResult<Vec<f32>> {
    let pcm = parse_wav(up.audio()?)?;
    let min = engine.spec().clone_secs.0;
    if pcm.len() < min * REF_SAMPLE_RATE as usize {
        return Err(ApiError::bad_request(format!(
            "{} needs at least {min} seconds of audio",
            engine.spec().name
        )));
    }
    Ok(pcm)
}

impl Upload {
    pub(super) fn field(&self, k: &str) -> ApiResult<&str> {
        self.fields
            .get(k)
            .map(String::as_str)
            .ok_or_else(|| ApiError::bad_request(format!("missing '{k}' field")))
    }

    pub(super) fn audio(&self) -> ApiResult<&axum::body::Bytes> {
        self.audio
            .as_ref()
            .ok_or_else(|| ApiError::bad_request("missing 'audio' field"))
    }
}
