//! The persisted per-engine model settings (`mode`, `idle_minutes`, `text_rules`).
use super::error::ApiError;
use super::model::ModelPatch;
use crate::db::Db;
use crate::documents::JobError;
use crate::engine_spec::{EngineSpec, ModelMode};
use crate::scheduler::{DEFAULT_IDLE_MINUTES, IDLE_MINUTES_RANGE};

const KEY_MODE: &str = "model_mode";
const KEY_MINUTES: &str = "idle_minutes";
const KEY_RULES: &str = "text_rules";

/// Setting key of one engine: `<base>.<engine>`.
pub(super) fn key(base: &str, engine: &str) -> String {
    format!("{base}.{engine}")
}

/// `name` is `pinned`, `idle` or `on_demand`.
pub(super) fn build_mode(name: &str, minutes: u32) -> Option<ModelMode> {
    match name {
        "pinned" => Some(ModelMode::Pinned),
        "idle" => Some(ModelMode::Idle(minutes)),
        "on_demand" => Some(ModelMode::OnDemand),
        _ => None,
    }
}

/// Persisted mode and idle minutes over the engine default (invalid stored values are ignored).
pub fn saved_mode(db: &Db, engine: &str, default: ModelMode) -> (ModelMode, u32) {
    let get = |k| db.setting(&key(k, engine)).ok().flatten();
    let minutes = get(KEY_MINUTES)
        .and_then(|v| v.parse().ok())
        .filter(|m| IDLE_MINUTES_RANGE.contains(m))
        .unwrap_or(match default {
            ModelMode::Idle(n) => n,
            _ => DEFAULT_IDLE_MINUTES,
        });
    let mode = get(KEY_MODE)
        .and_then(|n| build_mode(&n, minutes))
        .unwrap_or(match default {
            ModelMode::Idle(_) => ModelMode::Idle(minutes),
            d => d,
        });
    (mode, minutes)
}

/// Startup: the persisted mode, idle minutes and text-rules switch of `spec`'s engine.
pub fn restore_settings(db: &Db, spec: &EngineSpec) -> (ModelMode, u32, bool) {
    let (mode, minutes) = saved_mode(db, spec.name, spec.default_mode);
    (mode, minutes, saved_text_rules(db, spec.name))
}

/// Persist the settings `p` carries.
pub(super) fn save_patch(db: &Db, engine: &str, p: &ModelPatch) -> Result<(), ApiError> {
    let saves = [
        (KEY_MODE, p.mode.clone()),
        (KEY_MINUTES, p.idle_minutes.map(|m| m.to_string())),
        (KEY_RULES, p.text_rules.map(|b| b.to_string())),
    ];
    for (base, v) in saves.into_iter().filter_map(|(b, v)| Some((b, v?))) {
        db.set_setting(&key(base, engine), &v)
            .map_err(JobError::from)?;
    }
    Ok(())
}

/// The persisted text-rules switch of `engine` (on unless saved as `false`).
pub fn saved_text_rules(db: &Db, engine: &str) -> bool {
    db.setting(&key(KEY_RULES, engine))
        .ok()
        .flatten()
        .as_deref()
        != Some("false")
}
