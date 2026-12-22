//! `/api/settings`: persisted Studio settings.
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::super::AppState;
use super::super::default_voice;
use super::super::error::{ApiError, BadRequest, ServerError, Unprocessable};
use super::{ApiResult, TAG, default_lang};
use crate::documents::JobError;
use crate::whisper::{Config, Patch as WhisperPatch};

/// Studio settings (persisted).
#[derive(Debug, Serialize, ToSchema)]
pub struct Settings {
    /// "API first": `/v1` requests (Home Assistant etc.) go ahead of document chunks — they wait
    /// at most for the chunk being generated. `false`: they wait while a document is converting
    /// (announcements may time out during long conversions). Default `true`.
    api_priority: bool,
    /// Voice used when a request names none (an existing voice; omitted while unset).
    #[serde(skip_serializing_if = "Option::is_none")]
    default_voice: Option<String>,
    /// Language used when a request names none (omitted while unset: `DEFAULT_LANG`).
    #[serde(skip_serializing_if = "Option::is_none")]
    default_lang: Option<String>,
    /// What to show for `default_voice` (see `label` of `/v1/styles`), also while its engine is
    /// off; omitted while unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    default_voice_label: Option<String>,
    /// Display name of the engine of `default_voice` (e.g. `OmniVoice`); omitted while unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    default_voice_engine: Option<&'static str>,
    /// The voice the Studio uses now: `default_voice` while its engine is on, else `DEFAULT_VOICE`
    /// or the first voice. `/v1` without `voice` differs in one case: with Supertonic on and the
    /// saved voice's engine off it uses `M1`, as before.
    effective_default_voice: String,
    /// The language the Studio uses now (as `effective_default_voice`); `/v1/tts` without `lang`
    /// uses its voice engine's own default.
    effective_default_lang: String,
    #[serde(flatten)]
    whisper: Config,
}

/// Fields to change; omitted fields stay as they are.
#[derive(Debug, Deserialize, ToSchema)]
#[schema(example = json!({"api_priority": false}))]
pub struct SettingsPatch {
    api_priority: Option<bool>,
    /// Must name an existing voice (of a turned-off engine too); `""` clears it.
    default_voice: Option<String>,
    /// A language code of at least one engine; `""` clears it.
    default_lang: Option<String>,
    #[serde(flatten)]
    whisper: WhisperPatch,
}

fn settings(st: &AppState) -> Settings {
    let info = default_voice::stored_info(st);
    Settings {
        default_voice_label: info.as_ref().map(|i| i.0.clone()),
        default_voice_engine: info.map(|i| i.1),
        api_priority: st.jobs.api_priority(),
        default_voice: default_voice::setting(st),
        default_lang: default_lang::setting(st),
        effective_default_voice: st.default_voice(),
        effective_default_lang: st.default_lang(),
        whisper: Config::load(&st.jobs.db),
    }
}

/// Studio settings
#[utoipa::path(get, path = "/api/settings", tag = TAG, responses((status = 200, body = Settings)))]
pub async fn get_settings(State(st): State<AppState>) -> Json<Settings> {
    Json(settings(&st))
}

/// Change Studio settings
#[utoipa::path(patch, path = "/api/settings", tag = TAG, request_body = SettingsPatch, responses(
    (status = 200, description = "The updated settings.", body = Settings), BadRequest, Unprocessable, ServerError,
))]
pub async fn patch_settings(
    State(st): State<AppState>,
    Json(p): Json<SettingsPatch>,
) -> ApiResult<Json<Settings>> {
    if let Some(v) = &p.default_voice {
        default_voice::check(&st, v).map_err(ApiError::bad_request)?;
    }
    if let Some(v) = &p.default_lang {
        default_lang::check(&st, v).map_err(ApiError::bad_request)?;
    }
    p.whisper
        .validate(&Config::load(&st.jobs.db))
        .map_err(ApiError::bad_request)?;
    Config::patch(&st.jobs.db, p.whisper)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", e))?;
    if let Some(on) = p.api_priority {
        st.jobs.set_api_priority(on)?;
        tracing::info!("API priority {}", if on { "on" } else { "off" });
    }
    if let Some(v) = p.default_voice {
        st.jobs.set_default_voice(&v)?;
    }
    if let Some(v) = p.default_lang {
        st.jobs
            .db
            .set_setting(default_lang::KEY, &v)
            .map_err(JobError::from)?;
    }
    Ok(Json(settings(&st)))
}
