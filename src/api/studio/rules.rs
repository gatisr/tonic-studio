//! Text normalizer rules: view, replace, restore and try them.
use std::sync::PoisonError;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use utoipa::ToSchema;

use super::{ApiResult, TAG};
use crate::api::AppState;
use crate::api::error::{ApiError, BadRequest, ServerError};
use crate::preprocess::{self, ActiveRules};

/// Text normalizer rules in effect.
#[derive(Debug, Serialize, ToSchema)]
pub struct Normalizers {
    /// The rules as written (`{"<lang>" | "*": {"replace": [[from, to]], "regex": [[pattern,
    /// replacement]], "numbers": {..}, "letters": {..}, "questions": {"enabled": bool, "prefix": "..",
    /// "question_words": [..], "lead": [..], "prepositions": [..], "subordinators": [..]}, "abbreviations": {"never_end": [..],
    /// "may_end": [..]}, "chapter_words": [..], "max_chunk_len": n, "sample": ".."}}`, format of
    /// `src/normalizers.json`).
    #[schema(value_type = Object)]
    rules: serde_json::Value,
    /// `true`: the override file `{DATA_DIR}/normalizers.json` is in use; `false`: the built-in
    /// rules.
    custom: bool,
}

/// New rules (replace all of them).
#[derive(Debug, Deserialize, ToSchema)]
#[schema(example = json!({"rules": {"*": {"replace": [["&", " and "]]}}}))]
pub struct NormalizersUpdate {
    #[schema(value_type = Object)]
    rules: serde_json::Value,
}

/// Text to run through the rules (max 10 000 characters).
#[derive(Debug, Deserialize, ToSchema)]
#[schema(example = json!({"text": "Mail me@example.com, e.g., today.", "lang": "en"}))]
pub struct NormalizerTest {
    text: String,
    lang: String,
    /// Draft rules to try (not saved); omitted: the rules in effect.
    #[schema(value_type = Option<Object>)]
    rules: Option<serde_json::Value>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct NormalizedText {
    /// The text after the rules (NFC; before the model's unsupported-character cleanup).
    text: String,
}

const MAX_TEST_CHARS: usize = 10_000;

/// Serializes rule changes so the override file and the rules in effect stay in sync.
static RULES_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn normalizers() -> Normalizers {
    let active = preprocess::active_rules();
    Normalizers {
        rules: active.json.clone(),
        custom: active.custom,
    }
}

/// The full error (with the server path) goes to the log only, like `From<JobError>`.
fn internal(action: &str, path: &std::path::Path, e: std::io::Error) -> ApiError {
    tracing::error!("{action} {}: {e}", path.display());
    let message = format!("could not {action} the text rules: {e}");
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", message)
}

/// Text normalizer rules
///
/// The per-language rules that turn text into speakable words before synthesis (replacements,
/// regexes, number and letter names), applied to `/v1` and document requests alike.
#[utoipa::path(get, path = "/api/normalizers", tag = TAG, responses((status = 200, body = Normalizers)))]
pub async fn get_normalizers() -> Json<Normalizers> {
    Json(normalizers())
}

/// Replace the text normalizer rules
///
/// Validated (regexes compile, numbers/letters complete, keys `*` or a supported language), saved
/// as `{DATA_DIR}/normalizers.json` and used from the next chunk on.
#[utoipa::path(put, path = "/api/normalizers", tag = TAG, request_body = NormalizersUpdate, responses(
    (status = 200, description = "The rules now in effect.", body = Normalizers), BadRequest, ServerError,
))]
pub async fn put_normalizers(
    State(st): State<AppState>,
    Json(body): Json<NormalizersUpdate>,
) -> ApiResult<Json<Normalizers>> {
    let active = ActiveRules::new(body.rules, true).map_err(ApiError::bad_request)?;
    let path = preprocess::rules_path(&st.config.data_dir);
    let tmp = path.with_extension("json.tmp");
    let _lock = RULES_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    // Temp file + rename: a crash never leaves a half-written override.
    serde_json::to_string_pretty(&active.json)
        .map_err(std::io::Error::other)
        .and_then(|json| std::fs::write(&tmp, json + "\n"))
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| internal("save", &path, e))?;
    preprocess::set_rules(active);
    tracing::info!("custom text rules saved");
    Ok(Json(normalizers()))
}

/// Restore the built-in text normalizer rules
///
/// Deletes the override file `{DATA_DIR}/normalizers.json` (if any).
#[utoipa::path(delete, path = "/api/normalizers", tag = TAG, responses(
    (status = 200, description = "The built-in rules, now in effect.", body = Normalizers), ServerError,
))]
pub async fn delete_normalizers(State(st): State<AppState>) -> ApiResult<Json<Normalizers>> {
    let path = preprocess::rules_path(&st.config.data_dir);
    let _lock = RULES_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(internal("delete", &path, e));
        }
        _ => preprocess::set_rules(ActiveRules::builtin()),
    }
    tracing::info!("built-in text rules restored");
    Ok(Json(normalizers()))
}

/// Try the text normalizer rules
///
/// Runs `text` through the language's and the shared `*` rules: the draft `rules` if given (not
/// saved), else the rules in effect.
#[utoipa::path(post, path = "/api/normalizers/test", tag = TAG, request_body = NormalizerTest, responses(
    (status = 200, body = NormalizedText), BadRequest,
))]
pub async fn test_normalizers(Json(t): Json<NormalizerTest>) -> ApiResult<Json<NormalizedText>> {
    if !preprocess::is_supported_lang(&t.lang) {
        return Err(ApiError::bad_request(format!(
            "unsupported lang '{}'",
            t.lang
        )));
    }
    if t.text.chars().count() > MAX_TEST_CHARS {
        return Err(ApiError::bad_request(format!(
            "'text' is longer than {MAX_TEST_CHARS} characters"
        )));
    }
    let text = match t.rules {
        Some(draft) => {
            let rules =
                preprocess::parse_rules(&draft.to_string()).map_err(ApiError::bad_request)?;
            preprocess::apply_rules(&t.text, &t.lang, &rules)
        }
        None => preprocess::apply_rules(&t.text, &t.lang, &preprocess::active_rules().rules),
    };
    Ok(Json(NormalizedText {
        text: text.nfc().collect(),
    }))
}
