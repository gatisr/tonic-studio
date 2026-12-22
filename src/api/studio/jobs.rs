//! Document jobs: create/parse, list/get, control (pause, resume, settings, partial save,
//! move to front, delete) and chunk editing.
use std::collections::HashMap;
use std::str::FromStr;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{FromRequest, Path, RawQuery, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{ApiResult, TAG, nonempty};
use crate::api::error::{ApiError, BadRequest, NotFound, PayloadTooLarge, ServerError};
use crate::api::v1::query_flag;
use crate::api::{AppState, is_multipart, read_form};
use crate::db::ChunkRow;
use crate::documents::{JobOptions, JobSettings, JobView};
use crate::input::{self, Book};

#[derive(Serialize, ToSchema)]
pub struct JobList {
    jobs: Vec<JobView>,
}

/// List jobs
///
/// All jobs, newest first.
#[utoipa::path(get, path = "/api/jobs", tag = TAG, responses((status = 200, body = JobList), ServerError))]
pub async fn list_jobs(State(st): State<AppState>) -> ApiResult<Json<JobList>> {
    Ok(Json(JobList {
        jobs: st.jobs.list()?,
    }))
}

/// Get a job
#[utoipa::path(get, path = "/api/jobs/{id}", tag = TAG, responses(
    (status = 200, body = JobView), NotFound, ServerError,
))]
pub async fn get_job(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<JobView>> {
    Ok(Json(st.jobs.get(&id)?))
}

/// Move a document to the front of the queue
///
/// The document is taken next. A running document yields after its current chunk (never
/// mid-chunk), goes back to `queued` and continues afterwards. Queued jobs' `queue_position`
/// updates are sent over `/api/events`. Not allowed for `completed` or `cancelled` jobs.
#[utoipa::path(post, path = "/api/jobs/{id}/move-to-front", tag = TAG, responses(
    (status = 200, description = "The updated job.", body = JobView), BadRequest, NotFound, ServerError,
))]
pub async fn move_to_front(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<JobView>> {
    Ok(Json(st.jobs.move_to_front(&id)?))
}

#[derive(Serialize, ToSchema)]
pub struct ChunkList {
    chunks: Vec<ChunkRow>,
}

/// List a job's chunks
///
/// The document's full text, chunk by chunk, in reading order, with each chunk's status.
/// `duration_ms` is frame-exact, so running sums of done chunks give their positions in the
/// merged MP3.
#[utoipa::path(get, path = "/api/jobs/{id}/chunks", tag = TAG, responses(
    (status = 200, body = ChunkList), NotFound, ServerError,
))]
pub async fn list_chunks(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<ChunkList>> {
    Ok(Json(ChunkList {
        chunks: st.jobs.chunks(&id)?,
    }))
}

/// Create-job fields (JSON body, or multipart text fields next to `file`). Missing settings use
/// the server defaults (`GET /api/config`).
#[derive(Debug, Default, Deserialize, ToSchema)]
#[schema(example = json!({"text": "Water leak detected in the kitchen.", "voice": "M3", "lang": "en", "steps": 8, "speed": 1.0, "bitrate_kbps": 96, "throttle_ms": 1500}))]
pub struct CreateJob {
    /// Default: the EPUB title or the file name (uploads), else the first line of the text
    /// (heading marks stripped, up to 8 words / 60 characters).
    title: Option<String>,
    /// Default: the EPUB author, else none.
    author: Option<String>,
    /// Document text (required without `file`). Chapters are detected from Markdown headings and
    /// `Chapter X` lines (per-language `chapter_words`).
    text: Option<String>,
    /// Style name. Default: `DEFAULT_VOICE`.
    voice: Option<String>,
    /// Default: `DEFAULT_LANG`.
    lang: Option<String>,
    /// Default: `DEFAULT_STEPS`.
    #[schema(minimum = 1, maximum = 50)]
    steps: Option<u32>,
    /// Default: `DEFAULT_SPEED`.
    #[schema(minimum = 0.7, maximum = 2.0)]
    speed: Option<f32>,
    /// MP3 bitrate: 64, 96 or 128.
    #[schema(default = 96)]
    bitrate_kbps: Option<u32>,
    /// Pause between chunks (CPU load: 0 Turbo, 1500 Balanced, 4000 Quiet). Default:
    /// `DEFAULT_THROTTLE_MS`.
    throttle_ms: Option<u64>,
}

/// Send `file`, or `text` without a file. Numeric fields are sent as text.
#[derive(Deserialize, ToSchema)]
#[allow(dead_code)] // documents the multipart body; `create_job` reads it field by field
pub struct CreateJobForm {
    /// `.epub`, `.docx`, `.txt`, `.md` or `.markdown` (text files must be UTF-8).
    #[schema(value_type = Option<String>, format = Binary)]
    file: Option<Vec<u8>>,
    #[serde(flatten)]
    fields: CreateJob,
}

/// Default title for pasted text: its first line (heading marks stripped), up to 8 words / 60 chars.
fn title_from_text(text: &str) -> String {
    let line = text
        .lines()
        .map(|l| l.trim_start_matches('#').trim())
        .find(|l| !l.is_empty());
    let words: Vec<&str> = line.unwrap_or("").split_whitespace().take(8).collect();
    let mut t: String = words.join(" ").chars().take(60).collect();
    t = t.trim_end_matches([',', ';', ':', '.']).to_string();
    if t.is_empty() { "Untitled".into() } else { t }
}

#[cfg(test)]
mod tests {
    #[test]
    fn title_from_text() {
        use super::title_from_text as t;
        assert_eq!(t("\n# Introduction\n\nText."), "Introduction");
        assert_eq!(
            t("A short report on household water use across the region this year."),
            "A short report on household water use across"
        );
        assert_eq!(t("   "), "Untitled");
    }
}

fn field_num<T: FromStr>(f: &HashMap<String, String>, key: &str) -> ApiResult<Option<T>> {
    f.get(key)
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .map(|v| {
            v.parse()
                .map_err(|_| ApiError::bad_request(format!("invalid '{key}': {v}")))
        })
        .transpose()
}

/// Create a document job
///
/// Send plain `text` as JSON, or a multipart form with a `file` (`.epub`, `.docx`, `.txt`, `.md`,
/// `.markdown`) and the same fields as text form fields. Either `text` or `file` is required.
/// Chapters come from EPUB spine documents, Markdown `#`/`##` headings, or `Chapter X` lines
/// (per-language `chapter_words`). The job is queued and starts when the worker is free. Body
/// limit: 200 MB; at most 20 million characters of text.
#[utoipa::path(post, path = "/api/jobs", tag = TAG,
    request_body(content((CreateJob = "application/json"), (CreateJobForm = "multipart/form-data"))),
    responses(
        (status = 201, description = "Job created.", body = JobView),
        BadRequest, PayloadTooLarge, ServerError,
    ),
)]
pub async fn create_job(State(st): State<AppState>, req: Request) -> ApiResult<Response> {
    let (book, c) = if is_multipart(&req) {
        let mut form = read_form(req, "file").await?;
        let f = &form.fields;
        let c = CreateJob {
            steps: field_num(f, "steps")?,
            speed: field_num(f, "speed")?,
            bitrate_kbps: field_num(f, "bitrate_kbps")?,
            throttle_ms: field_num(f, "throttle_ms")?,
            title: form.fields.remove("title"),
            author: form.fields.remove("author"),
            text: form.fields.remove("text"),
            voice: form.fields.remove("voice"),
            lang: form.fields.remove("lang"),
        };
        if form.file.is_some() && c.text.as_deref().is_some_and(|t| !t.trim().is_empty()) {
            return Err(ApiError::bad_request(
                "send either 'text' or 'file', not both",
            ));
        }
        let book = match form.file {
            Some((name, bytes)) => {
                Some(parse_upload(name, bytes, c.title.clone(), c.author.clone()).await?)
            }
            None => None,
        };
        (book, c)
    } else {
        (None, json_body::<CreateJob>(req).await?)
    };
    let voice = nonempty(c.voice.clone()).unwrap_or_else(|| st.default_voice());
    let opts = JobOptions {
        steps: super::super::v1_limits::studio_steps(&st, &voice, c.steps),
        voice,
        lang: nonempty(c.lang.clone()).unwrap_or_else(|| st.default_lang()),
        speed: c.speed.unwrap_or(st.config.default_speed),
        bitrate_kbps: c.bitrate_kbps.unwrap_or(96),
        throttle_ms: c.throttle_ms.unwrap_or(st.config.default_throttle_ms),
    };
    // Chunking + inserting a long book takes a while: keep it off the async workers.
    let jobs = st.jobs.clone();
    let job = tokio::task::spawn_blocking(move || -> ApiResult<JobView> {
        let book = match book {
            Some(b) => b,
            None => plain_book(&c)?,
        };
        Ok(jobs.create(book, opts)?)
    })
    .await??;
    Ok((StatusCode::CREATED, Json(job)).into_response())
}

