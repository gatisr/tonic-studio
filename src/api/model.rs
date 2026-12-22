//! `/api/models`: each engine's model lifecycle (load, unload, mode) and its persisted settings.
use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use std::time::Duration;

use super::AppState;
use super::error::{ApiError, BadRequest, Conflict, NotFound, ServerError, Unprocessable};
use super::model_enable;
use super::model_store::{build_mode, save_patch};
pub use super::model_store::{restore_settings, saved_mode, saved_text_rules};
use super::studio::TAG;
use crate::engine_spec::ModelMode;
use crate::scheduler::{IDLE_MINUTES_RANGE, ModelInfo, Scheduler, mode_name};

/// How long `unload` waits for an idle worker to drop the model.
pub(super) const UNLOAD_WAIT: Duration = Duration::from_millis(500);
pub(super) const UNLOAD_POLL: Duration = Duration::from_millis(10);
#[derive(Serialize, ToSchema)]
pub struct ModelEntry {
    engine: &'static str,
    /// Turned on in Settings; an idle disabled engine has state `disabled`.
    enabled: bool,
    /// The text rules are applied (always true unless the engine has `rules_optional`).
    text_rules: bool,
    #[serde(flatten)]
    info: ModelInfo,
}

/// Fields to change; omitted fields stay as they are.
#[derive(Deserialize, ToSchema)]
#[schema(example = json!({"mode": "idle", "idle_minutes": 10}))]
pub struct ModelPatch {
    /// `pinned`, `idle` or `on_demand`.
    pub(super) mode: Option<String>,
    /// Idle minutes before an `idle` unload, 1..=1440.
    pub(super) idle_minutes: Option<u32>,
    /// Only for engines with `rules_optional`.
    pub(super) text_rules: Option<bool>,
    /// Turn the engine on (starts its download/load at once) or off (unloads it). 409 for
    /// the last engine that is on.
    pub(super) enabled: Option<bool>,
}

/// A turned-off engine reads `disabled` once it is idle; while a download, load or job is still
/// winding down it reports that real state (with `enabled: false`).
pub(super) fn entry(st: &AppState, e: &Scheduler) -> ModelEntry {
    let mut info = e.model_info();
    if !e.enabled() {
        // An off engine runs in its start mode; the user's saved choice is what turning it on restores.
        let spec = e.spec();
        let (mode, minutes) = saved_mode(&st.jobs.db, spec.name, spec.default_mode);
        info = ModelInfo {
            mode: mode_name(mode),
            idle_minutes: minutes,
            ..info
        };
    }
    if !e.enabled() && matches!(info.state, "unloaded" | "error") {
        info = ModelInfo {
            state: "disabled",
            idle_left_s: None,
            download_pct: None,
            error: None,
            ..info
        };
    }
    ModelEntry {
        engine: e.spec().name,
        enabled: e.enabled(),
        text_rules: e.text_rules().unwrap_or(true),
        info,
    }
}

pub(super) fn engine<'a>(st: &'a AppState, name: &str) -> Result<&'a Scheduler, ApiError> {
    st.engines
        .by_name(name)
        .ok_or_else(|| ApiError::not_found(format!("unknown engine '{name}'")))
}

/// Model states
///
/// One entry per engine. `state`: `unloaded`, `downloading` (`download_pct`), `loading`,
/// `ready`, `busy` or `error` (`error`). `idle_left_s` counts down to the unload in `idle` mode.
#[utoipa::path(get, path = "/api/models", tag = TAG, responses((status = 200, body = Vec<ModelEntry>)))]
pub async fn get_models(State(st): State<AppState>) -> Json<Vec<ModelEntry>> {
    Json(st.engines.iter().map(|e| entry(&st, e)).collect())
}

/// Change the model settings of an engine
///
/// Persisted and applied live; everything is validated before anything is written.
#[utoipa::path(patch, path = "/api/models/{engine}", tag = TAG, params(("engine" = String, Path)),
    request_body = ModelPatch, responses((status = 200, body = ModelEntry), BadRequest, NotFound, Conflict, ServerError, Unprocessable))]
