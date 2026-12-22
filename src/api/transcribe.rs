//! `/api/transcribe`: speech-to-text through the configured Whisper server (off by default).
use axum::Json;
use axum::extract::{Multipart, State};
use serde::Serialize;
use utoipa::ToSchema;

use super::error::{ApiError, BadRequest, PayloadTooLarge};
use super::studio::TAG;
use super::{AppState, Binary};
use crate::whisper::{self, Config, WhisperError};

/// Largest accepted upload.
pub const MAX_UPLOAD: usize = 10 * 1024 * 1024;

#[derive(Serialize, ToSchema)]
pub struct TranscribeStatus {
    /// `off`, `wyoming` or `openai`.
    kind: String,
    /// `kind` is not `off` and a URL is set.
    configured: bool,
    /// Checked live.
    reachable: bool,
    detail: String,
}

#[derive(Serialize, ToSchema)]
pub struct Transcript {
    text: String,
}

#[allow(dead_code)]
#[derive(ToSchema)]
pub struct TranscribeForm {
    /// WAV audio (mono or stereo).
    #[schema(format = Binary)]
    audio: Binary,
    /// Language code; falls back to the `whisper_language` setting.
    language: Option<String>,
}

/// Whisper status
#[utoipa::path(get, path = "/api/transcribe/status", tag = TAG, responses((status = 200, body = TranscribeStatus)))]
pub async fn status(State(st): State<AppState>) -> Json<TranscribeStatus> {
    let c = Config::load(&st.jobs.db);
    let (reachable, detail) = whisper::status(&c).await;
    Json(TranscribeStatus {
        configured: c.configured(),
        kind: c.kind,
        reachable,
        detail,
    })
}

/// Transcribe audio
#[utoipa::path(post, path = "/api/transcribe", tag = TAG,
    request_body(content = TranscribeForm, content_type = "multipart/form-data"),
    responses((status = 200, body = Transcript), BadRequest, PayloadTooLarge,
        (status = 502, description = "Whisper unreachable or gave a bad answer (`bad_gateway`).", body = super::error::ErrorBody)))]
pub async fn transcribe(
    State(st): State<AppState>,
    mut mp: Multipart,
) -> Result<Json<Transcript>, ApiError> {
    let rej = |e: axum::extract::multipart::MultipartError| {
        ApiError::rejection(e.status(), e.body_text())
    };
    let (mut audio, mut lang) = (None, None);
    while let Some(f) = mp.next_field().await.map_err(rej)? {
        match f.name() {
            Some("audio") => audio = Some(f.bytes().await.map_err(rej)?),
            Some("language") => lang = Some(f.text().await.map_err(rej)?),
            _ => {}
        }
    }
    let audio = audio.ok_or_else(|| ApiError::bad_request("missing multipart field 'audio'"))?;
    if audio.len() > MAX_UPLOAD {
        return Err(ApiError::rejection(
            axum::http::StatusCode::PAYLOAD_TOO_LARGE,
            String::new(),
        ));
    }
    let c = Config::load(&st.jobs.db);
    if !c.configured() {
        return Err(ApiError::bad_request(
            "Whisper is not configured: set whisper_kind and whisper_url in /api/settings",
        ));
    }
    let lang = lang
        .filter(|l| !l.trim().is_empty())
        .unwrap_or_else(|| c.language.clone());
    if lang.len() > whisper::MAX_NAME_LEN {
        return Err(ApiError::bad_request("language is too long"));
    }
    match whisper::transcribe(&c, audio.to_vec(), lang.trim()).await {
        Ok(text) => Ok(Json(Transcript { text })),
        Err(WhisperError::Invalid(m)) => Err(ApiError::bad_request(m)),
        Err(WhisperError::Upstream(m)) => Err(ApiError::bad_gateway(m)),
    }
}