fn plain_book(c: &CreateJob) -> ApiResult<Book> {
    let text = c.text.as_deref().unwrap_or("").trim();
    if text.is_empty() {
        return Err(ApiError::bad_request("'text' or 'file' is required"));
    }
    let title = nonempty(c.title.clone()).unwrap_or_else(|| title_from_text(text));
    let author = nonempty(c.author.clone());
    Ok(input::parse_plain(&title, author.as_deref(), text))
}

async fn parse_upload(
    name: String,
    bytes: Bytes,
    title: Option<String>,
    author: Option<String>,
) -> ApiResult<Book> {
    tokio::task::spawn_blocking(move || {
        input::parse_upload(&name, &bytes, title.as_deref(), author.as_deref())
    })
    .await?
    .map_err(|e| ApiError::bad_request(format!("{e:#}")))
}

#[derive(ToSchema)]
#[allow(dead_code)] // documents the multipart body
pub struct ParseForm {
    /// `.epub`, `.docx`, `.txt`, `.md` or `.markdown` (text files must be UTF-8).
    #[schema(value_type = String, format = Binary)]
    file: Vec<u8>,
}

#[derive(Serialize, ToSchema)]
#[schema(example = json!({"title": "My Book", "author": null, "lang": "en", "chapters": [{"title": "Chapter 1", "chars": 1234}]}))]
pub struct ParsedDocument {
    /// EPUB title, or the file name without extension.
    title: String,
    author: Option<String>,
    /// The EPUB's `dc:language` as a supported language code (`en-US` → `en`); `null` when
    /// missing or unsupported, and for other formats.
    lang: Option<String>,
    chapters: Vec<ParsedChapter>,
}

