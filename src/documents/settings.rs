//! Validation of the live-editable job settings.
use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use super::{JobError, JobManager, JobSettings};
use crate::config::{MAX_THROTTLE_MS, SPEED_RANGE, STEPS_RANGE};
use crate::db::Db;

pub fn check_settings(s: &JobSettings) -> Result<(), JobError> {
    if s.throttle_ms.is_some_and(|t| t > MAX_THROTTLE_MS) {
        return Err(JobError::Invalid(format!(
            "throttle_ms must be at most {MAX_THROTTLE_MS}"
        )));
    }
    if s.steps.is_some_and(|v| !STEPS_RANGE.contains(&v)) {
        return Err(JobError::Invalid(format!(
            "steps must be between {} and {}",
            STEPS_RANGE.start(),
            STEPS_RANGE.end()
        )));
    }
    if s.speed.is_some_and(|v| !SPEED_RANGE.contains(&v)) {
        return Err(JobError::Invalid(format!(
            "speed must be between {} and {}",
            SPEED_RANGE.start(),
            SPEED_RANGE.end()
        )));
    }
    Ok(())
}

const DEFAULT_VOICE_KEY: &str = "default_voice";

impl JobManager {
    /// Studio switch "API first" (default on): `/v1` requests go ahead of document chunks.
    /// Off: they wait while a document is converting. Persisted in the `settings` table.
    pub fn api_priority(&self) -> bool {
        self.api_priority.load(Ordering::Relaxed)
    }

    pub fn set_api_priority(&self, on: bool) -> Result<(), JobError> {
        self.db
            .set_setting("api_priority", if on { "true" } else { "false" })?;
        self.api_priority.store(on, Ordering::Relaxed);
        Ok(())
    }

    /// The `default_voice` setting from memory (`/v1` must not wait on the DB); None if unset.
    pub fn default_voice_setting(&self) -> Option<String> {
        let v = self
            .default_voice
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Some(v.clone()).filter(|v| !v.is_empty())
    }

    /// Stores the setting (empty clears it) and the cache.
    pub fn set_default_voice(&self, v: &str) -> Result<(), JobError> {
        self.db.set_setting(DEFAULT_VOICE_KEY, v)?;
        *self
            .default_voice
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = v.to_string();
        Ok(())
    }
}

pub fn stored_default_voice(db: &Db) -> String {
    db.setting(DEFAULT_VOICE_KEY)
        .ok()
        .flatten()
        .unwrap_or_default()
}
