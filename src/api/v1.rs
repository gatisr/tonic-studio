//! Drop-in `supertonic serve` v1.3.1 + OpenAI speech API.
use std::path::PathBuf;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{FromRequest, RawQuery, Request, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use utoipa::ToSchema;

use super::error::{ApiError, BadRequest, PayloadTooLarge, ServerError, Unavailable};
use super::{AppState, Binary, is_multipart, read_form};
use crate::chunker::{default_max_len, split_for_tts};
use crate::config::{CHUNK_LEN_RANGE, SPEED_RANGE};
use crate::preprocess::is_supported_lang;
use crate::scheduler::{EngineStatus, Priority, SynthJob};
use crate::styles::StyleKind;
use crate::{audio, engine::SynthError};

pub const TAG: &str = "Supertonic v1 (drop-in)";

/// Text limit per request (and per batch): ~10 min of audio held in memory at once.
/// Long documents belong in the Studio job queue.
const MAX_TEXT_CHARS: usize = 10_000;
/// Total silence between chunks per request or batch (`silence_duration` x chunk count).
const MAX_SILENCE_S: f32 = 120.0;

/// `POST /v1/tts` body (also used per batch item and internally by the studio preview).
#[derive(Debug, Default, Deserialize, ToSchema)]
#[schema(example = json!({"text": "Water leak detected in the kitchen.", "voice": "M3", "lang": "en", "steps": 10, "speed": 1.0}))]
pub struct TtsRequest {
    /// Text to speak; must not be blank.
    #[serde(default)]
    #[schema(
        required = true,
        min_length = 1,
        max_length = 10000,
        example = "Water leak detected in the kitchen."
    )]
    pub text: String,
    /// Style name from `GET /v1/styles`.
    #[schema(default = "M1")]
    pub voice: Option<String>,
    /// Language code (`GET /api/config` lists them); `na` = language-neutral.
    #[schema(default = "na", example = "en")]
    pub lang: Option<String>,
    /// Diffusion steps (quality vs. speed).
    #[schema(minimum = 1, maximum = 100, default = 10)]
    pub steps: Option<u32>,
    #[schema(minimum = 0.7, maximum = 2.0, default = 1.0)]
    pub speed: Option<f32>,
    /// Max characters per synthesized chunk. Default 300 (120 for `ko`/`ja`).
    #[schema(minimum = 20, maximum = 1000)]
    pub max_chunk_length: Option<usize>,
    /// Seconds of silence between chunks; in total (times the chunk count) at most 120.
    #[schema(minimum = 0.0, maximum = 10.0, default = 0.3)]
    pub silence_duration: Option<f32>,
    /// `wav` (44.1 kHz 16-bit mono) or `mp3` (128 kbps); case-insensitive.
    #[schema(default = "wav", example = "wav")]
    pub response_format: Option<String>,
}

pub struct Synthesized {
    pub bytes: Vec<u8>,
    pub format: &'static str,
    pub duration_s: f64,
    pub sample_rate: u32,
}

impl IntoResponse for Synthesized {
    fn into_response(self) -> Response {
        let ctype = if self.format == "mp3" {
            "audio/mpeg"
        } else {
            "audio/wav"
        };
        let mut res = ([(header::CONTENT_TYPE, ctype)], self.bytes).into_response();
        res.extensions_mut()
            .insert(super::activity::AudioMs((self.duration_s * 1000.0) as u64));
        res
    }
}

/// Validate, chunk, run one scheduler job and encode. Cancelled if the caller's future is dropped.
pub async fn synthesize(
    st: &AppState,
    prio: Priority,
    r: TtsRequest,
) -> Result<Synthesized, ApiError> {
    let (job, format) = prepare(r)?;
    check_silence([&job])?;
    run(st, prio, job, format).await
}

/// Silence is inserted between chunks: tiny chunks with long gaps would otherwise build hours
/// of audio (gigabytes in memory) from one short request, or a batch of them.
fn check_silence<'a>(jobs: impl IntoIterator<Item = &'a SynthJob>) -> Result<(), ApiError> {
    let total: f32 = jobs
        .into_iter()
        .map(|j| j.silence_s * j.chunks.len() as f32)
        .sum();
    if total > MAX_SILENCE_S {
        return Err(ApiError::bad_request(format!(
            "too much silence ({total:.0} s, at most {MAX_SILENCE_S} s): lower \
             silence_duration or raise max_chunk_length"
        )));
    }
    Ok(())
}

