//! `GET /api/engines`: what each running engine supports.
use axum::Json;
use axum::extract::State;
use serde::Serialize;
use utoipa::ToSchema;

use super::AppState;
use super::error::ApiError;
use super::model_enable::disk_bytes;
use super::studio::TAG;
use crate::config::Config;
use crate::engine_spec::VoiceKind;
use crate::scheduler::Scheduler;
use crate::styles::StyleKind;

#[derive(Serialize, ToSchema)]
pub struct Language {
    #[schema(example = "en")]
    code: String,
    #[schema(example = "en")]
    name: String,
}

#[derive(Serialize, ToSchema)]
pub struct Steps {
    default: u32,
    min: u32,
    max: u32,
}

#[derive(Serialize, ToSchema)]
pub struct ChunkChars {
    min: usize,
    max: usize,
}

/// Seconds of reference audio the engine takes.
#[derive(Serialize, ToSchema)]
pub struct CloneSecs {
    /// A shorter recording is rejected (400).
    min: usize,
    /// Of a longer one only the first `max` seconds are used.
    max: usize,
}

#[derive(Serialize, ToSchema)]
pub struct EngineInfo {
    #[schema(example = "supertonic")]
    name: &'static str,
    /// The name to show people.
    #[schema(example = "Supertonic")]
    display: &'static str,
    languages: Vec<Language>,
    steps: Steps,
    supports_speed: bool,
    /// The engine can make voices from a recording (several engines may; see `engine` of
    /// `POST /api/voices`).
    cloning: bool,
    /// Cloning needs the transcript of the recording (`ref_text`); else it is optional.
    clone_needs_text: bool,
    /// Reference audio window of cloning (meaningful when `cloning`).
    clone_secs: CloneSecs,
    /// Where the voices come from: `styles`, `cloned` or `builtin` (fixed voices of the engine).
    voice_kind: &'static str,
    /// The text rules of the built-in preprocessing apply.
    builtin_rules: bool,
    /// The text rules can be switched off for this engine (see `text_rules` in `/api/models`).
    rules_optional: bool,
    chunk_chars: ChunkChars,
    /// The engine's current sample rate in Hz.
    sample_rate: u32,
    /// Turned on in Settings; a turned-off engine has no voices in the lists and runs nothing.
    enabled: bool,
    /// The model files are present.
    installed: bool,
    /// `DELETE /api/models/{engine}/files` is offered.
    removable: bool,
    /// Size of the downloaded files; null when the engine does not report it.
    disk_bytes: Option<u64>,
    /// Cloned voices of the engine (they stay when its files are removed).
    cloned_voices: usize,
}

fn voice_kind(k: VoiceKind) -> &'static str {
    match k {
        VoiceKind::Styles => "styles",
        VoiceKind::Cloned => "cloned",
        VoiceKind::Builtin => "builtin",
    }
}

fn cloned_count(e: &Scheduler) -> usize {
    (e.voices().list().iter())
        .filter(|v| v.1 == StyleKind::Cloned)
        .count()
}

fn info(e: &Scheduler, cfg: &Config) -> EngineInfo {
    let s = e.spec();
    EngineInfo {
        name: s.name,
        display: s.display,
        languages: s
            .languages
            .iter()
            .map(|(code, name)| Language {
                code: code.clone(),
                name: name.clone(),
            })
            .collect(),
        steps: Steps {
            default: s.steps.default,
            min: s.steps.min,
            max: s.steps.max,
        },
        supports_speed: s.supports_speed,
        voice_kind: voice_kind(s.voices),
        cloning: s.clones,
        clone_needs_text: s.clone_needs_text,
        clone_secs: CloneSecs {
            min: s.clone_secs.0,
            max: s.clone_secs.1,
        },
        builtin_rules: s.builtin_rules,
        rules_optional: s.rules_optional,
        chunk_chars: ChunkChars {
            min: *s.chunk_chars.start(),
            max: *s.chunk_chars.end(),
        },
        sample_rate: e.sample_rate(),
        enabled: e.enabled(),
        installed: s.is_installed(cfg),
        removable: s.files.is_some(),
        disk_bytes: disk_bytes(s, cfg),
        cloned_voices: cloned_count(e),
    }
}

/// Engines and their capabilities
///
/// The first is the default engine.
#[utoipa::path(get, path = "/api/engines", tag = TAG, responses((status = 200, body = Vec<EngineInfo>)))]
pub async fn engines(State(st): State<AppState>) -> Result<Json<Vec<EngineInfo>>, ApiError> {
    // `info` walks the model directories: off the async threads.
    let list = tokio::task::spawn_blocking(move || {
        st.engines.iter().map(|e| info(e, &st.config)).collect()
    })
    .await?;
    Ok(Json(list))
}