#[derive(Serialize, ToSchema)]
pub struct ParsedChapter {
    title: String,
    /// Characters of text in the chapter.
    chars: usize,
}

/// Parse a document without creating a job
///
/// Returns the title, author, language (EPUB only) and chapters detected in an uploaded `.epub`,
/// `.docx`, `.txt`, `.md` or `.markdown` file. The UI uses it to pre-fill the form. Body limit:
/// 200 MB.
#[utoipa::path(post, path = "/api/parse", tag = TAG,
    request_body(content = ParseForm, content_type = "multipart/form-data"),
    responses((status = 200, body = ParsedDocument), BadRequest, PayloadTooLarge, ServerError),
)]
pub async fn parse(req: Request) -> ApiResult<Json<ParsedDocument>> {
    let form = read_form(req, "file").await?;
    let (name, bytes) = form
        .file
        .ok_or_else(|| ApiError::bad_request("missing 'file' field"))?;
    let book = parse_upload(name, bytes, None, None).await?;
    let chapters = book.chapters.into_iter().map(|c| ParsedChapter {
        chars: c.text.chars().count(),
        title: c.title,
    });
    Ok(Json(ParsedDocument {
        title: book.title,
        author: book.author,
        lang: book.lang,
        chapters: chapters.collect(),
    }))
}

async fn json_body<T: DeserializeOwned>(req: Request) -> ApiResult<T> {
    Json::<T>::from_request(req, &())
        .await
        .map(|Json(v)| v)
        .map_err(|e| ApiError::rejection(e.status(), e.body_text()))
}

/// Optional JSON body: empty → `T::default()`.
fn optional_json<T: DeserializeOwned + Default>(body: &Bytes) -> ApiResult<T> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(body).map_err(|e| ApiError::bad_request(format!("invalid JSON: {e}")))
}

