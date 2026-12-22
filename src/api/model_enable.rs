//! Turning an engine on or off, and removing its downloaded files (`/api/models/{engine}/files`).
use std::path::{Path as FsPath, PathBuf};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;

use super::AppState;
use super::error::{ApiError, BadRequest, Conflict, NotFound, ServerError};
use super::model::{ModelEntry, UNLOAD_POLL, engine, entry};
use super::model_store::{key, saved_mode};
use super::studio::TAG;
use crate::config::Config;
use crate::db::Db;
use crate::documents::JobError;
use crate::engine_spec::EngineSpec;
use crate::scheduler::Scheduler;
use crate::voices::VoiceLookup;

pub(super) const KEY_ENABLED: &str = "enabled";
/// How long removing files waits for a running job or download to end.
const REMOVE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The stored switch, else (first start of this engine) on for the default engine, an engine
/// whose model files are present, or one with cloned voices. Persisted, so the rule runs once.
pub(super) fn initial_enabled(
    (db, config): (&Db, &Config),
    spec: &EngineSpec,
    voices: &dyn VoiceLookup,
    is_default: bool,
) -> bool {
    let k = key(KEY_ENABLED, spec.name);
    if let Some(v) = db.setting(&k).ok().flatten() {
        return v != "false";
    }
    let cloned = || {
        voices
            .list()
            .iter()
            .any(|v| v.1 == crate::styles::StyleKind::Cloned)
    };
    let on = is_default || spec.is_installed(config) || cloned();
    if let Err(e) = db.set_setting(&k, &on.to_string()) {
        tracing::warn!("cannot save {k}: {e:#}");
    }
    on
}

fn conflict(msg: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "conflict", msg)
}

/// 409 when `e` is the only engine that is on.
pub(super) fn ensure_not_last(st: &AppState, e: &Scheduler) -> Result<(), ApiError> {
    if e.enabled() && st.engines.enabled().count() == 1 {
        return Err(conflict(
            "the last engine that is turned on cannot be turned off",
        ));
    }
    Ok(())
}

fn save(st: &AppState, e: &Scheduler, on: bool) -> Result<(), ApiError> {
    let k = key(KEY_ENABLED, e.spec().name);
    st.jobs
        .db
        .set_setting(&k, &on.to_string())
        .map_err(JobError::from)?;
    e.set_enabled(on);
    Ok(())
}

/// Turn on: persist, then restore the saved mode and start the download/load at once.
pub(super) fn enable(st: &AppState, e: &Scheduler) -> Result<(), ApiError> {
    if e.enabled() {
        return Ok(());
    }
    save(st, e, true)?;
    let spec = e.spec();
    e.set_mode(saved_mode(&st.jobs.db, spec.name, spec.default_mode).0);
    e.load();
    Ok(())
}

/// Turn off: persist and unload. A saved default voice/language stays (the effective default
/// falls back to an engine that is on meanwhile).
pub(super) fn disable(st: &AppState, e: &Scheduler) -> Result<(), ApiError> {
    if !e.enabled() {
        return Ok(());
    }
    ensure_not_last(st, e)?;
    save(st, e, false)?;
    e.unload();
    Ok(())
}

/// Bytes under `p` (symlinks are not followed, counted as their own size).
fn size_of(p: &FsPath) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(p) else {
        return 0;
    };
    if !m.is_dir() {
        return m.len();
    }
    let kids = std::fs::read_dir(p).into_iter().flatten().flatten();
    kids.map(|k| size_of(&k.path())).sum()
}

/// What the engine's files take on disk; `None` when the engine has no `files` hook.
pub fn disk_bytes(spec: &EngineSpec, cfg: &Config) -> Option<u64> {
    let files = spec.files.as_ref()?;
    Some(files(cfg).iter().map(|p| size_of(p)).sum())
}

/// The canonical `p` when it lies strictly inside `root` (the parent is resolved, so a link
/// directory pointing out is caught; `p` itself, if a link, is not followed).
fn inside(root: &FsPath, p: &FsPath) -> Option<PathBuf> {
    let full = p.parent()?.canonicalize().ok()?.join(p.file_name()?);
    (full.starts_with(root) && full != root).then_some(full)
}

/// Delete `files`, all of which must be inside `models_dir`; a link is removed itself, never
/// followed. Nothing is deleted when any path is outside.
pub fn delete_files(models_dir: &FsPath, files: &[PathBuf]) -> Result<(), ApiError> {
    let Ok(root) = models_dir.canonicalize() else {
        return Ok(()); // no models directory: nothing to delete
    };
    let mut checked = Vec::new();
    for p in files
        .iter()
        .filter(|p| std::fs::symlink_metadata(p).is_ok())
    {
        let full = inside(&root, p)
            .ok_or_else(|| conflict("refusing to delete files outside the models directory"))?;
        checked.push(full);
    }
    for p in checked {
        let dir = std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir());
        let done = if dir {
            std::fs::remove_dir_all(&p)
        } else {
            std::fs::remove_file(&p)
        };
        done.map_err(|e| {
            tracing::error!("remove {}: {e}", p.display());
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "cannot remove the files",
            )
        })?;
    }
    Ok(())
}

/// Remove an engine's downloaded files
///
/// Turns the engine off (409 for the last engine that is on), unloads it and deletes the files
/// its `files` hook lists, only inside `MODELS_DIR` (a link is removed, never followed). Cloned
/// voices stay. 400 for an engine that does not offer it.
#[utoipa::path(delete, path = "/api/models/{engine}/files", tag = TAG, params(("engine" = String, Path)),
    responses((status = 200, body = ModelEntry), BadRequest, NotFound, Conflict, ServerError))]
pub async fn remove_files(
    State(st): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<ModelEntry>, ApiError> {
    let e = engine(&st, &name)?;
    let Some(files) = e.spec().files.as_ref() else {
        return Err(ApiError::bad_request(format!(
            "engine '{name}' cannot remove its files"
        )));
    };
    let switch = st.engines.switching().await;
    disable(&st, e)?;
    // Queued work is failed and nothing loads while off; a running job or download finishes
    // first. Files are never deleted under it.
    let deadline = tokio::time::Instant::now() + REMOVE_WAIT;
    while !matches!(e.model_info().state, "unloaded" | "error") {
        if tokio::time::Instant::now() >= deadline {
            let now = e.model_info().state;
            return Err(conflict(&format!(
                "the engine is still {now}, try again in a moment"
            )));
        }
        tokio::time::sleep(UNLOAD_POLL).await;
    }
    let (models, list) = (st.config.models_dir.clone(), files(&st.config));
    // The guard moves into the task: a dropped request must not let a turn-on race the delete.
    tokio::task::spawn_blocking(move || {
        let _switch = switch;
        delete_files(&models, &list)
    })
    .await??;
    Ok(Json(entry(&st, e)))
}

/// Startup: the stored switches may leave every engine off (nothing could synthesize): turn
/// the default engine on again.
pub fn ensure_one_on(st: &AppState) {
    if st.engines.enabled().next().is_some() {
        return;
    }
    let e = st.engines.default();
    tracing::warn!("no engine was turned on, turning on {}", e.spec().name);
    if let Err(err) = enable(st, e) {
        tracing::error!("cannot turn on {}: {err:?}", e.spec().name);
    }
}