/// Validate and chunk a request into a scheduler job and its output format.
fn prepare(r: TtsRequest) -> Result<(SynthJob, &'static str), ApiError> {
    let text = r.text.trim();
    if text.is_empty() {
        return Err(ApiError::bad_request("text must not be empty"));
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(too_long());
    }
    let lang = r.lang.unwrap_or_else(|| "na".into());
    if !is_supported_lang(&lang) {
        return Err(ApiError::bad_request(format!("unsupported lang '{lang}'")));
    }
    let steps = r.steps.unwrap_or(10);
    let speed = r.speed.unwrap_or(1.0);
    let silence_s = r.silence_duration.unwrap_or(0.3);
    if !(1..=100).contains(&steps) {
        return Err(ApiError::bad_request("steps must be between 1 and 100"));
    }
    if !SPEED_RANGE.contains(&speed) {
        return Err(ApiError::bad_request(format!(
            "speed must be between {} and {}",
            SPEED_RANGE.start(),
            SPEED_RANGE.end()
        )));
    }
    if !(0.0..=10.0).contains(&silence_s) {
        return Err(ApiError::bad_request(
            "silence_duration must be between 0 and 10 seconds",
        ));
    }
    let format = match r.response_format.as_deref().unwrap_or("wav") {
        f if f.eq_ignore_ascii_case("wav") => "wav",
        f if f.eq_ignore_ascii_case("mp3") => "mp3",
        f => {
            return Err(ApiError::bad_request(format!(
                "unsupported response_format '{f}' (use wav or mp3)"
            )));
        }
    };
    let max_len = r.max_chunk_length.unwrap_or_else(|| default_max_len(&lang));
    if !CHUNK_LEN_RANGE.contains(&max_len) {
        return Err(ApiError::bad_request(format!(
            "max_chunk_length must be between {} and {}",
            CHUNK_LEN_RANGE.start(),
            CHUNK_LEN_RANGE.end()
        )));
    }
    let job = SynthJob {
        chunks: split_for_tts(text, &lang, max_len),
        lang,
        voice: r.voice.unwrap_or_else(|| "M1".into()),
        steps,
        speed,
        silence_s,
    };
    Ok((job, format))
}