/// Pause a job
///
/// Allowed for `queued` and `running` jobs. Returns once the worker has released the job (about
/// 150 ms); the job is then `paused`.
#[utoipa::path(post, path = "/api/jobs/{id}/pause", tag = TAG, responses(
    (status = 200, description = "The updated job.", body = JobView), BadRequest, NotFound, ServerError,
))]
pub async fn pause(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<JobView>> {
    Ok(Json(st.jobs.pause(&id).await?))
}

/// Resume a job
///
/// Queues a `paused`, `paused_error` or `failed` job again. Also continues a partially saved
/// document (`completed` with `can_continue: true`, see `finish-partial`): generation picks up
/// the unfinished chunks, and the final merge replaces the partial MP3. The optional body changes
/// settings first (same as `PATCH /api/jobs/{id}`); an empty body keeps them. 400 for any other
/// state (e.g. a fully completed job).
#[utoipa::path(post, path = "/api/jobs/{id}/resume", tag = TAG,
    request_body(content = Option<JobSettings>, example = json!({"throttle_ms": 0})),
    responses(
        (status = 200, description = "The updated job.", body = JobView), BadRequest, NotFound, ServerError,
    ),
)]
pub async fn resume(
    State(st): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<JobView>> {
    let settings: JobSettings = optional_json(&body)?;
    Ok(Json(st.jobs.resume(&id, settings).await?))
}

/// Change job settings live
///
/// Any subset of `throttle_ms`, `steps`, `speed`. Applies from the next chunk, also while the job
/// is running or paused, and is kept for a later `resume`. Rejected (400) only for `cancelled`
/// jobs.
#[utoipa::path(patch, path = "/api/jobs/{id}", tag = TAG, request_body = JobSettings, responses(
    (status = 200, description = "The updated job.", body = JobView), BadRequest, NotFound, ServerError,
))]
pub async fn update_job(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(s): Json<JobSettings>,
) -> ApiResult<Json<JobView>> {
    Ok(Json(st.jobs.update_settings(&id, s)?))
}

/// Save a partial MP3
///
/// Stops the job and merges the chunks finished so far into a playable MP3 with chapters. The job
/// ends `completed` with `has_output: true` and `can_continue: true` (or `failed` if merging
/// fails); chunk files are kept so `resume` can continue it later. Allowed for `queued`,
/// `running`, `paused`, `paused_error` and `failed` jobs with at least one finished chunk.
#[utoipa::path(post, path = "/api/jobs/{id}/finish-partial", tag = TAG, responses(
    (status = 200, description = "The updated job.", body = JobView), BadRequest, NotFound, ServerError,
))]
pub async fn finish_partial(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<JobView>> {
    Ok(Json(st.jobs.finish_partial(&id).await?))
}

/// Cancel and delete a job
///
/// Works in any state except `merging` (400; retry once the MP3 is built): stops the job if it is
/// running, deletes its chunk files and database rows, and sends a `deleted` SSE event. The merged
/// MP3 in `OUTPUT_DIR` is kept unless `delete_output=true`.
#[utoipa::path(delete, path = "/api/jobs/{id}", tag = TAG,
    params(("delete_output" = Option<bool>, Query,
        description = "Also delete the merged MP3 (`true` or `1`).")),
    responses((status = 204, description = "Deleted."), BadRequest, NotFound, ServerError),
)]
pub async fn delete_job(
    State(st): State<AppState>,
    Path(id): Path<String>,
    RawQuery(q): RawQuery,
) -> ApiResult<StatusCode> {
    st.jobs
        .delete(&id, query_flag(q.as_deref(), "delete_output"))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditChunk {
    /// New chunk text; must not be blank.
    #[schema(example = "Water leak detected in the kitchen.")]
    text: String,
}

/// Edit a chunk's text
///
/// Replaces the text of one chunk (typically the stuck `error_chunk_idx` of a `paused_error`
/// job), marks it pending and resumes the job. The job must be paused first (`paused`,
/// `paused_error` or `failed`).
#[utoipa::path(patch, path = "/api/jobs/{id}/chunks/{idx}", tag = TAG, request_body = EditChunk,
    responses(
        (status = 200, description = "The updated job.", body = JobView), BadRequest, NotFound, ServerError,
    ),
)]
pub async fn edit_chunk(
    State(st): State<AppState>,
    Path((id, idx)): Path<(String, i64)>,
    Json(e): Json<EditChunk>,
) -> ApiResult<Json<JobView>> {
    Ok(Json(st.jobs.edit_chunk(&id, idx, e.text).await?))
}

/// Skip a chunk
///
/// Marks the chunk `skipped` (left out of the MP3) and resumes the job. The job must be paused
/// first (`paused`, `paused_error` or `failed`).
#[utoipa::path(post, path = "/api/jobs/{id}/chunks/{idx}/skip", tag = TAG, responses(
    (status = 200, description = "The updated job.", body = JobView), BadRequest, NotFound, ServerError,
))]
pub async fn skip_chunk(
    State(st): State<AppState>,
    Path((id, idx)): Path<(String, i64)>,
) -> ApiResult<Json<JobView>> {
    Ok(Json(st.jobs.skip_chunk(&id, idx).await?))
}
