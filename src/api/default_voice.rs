//! The effective default voice: the `default_voice` setting, else `DEFAULT_VOICE`, else the first voice.
use super::AppState;
use super::v1::TtsRequest;
use super::v1_styles::label;
use crate::engine_spec::VoiceKind;

fn all_voices(st: &AppState) -> impl Iterator<Item = String> {
    st.engines.listed().into_iter().map(|(_, v)| v.0)
}

fn exists(st: &AppState, name: &str) -> bool {
    all_voices(st).any(|n| n == name)
}

/// The stored setting (empty means cleared).
pub fn setting(st: &AppState) -> Option<String> {
    st.jobs.default_voice_setting()
}

fn effective(st: &AppState) -> String {
    setting(st)
        .filter(|v| exists(st, v))
        .or_else(|| Some(st.config.default_voice.clone()).filter(|v| exists(st, v)))
        .or_else(|| all_voices(st).next())
        .unwrap_or_else(|| st.config.default_voice.clone())
}

impl AppState {
    /// The effective default voice.
    pub fn default_voice(&self) -> String {
        effective(self)
    }

    /// `/v1` without a voice: the `default_voice` setting; else a default cloning engine, or no
    /// styles engine that is on, uses the effective default; else None (Supertonic alone keeps
    /// its own HEAD behaviour).
    fn v1_voice(&self) -> Option<String> {
        setting(self).filter(|v| exists(self, v)).or_else(|| {
            let styles_default = self.engines.default().spec().voices == VoiceKind::Styles;
            (!styles_default || !self.engines.has_styles()).then(|| effective(self))
        })
    }

    /// `/v1/tts` without `voice`: `v1_voice`, else the engine's own `M1`.
    pub fn with_default_voice(&self, mut r: TtsRequest) -> TtsRequest {
        if r.voice.is_none() {
            r.voice = self.v1_voice();
        }
        r
    }

    /// `/v1/audio/speech` without `voice`: `v1_voice`, else `DEFAULT_VOICE` verbatim.
    pub fn speech_voice(&self) -> String {
        self.v1_voice()
            .unwrap_or_else(|| self.config.default_voice.clone())
    }
}

/// Label and engine display name of the stored default voice, also of a turned-off engine.
pub fn stored_info(st: &AppState) -> Option<(String, &'static str)> {
    let name = setting(st)?;
    st.engines.iter().find_map(|s| {
        let (_, kind, _) = s.voices().list().into_iter().find(|v| v.0 == name)?;
        Some((label(st, s.spec().name, &name, kind), s.spec().display))
    })
}

/// Err(message) unless `name` is an existing voice, also of a turned-off engine (empty clears
/// the setting).
pub fn check(st: &AppState, name: &str) -> Result<(), String> {
    let any = || st.engines.iter().any(|s| s.voices().get(name).is_some());
    if name.is_empty() || any() {
        return Ok(());
    }
    Err(format!("default_voice '{name}' is not an existing voice"))
}