/// Run a prepared job on the scheduler and encode the result.
async fn run(
    st: &AppState,
    prio: Priority,
    job: SynthJob,
    format: &'static str,
) -> Result<Synthesized, ApiError> {
    // "API first" switched off in the Studio: wait for the document converting now, not for
    // the next ones (the worker claims those at once). A client disconnecting ends the wait.
    if prio == Priority::Realtime && !st.jobs.api_priority() {
        let converting = st.jobs.converting();
        // Not while the engine is down: the scheduler answers that at once (the document can't end).
        while converting.is_some()
            && st.jobs.converting() == converting
            && st.scheduler.status() == EngineStatus::Ready
        {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    let samples = st.scheduler.synth(prio, job, cancel).await?;
    let sample_rate = st.scheduler.sample_rate();
    let duration_s = samples.len() as f64 / f64::from(sample_rate);
    let bytes = if format == "mp3" {
        tokio::task::spawn_blocking(move || audio::mp3_bytes(&samples, sample_rate, 128))
            .await
            .map_err(|e| SynthError::Backend(e.to_string()))?
            .map_err(|e| SynthError::Backend(format!("mp3 encoding failed: {e:#}")))?
    } else {
        audio::wav_bytes(&samples, sample_rate)
    };
    Ok(Synthesized {
        bytes,
        format,
        duration_s,
        sample_rate,
    })
}

/// Wire name of the engine state: `loading`, `ok` or `error`.
pub(crate) fn engine_status(st: &AppState) -> &'static str {
    match st.scheduler.status() {
        EngineStatus::Loading => "loading",
        EngineStatus::Ready => "ok",
        EngineStatus::Failed(_) => "error",
    }
}

#[derive(Serialize, ToSchema)]
pub struct Health {
    /// `loading`, `ok` or `error`.
    #[schema(example = "ok")]
    status: &'static str,
    #[schema(example = "supertonic-3")]
    model: &'static str,
    #[schema(example = 44100)]
    sample_rate: u32,
    /// Server version.
    version: &'static str,
    /// Number of loaded voice styles.
    #[schema(example = 10)]
    voices_loaded: usize,
}

/// Engine health
///
/// `status` is `loading` until the ONNX models (and, on first start, their ~400 MB download)
/// are ready, `ok` when ready, and `error` if loading failed.
#[utoipa::path(get, path = "/v1/health", tag = TAG, responses((status = 200, body = Health)))]
pub async fn health(State(st): State<AppState>) -> Json<Health> {
    Json(Health {
        status: engine_status(&st),
        model: "supertonic-3",
        sample_rate: st.scheduler.sample_rate(),
        version: env!("CARGO_PKG_VERSION"),
        voices_loaded: st.styles.len(),
    })
}

#[derive(Serialize, ToSchema)]
pub struct StyleInfo {
    #[schema(example = "F1")]
    name: String,
    kind: StyleKind,
    /// File of a custom style; `null` for built-ins.
    #[schema(value_type = Option<String>)]
    path: Option<PathBuf>,
}

#[derive(Serialize, ToSchema)]
pub struct StyleList {
    styles: Vec<StyleInfo>,
}

/// List voice styles
///
/// Built-in voices (`M1`..`M5`, `F1`..`F5`) and imported custom styles. Any `name` can be used
/// as `voice`.
#[utoipa::path(get, path = "/v1/styles", tag = TAG, responses((status = 200, body = StyleList)))]
pub async fn styles(State(st): State<AppState>) -> Json<StyleList> {
    let styles = st.styles.list().into_iter();
    let styles = styles.map(|(name, kind, path)| StyleInfo { name, kind, path });
    Json(StyleList {
        styles: styles.collect(),
    })
}

/// Style JSON as exported by Supertonic (`style_ttl` + `style_dp` tensors).
#[derive(ToSchema)]
#[allow(dead_code)] // documents the body; the handler validates it as raw JSON
pub struct StyleImport {
    /// 1-64 characters of `A-Z a-z 0-9 _ -`; must not be a built-in name.
    #[schema(pattern = "^[A-Za-z0-9_-]{1,64}$", example = "MyVoice")]
    name: String,
    /// `{"dims": [1, n, m], "data": [...]}`: nested (or flat) number arrays matching `dims`.
    style_ttl: Value,
    /// Same shape as `style_ttl`.
    style_dp: Value,
}

#[derive(ToSchema)]
#[allow(dead_code)]
pub struct StyleImportForm {
    /// Style JSON file (`style_ttl` + `style_dp`).
    #[schema(value_type = String, format = Binary)]
    file: Vec<u8>,
    /// Style name; default: the file name without extension.
    name: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct StyleImported {
    #[schema(example = "MyVoice")]
    name: String,
    /// Path of the stored JSON file on the server.
    #[schema(value_type = String, example = "/data/custom_styles/MyVoice.json")]
    stored_at: PathBuf,
}

/// Import a custom voice style
///
/// Send the style as a JSON body (with `name`) or as a multipart `file` upload (name from the
/// `name` field, else the file name without extension). The style is validated (tensor dims must
/// match the built-in styles), stored under `DATA_DIR/custom_styles/` and hot-loaded. Built-in
/// names can never be overwritten; existing custom names need `?overwrite=true`. Body limit: 10 MB.
#[utoipa::path(post, path = "/v1/styles/import", tag = TAG,
    params(("overwrite" = Option<bool>, Query,
        description = "Replace an existing custom style with the same name (`true` or `1`).")),
    request_body(content(
        (StyleImport = "application/json"),
        (StyleImportForm = "multipart/form-data"),
    )),
    responses(
        (status = 200, description = "Stored and loaded.", body = StyleImported),
        BadRequest, PayloadTooLarge, ServerError, Unavailable,
    ),
)]
pub async fn import_style(
    State(st): State<AppState>,
    RawQuery(query): RawQuery,
    req: Request,
) -> Result<Json<StyleImported>, ApiError> {
    let overwrite = query_flag(query.as_deref(), "overwrite");
    let (name, style) = if is_multipart(&req) {
        let mut form = read_form(req).await?;
        let (file_name, bytes) = form
            .file
            .ok_or_else(|| ApiError::bad_request("missing 'file' field"))?;
        let stem = std::path::Path::new(&file_name)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned());
        let name = form.fields.remove("name").filter(|n| !n.trim().is_empty());
        (name.or(stem), parse_json(&bytes)?)
    } else {
        let bytes = Bytes::from_request(req, &())
            .await
            .map_err(|e| ApiError::rejection(e.status(), e.body_text()))?;
        let v = parse_json(&bytes)?;
        (v["name"].as_str().map(str::to_string), v)
    };
    let name = name.ok_or_else(|| ApiError::bad_request("missing style 'name'"))?;
    let name = name.trim();
    if overwrite {
        st.jobs.ensure_voice_free(name)?;
    }
    let stored_at = st
        .styles
        .import(&st.config.custom_styles_dir(), name, &style, overwrite)?;
    Ok(Json(StyleImported {
        name: name.into(),
        stored_at,
    }))
}