pub async fn patch_model(
    State(st): State<AppState>,
    Path(name): Path<String>,
    Json(p): Json<ModelPatch>,
) -> Result<Json<ModelEntry>, ApiError> {
    let e = engine(&st, &name)?;
    // One switch at a time: the "last engine" check, the saved flag and the live one agree.
    let _switch = match p.enabled {
        Some(_) => Some(st.engines.switching().await),
        None => None,
    };
    let (mode, minutes) = validate(e, &p)?;
    if p.enabled == Some(false) {
        model_enable::ensure_not_last(&st, e)?;
    }
    let (db, engine_name) = (&st.jobs.db, e.spec().name);
    // Same mode: don't call set_mode, a (re)pin would reload a model the user unloaded.
    let mode_changed = p.mode.as_deref().is_some_and(|m| m != e.model_info().mode);
    save_patch(db, engine_name, &p)?;
    if let Some(on) = p.text_rules {
        e.set_text_rules(on);
    }
    e.set_idle_minutes(minutes);
    // A disabled (or being disabled) engine only stores the mode: pinning would load it.
    if mode_changed && e.enabled() && p.enabled != Some(false) {
        e.set_mode(mode);
    }
    match p.enabled {
        Some(true) => model_enable::enable(&st, e)?,
        Some(false) => {
            model_enable::disable(&st, e)?;
            wait_unloaded(e).await;
        }
        None => {}
    }
    tracing::info!("model {engine_name}: {mode:?}, idle {minutes} min");
    Ok(Json(entry(&st, e)))
}

/// The mode and idle minutes a patch results in; errors before anything is written.
fn validate(e: &Scheduler, p: &ModelPatch) -> Result<(ModelMode, u32), ApiError> {
    let cur = e.model_info();
    let minutes = p.idle_minutes.unwrap_or(cur.idle_minutes);
    if !IDLE_MINUTES_RANGE.contains(&minutes) {
        let r = IDLE_MINUTES_RANGE;
        return Err(ApiError::bad_request(format!(
            "idle_minutes must be {}..={}",
            r.start(),
            r.end()
        )));
    }
    if p.text_rules == Some(false) && !e.spec().rules_optional {
        return Err(ApiError::bad_request(format!(
            "engine '{}' always applies the text rules",
            e.spec().name
        )));
    }
    let name = p.mode.as_deref().unwrap_or(cur.mode);
    let mode = build_mode(name, minutes).ok_or_else(|| {
        ApiError::bad_request("mode must be \"pinned\", \"idle\" or \"on_demand\"")
    })?;
    Ok((mode, minutes))
}

/// Load the model
///
/// Starts loading in the background and returns the current state at once; a no-op when the
/// model is loaded. While the server is still starting up the request is remembered and runs
/// after startup.
#[utoipa::path(post, path = "/api/models/{engine}/load", tag = TAG, params(("engine" = String, Path)),
    responses((status = 200, body = ModelEntry), NotFound))]
pub async fn load_model(
    State(st): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<ModelEntry>, ApiError> {
    let e = engine(&st, &name)?;
    if !e.enabled() {
        return Err(ApiError::engine_disabled(e.spec().display));
    }
    e.load();
    Ok(Json(entry(&st, e)))
}

/// Wait (briefly) until a loaded model has been dropped.
pub(super) async fn wait_unloaded(e: &Scheduler) {
    let deadline = tokio::time::Instant::now() + UNLOAD_WAIT;
    while e.model_info().state == "ready" && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(UNLOAD_POLL).await;
    }
}

/// Unload the model
///
/// Frees the model's memory. While a job is running (or a document is converting) the model
/// unloads right after it; the request does not fail with 409. The next job loads it again.
#[utoipa::path(post, path = "/api/models/{engine}/unload", tag = TAG, params(("engine" = String, Path)),
    responses((status = 200, body = ModelEntry), NotFound))]
pub async fn unload_model(
    State(st): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<ModelEntry>, ApiError> {
    let e = engine(&st, &name)?;
    e.unload();
    wait_unloaded(e).await;
    Ok(Json(entry(&st, e)))
}
