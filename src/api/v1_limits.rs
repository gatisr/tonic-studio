//! `/v1` request limits that depend on the engine's [`EngineSpec`].
use super::AppState;
use super::error::ApiError;
use crate::config::CHUNK_LEN_RANGE;
use crate::engine_spec::{EngineSpec, VoiceKind};
use crate::scheduler::Scheduler;
use crate::styles::StyleKind;
use axum::http::StatusCode;

/// The `/v1/tts` contract: a request outside it is a 400; inside it, the engine's range applies.
const V1_STEPS_MIN: u32 = 1;
const V1_STEPS_MAX: u32 = 100;
/// Supertonic's language-neutral code, the `/v1/tts` default.
const NEUTRAL_LANG: &str = "na";

/// Style import has nothing to extend without an engine with styles.
pub fn styles_only(st: &AppState) -> Result<(), ApiError> {
    if st.engines.has_styles() {
        return Ok(());
    }
    // A styles engine that is turned off: say so (Settings), not "unsupported".
    if let Some(s) = (st.engines.iter()).find(|s| s.spec().voices == VoiceKind::Styles) {
        return Err(ApiError::engine_disabled(s.spec().display));
    }
    Err(ApiError::new(
        StatusCode::NOT_IMPLEMENTED,
        "unsupported",
        "this engine uses cloned voices, not styles; manage them via /api/voices",
    ))
}

/// 409: a voice name belongs to one engine only.
pub fn name_taken(name: &str) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "conflict",
        format!("a voice named '{name}' already belongs to another engine"),
    )
}

/// 409 for a style name that is another engine's voice, unless a custom style of that exact name
/// exists: it already shadows that voice and may be replaced.
pub fn ensure_style_name_free(st: &AppState, name: &str) -> Result<(), ApiError> {
    let own = (st.styles.list().iter()).any(|(n, k, _)| n == name && *k == StyleKind::Custom);
    if !own && st.engines.taken_by_other(name, VoiceKind::Styles) {
        return Err(name_taken(name));
    }
    Ok(())
}

/// 409: a custom style with this name exists and may not be replaced.
pub fn exists(name: &str) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "conflict",
        format!("custom voice '{name}' already exists (send overwrite: true to replace it)"),
    )
}

/// 400 for a language the voice's engine doesn't speak; names the voice and engine when there
/// are several engines.
pub fn check_lang(
    st: &AppState,
    spec: &EngineSpec,
    voice: &str,
    lang: &str,
) -> Result<(), ApiError> {
    if spec.supports_lang(lang) {
        return Ok(());
    }
    let whose = if st.engines.iter().count() > 1 {
        format!(" for voice '{voice}' (engine {})", spec.name)
    } else {
        String::new()
    };
    Err(ApiError::bad_request(format!(
        "unsupported lang '{lang}'{whose}"
    )))
}

/// Language of a `/v1/tts` request that gave none: `na` (Supertonic), else `DEFAULT_LANG` if the
/// engine speaks it, else its first language.
pub fn default_lang(st: &AppState, spec: &EngineSpec) -> String {
    let own = [NEUTRAL_LANG, st.config.default_lang.as_str()];
    own.into_iter()
        .find(|l| spec.supports_lang(l))
        .or_else(|| spec.languages.first().map(|(c, _)| c.as_str()))
        .unwrap_or(NEUTRAL_LANG)
        .to_string()
}

/// Steps of a Studio request that gave none: `DEFAULT_STEPS` for the default engine, else the
/// voice engine's own default.
pub fn studio_steps(st: &AppState, voice: &str, given: Option<u32>) -> u32 {
    let engine = st.engines.of(voice);
    let own = engine.spec().name == st.engines.default().spec().name;
    given.unwrap_or(if own {
        st.config.default_steps
    } else {
        engine.spec().steps.default
    })
}

pub fn steps(spec: &EngineSpec, requested: Option<u32>) -> Result<u32, ApiError> {
    let steps = requested.unwrap_or(spec.steps.default);
    if !(V1_STEPS_MIN..=V1_STEPS_MAX).contains(&steps) {
        return Err(ApiError::bad_request(format!(
            "steps must be between {V1_STEPS_MIN} and {V1_STEPS_MAX}"
        )));
    }
    Ok(spec.steps.clamp(steps))
}

pub fn max_chunk_len(
    spec: &EngineSpec,
    lang: &str,
    requested: Option<usize>,
) -> Result<usize, ApiError> {
    let max_len = requested
        .unwrap_or_else(|| crate::chunker::default_max_len(lang).min(*spec.chunk_chars.end()));
    if !CHUNK_LEN_RANGE.contains(&max_len) {
        return Err(ApiError::bad_request(format!(
            "max_chunk_length must be between {} and {}",
            CHUNK_LEN_RANGE.start(),
            CHUNK_LEN_RANGE.end()
        )));
    }
    Ok(max_len.clamp(*spec.chunk_chars.start(), *spec.chunk_chars.end()))
}

/// `/v1/health` keeps the historical `supertonic-3` name except for engines other than Supertonic (and the mock).
pub fn health_model(spec: &EngineSpec) -> &'static str {
    // `supertonic-3` is the `supertonic serve` wire value; the mock engine stands in for it.
    match spec.name {
        "supertonic" | "mock" => "supertonic-3",
        name => name,
    }
}

/// OpenAI voice names, used only when no loaded style has that name.
fn openai_alias(voice: &str) -> Option<&'static str> {
    Some(match voice {
        "alloy" => "M1",
        "echo" => "M2",
        "fable" => "M3",
        "onyx" => "M4",
        "nova" => "F1",
        "shimmer" => "F2",
        "ash" => "M5",
        "verse" => "M2",
        "ballad" => "F3",
        "coral" => "F4",
        "sage" => "F5",
        _ => return None,
    })
}

/// An OpenAI alias for an unknown voice: a built-in style name, or without a styles engine
/// (no built-ins) the default voice.
pub fn resolve_voice(st: &AppState, voice: String) -> String {
    match openai_alias(&voice) {
        Some(a) if st.engines.for_voice(&voice).is_none() => {
            if st.engines.has_styles() {
                a.to_string()
            } else {
                st.default_voice()
            }
        }
        _ => voice,
    }
}

/// `wav` or `mp3`, case-insensitive.
pub fn response_format(requested: Option<&str>) -> Result<&'static str, ApiError> {
    match requested.unwrap_or("wav") {
        f if f.eq_ignore_ascii_case("wav") => Ok("wav"),
        f if f.eq_ignore_ascii_case("mp3") => Ok("mp3"),
        f => Err(ApiError::bad_request(format!(
            "unsupported response_format '{f}' (use wav or mp3)"
        ))),
    }
}

/// Id of the document converting on `sched`'s engine; one on another engine doesn't hold it up.
pub fn converting_on(st: &AppState, sched: &Scheduler) -> Option<String> {
    let (id, voice) = st.jobs.converting()?;
    (st.engines.of(&voice).spec().name == sched.spec().name).then_some(id)
}