fn too_long() -> ApiError {
    ApiError::bad_request(format!(
        "text is longer than {MAX_TEXT_CHARS} characters (use the Studio for long documents)"
    ))
}

fn parse_json(bytes: &[u8]) -> Result<Value, ApiError> {
    serde_json::from_slice(bytes).map_err(|e| ApiError::bad_request(format!("invalid JSON: {e}")))
}

/// `true` if `key=true|1` appears in the raw query string.
pub fn query_flag(query: Option<&str>, key: &str) -> bool {
    query.unwrap_or("").split('&').any(|kv| {
        kv.split_once('=')
            .is_some_and(|(k, v)| k == key && matches!(v, "true" | "1"))
    })
}

/// Synthesize speech
///
/// Splits the text into sentence chunks of at most `max_chunk_length` characters, synthesizes
/// them and joins them with `silence_duration` seconds of silence. Returns the audio bytes
/// directly. Runs at realtime priority, ahead of studio previews and document chunks.
#[utoipa::path(post, path = "/v1/tts", tag = TAG, request_body = TtsRequest, responses(
    (status = 200, description = "Audio bytes, per `response_format`.", content(
        (inline(Binary) = "audio/wav"), (inline(Binary) = "audio/mpeg"))),
    BadRequest, ServerError, Unavailable,
))]
pub async fn tts(
    State(st): State<AppState>,
    Json(r): Json<TtsRequest>,
) -> Result<Synthesized, ApiError> {
    synthesize(&st, Priority::Realtime, r).await
}

/// OpenAI speech request. A `model` field (`tts-1`, `tts-1-hd`, `supertonic-3`) is accepted and
/// ignored.
#[derive(Debug, Deserialize, ToSchema)]
#[schema(example = json!({"model": "tts-1", "input": "Water leak detected in the kitchen.", "voice": "nova", "lang": "en"}))]
pub struct SpeechRequest {
    /// Text to speak; must not be blank.
    #[serde(default)]
    #[schema(
        required = true,
        min_length = 1,
        max_length = 10000,
        example = "Water leak detected in the kitchen."
    )]
    input: String,
    /// Style name, or an OpenAI voice name (`alloy`, `ash`, `ballad`, `coral`, `echo`, `fable`,
    /// `onyx`, `nova`, `sage`, `shimmer`, `verse`) when no style with that name is loaded.
    /// Defaults to the server's `DEFAULT_VOICE` (`M3` unless configured).
    voice: Option<String>,
    /// `mp3` or `wav`.
    #[schema(default = "mp3")]
    response_format: Option<String>,
    /// OpenAI's range; clamped to what the model supports (0.7–2.0).
    #[schema(minimum = 0.25, maximum = 4.0, default = 1.0)]
    speed: Option<f32>,
    /// Extension (not in OpenAI's API). Defaults to the server's `DEFAULT_LANG` (`en` unless configured).
    lang: Option<String>,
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

/// OpenAI-compatible speech
///
/// OpenAI `POST /v1/audio/speech` shape. `response_format` defaults to `mp3` and only `mp3` /
/// `wav` are supported. `voice` and `lang` default to the server's `DEFAULT_VOICE` and
/// `DEFAULT_LANG`. Steps are always the `/v1/tts` default (10).
///
/// **Voice aliases.** If `voice` is not a loaded style name, OpenAI voice names map to built-in
/// voices: `alloy`→M1, `echo`→M2, `fable`→M3, `onyx`→M4, `ash`→M5, `verse`→M2, `nova`→F1,
/// `shimmer`→F2, `ballad`→F3, `coral`→F4, `sage`→F5. A loaded style with the same name wins.
#[utoipa::path(post, path = "/v1/audio/speech", tag = TAG, request_body = SpeechRequest, responses(
    (status = 200, description = "Audio bytes, per `response_format`.", content(
        (inline(Binary) = "audio/mpeg"), (inline(Binary) = "audio/wav"))),
    BadRequest, ServerError, Unavailable,
))]
pub async fn speech(
    State(st): State<AppState>,
    Json(r): Json<SpeechRequest>,
) -> Result<Synthesized, ApiError> {
    let voice = match r.voice {
        Some(v) => match openai_alias(&v) {
            Some(a) if st.styles.get(&v).is_none() => a.to_string(),
            _ => v,
        },
        None => st.config.default_voice.clone(),
    };
    let req = TtsRequest {
        text: r.input,
        voice: Some(voice),
        lang: Some(r.lang.unwrap_or_else(|| st.config.default_lang.clone())),
        speed: r
            .speed
            .map(|v| v.clamp(*SPEED_RANGE.start(), *SPEED_RANGE.end())),
        response_format: Some(r.response_format.unwrap_or_else(|| "mp3".into())),
        ..Default::default()
    };
    synthesize(&st, Priority::Realtime, req).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct BatchRequest {
    #[schema(min_items = 1, max_items = 64)]
    items: Vec<TtsRequest>,
}

#[derive(Serialize, ToSchema)]
pub struct BatchItem {
    /// WAV or MP3 bytes, base64 (standard alphabet, padded).
    #[schema(content_encoding = "base64", example = "UklGR...")]
    audio_base64: String,
    /// Audio length in seconds.
    #[schema(example = 0.91)]
    duration_s: f64,
    /// `wav` or `mp3`.
    #[schema(example = "wav")]
    format: &'static str,
    #[schema(example = 44100)]
    sample_rate: u32,
}

#[derive(Serialize, ToSchema)]
pub struct BatchResponse {
    /// One result per request item, in order.
    items: Vec<BatchItem>,
}

/// Synthesize several texts
///
/// 1 to 64 `/v1/tts` requests, synthesized one after another, with at most 10000 characters of
/// text and 120 s of silence in total. Every item is validated first; if any item fails, the
/// whole request fails with that item's error.
#[utoipa::path(post, path = "/v1/tts/batch", tag = TAG, request_body = BatchRequest, responses(
    (status = 200, body = BatchResponse),
    BadRequest, ServerError, Unavailable,
))]
pub async fn batch(
    State(st): State<AppState>,
    Json(r): Json<BatchRequest>,
) -> Result<Json<BatchResponse>, ApiError> {
    if r.items.is_empty() || r.items.len() > 64 {
        return Err(ApiError::bad_request("items must contain 1..=64 requests"));
    }
    if r.items
        .iter()
        .map(|i| i.text.chars().count())
        .sum::<usize>()
        > MAX_TEXT_CHARS
    {
        return Err(too_long());
    }
    // Every item is validated before any is synthesized, and the silence cap spans the batch.
    let jobs = r
        .items
        .into_iter()
        .map(prepare)
        .collect::<Result<Vec<_>, _>>()?;
    check_silence(jobs.iter().map(|(j, _)| j))?;
    let mut items = Vec::with_capacity(jobs.len());
    for (job, format) in jobs {
        let s = run(&st, Priority::Realtime, job, format).await?;
        items.push(BatchItem {
            audio_base64: base64::engine::general_purpose::STANDARD.encode(&s.bytes),
            duration_s: s.duration_s,
            format: s.format,
            sample_rate: s.sample_rate,
        });
    }
    Ok(Json(BatchResponse { items }))
}
