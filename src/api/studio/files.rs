//! Audio and file downloads (chunk audio, merged MP3, chapter ZIP), output files and voices.
use std::fmt::Write as _;
use std::path::{Path as FsPath, PathBuf};

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tokio_util::io::{ReaderStream, SyncIoBridge};
use tower::ServiceExt;
use tower_http::services::ServeFile;
use utoipa::ToSchema;

use super::{ApiResult, TAG};
use crate::api::error::{BadRequest, NotFound, RangeNotSatisfiable, ServerError};
use crate::api::{AppState, Binary};
use crate::documents::OutputFile;

/// `ServeFile` handles Range / If-* headers and the `audio/mpeg` content type.
async fn serve_file(path: PathBuf, req: Request) -> Response {
    match ServeFile::new(path).oneshot(req).await {
        Ok(res) => res.map(Body::new),
        Err(e) => match e {},
    }
}

/// Audio of one finished chunk
///
/// MP3 of a `done` chunk (incl. its trailing pause), e.g. to listen while the document is still
/// converting. 404 if the chunk is not done or its file is gone (chunk files are deleted after the
/// final full merge unless `KEEP_CHUNK_FILES=true`; a partial merge keeps them). Supports `Range`
/// requests.
#[utoipa::path(get, path = "/api/jobs/{id}/chunks/{idx}/audio", tag = TAG,
    params(("Range" = Option<String>, Header, description = "Byte range, e.g. `bytes=0-1023`.")),
    responses(
        (status = 200, description = "MP3 audio (`Accept-Ranges: bytes`).", body = inline(Binary), content_type = "audio/mpeg"),
        (status = 206, description = "Requested byte range (`Content-Range: bytes 0-1023/523000`).", body = inline(Binary), content_type = "audio/mpeg"),
        NotFound, RangeNotSatisfiable, ServerError,
    ),
)]
pub async fn chunk_audio(
    State(st): State<AppState>,
    Path((id, idx)): Path<(String, i64)>,
    req: Request,
) -> ApiResult<Response> {
    Ok(serve_file(st.jobs.chunk_audio_path(&id, idx)?, req).await)
}

/// Stream the merged MP3
///
/// The merged MP3 (complete or partial) for in-browser playback, with HTTP `Range` support for
/// seeking. 404 until the job has output (`has_output`).
#[utoipa::path(get, path = "/api/jobs/{id}/stream", tag = TAG,
    params(("Range" = Option<String>, Header, description = "Byte range, e.g. `bytes=0-1023`.")),
    responses(
        (status = 200, description = "MP3 audio (`Accept-Ranges: bytes`).", body = inline(Binary), content_type = "audio/mpeg"),
        (status = 206, description = "Requested byte range (`Content-Range: bytes 0-1023/523000`).", body = inline(Binary), content_type = "audio/mpeg"),
        NotFound, RangeNotSatisfiable, ServerError,
    ),
)]
pub async fn stream(
    State(st): State<AppState>,
    Path(id): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    Ok(serve_file(st.jobs.output_path(&id)?, req).await)
}

/// Download the merged MP3
///
/// Same file as `stream`, with `Content-Disposition: attachment` (file name `<title>_<id8>.mp3`;
/// non-ASCII names also as RFC 5987 `filename*`). The MP3 has ID3 chapters (`CHAP`/`CTOC`). 404
/// until the job has output.
#[utoipa::path(get, path = "/api/jobs/{id}/download", tag = TAG,
    params(("Range" = Option<String>, Header, description = "Byte range, e.g. `bytes=0-1023`.")),
    responses(
        (status = 200, description = "MP3 file.", body = inline(Binary), content_type = "audio/mpeg",
            headers(("Content-Disposition" = String, description = "`attachment; filename=\"<ascii>\"` (+ `filename*=UTF-8''...` for non-ASCII names)."))),
        (status = 206, description = "Requested byte range (`Content-Range: bytes 0-1023/523000`).", body = inline(Binary), content_type = "audio/mpeg"),
        NotFound, RangeNotSatisfiable, ServerError,
    ),
)]
pub async fn download(
    State(st): State<AppState>,
    Path(id): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    let path = st.jobs.output_path(&id)?;
    let name = file_name(&path, "document.mp3");
    let mut res = serve_file(path, req).await;
    if res.status().is_success() {
        set_attachment(&mut res, &name);
    }
    Ok(res)
}

#[derive(Serialize, ToSchema)]
pub struct FileList {
    files: Vec<OutputFile>,
}

/// List output MP3 files
///
/// Every MP3 in the output folder, newest first — including files whose document was deleted
/// (`job_id` null).
#[utoipa::path(get, path = "/api/files", tag = TAG, responses((status = 200, body = FileList), ServerError))]
pub async fn list_files(State(st): State<AppState>) -> ApiResult<Json<FileList>> {
    Ok(Json(FileList {
        files: st.jobs.output_files()?,
    }))
}

/// Download an output MP3
///
/// Served as an attachment with HTTP Range support.
#[utoipa::path(get, path = "/api/files/{name}", tag = TAG,
    params(
        ("name" = String, Path, description = "Bare `*.mp3` file name as listed by `GET /api/files`.", example = "My_Book_3f2a1b9c.mp3"),
        ("Range" = Option<String>, Header, description = "Byte range, e.g. `bytes=0-1023`."),
    ),
    responses(
        (status = 200, description = "MP3 file (`Accept-Ranges: bytes`).", body = inline(Binary), content_type = "audio/mpeg",
            headers(("Content-Disposition" = String, description = "`attachment; filename=...`"))),
        (status = 206, description = "Requested byte range (`Content-Range: bytes 0-1023/523000`).", body = inline(Binary), content_type = "audio/mpeg"),
        BadRequest, NotFound, RangeNotSatisfiable,
    ),
)]
pub async fn download_file(
    State(st): State<AppState>,
    Path(name): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    let mut res = serve_file(st.jobs.output_file_path(&name)?, req).await;
    if res.status().is_success() {
        set_attachment(&mut res, &name);
    }
    Ok(res)
}

/// Delete an output MP3
///
/// If the file belongs to a document, the document stays but loses its output (an SSE `job`
/// event is sent).
#[utoipa::path(delete, path = "/api/files/{name}", tag = TAG,
    params(("name" = String, Path, description = "Bare `*.mp3` file name as listed by `GET /api/files`.")),
    responses((status = 204, description = "Deleted."), BadRequest, NotFound, ServerError),
)]
pub async fn delete_file(
    State(st): State<AppState>,
    Path(name): Path<String>,
) -> ApiResult<StatusCode> {
    st.jobs.delete_output_file(&name)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Delete an imported voice
///
/// Removes a custom style (file and memory). Built-in voices, and voices an unfinished document
/// still reads with, cannot be deleted (400). Unknown name → 400 `unknown_voice`.
#[utoipa::path(delete, path = "/api/voices/{name}", tag = TAG,
    params(("name" = String, Path, description = "Custom style name.", example = "Mine")),
    responses((status = 204, description = "Deleted."), BadRequest, ServerError),
)]
pub async fn delete_voice(
    State(st): State<AppState>,
    Path(name): Path<String>,
) -> ApiResult<StatusCode> {
    st.jobs.ensure_voice_free(&name)?;
    st.styles.remove(&name)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Download chapters as a ZIP
///
/// One MP3 per chapter, cut from the merged output, streamed as a ZIP attachment
/// (`<title>_<id8>_chapters.zip`). 404 for an unknown job or before a merged MP3 exists.
#[utoipa::path(get, path = "/api/jobs/{id}/download/chapters.zip", tag = TAG, responses(
    (status = 200, description = "ZIP archive.", body = inline(Binary), content_type = "application/zip",
        headers(("Content-Disposition" = String, description = "`attachment; filename=...`"))),
    NotFound, ServerError,
))]
pub async fn chapters_zip(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    // The ZIP is cut from the merged MP3: 404 until one exists (not an empty 200 stream).
    let out = st.jobs.output_path(&id)?;
    let name = out
        .file_stem()
        .map(|s| format!("{}_chapters.zip", s.to_string_lossy()));
    let (writer, reader) = tokio::io::duplex(64 * 1024);
    let writer = SyncIoBridge::new(writer);
    let jobs = st.jobs.clone();
    // shortcut: errors after headers are sent only truncate the stream (logged); fine for a download.
    tokio::task::spawn_blocking(move || {
        if let Err(e) = jobs.write_chapters_zip(&id, writer) {
            tracing::warn!("chapters zip for {id} failed: {e}");
        }
    });
    let mut res = Body::from_stream(ReaderStream::new(reader)).into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    set_attachment(&mut res, name.as_deref().unwrap_or("chapters.zip"));
    Ok(res)
}

fn file_name(path: &FsPath, fallback: &str) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| fallback.into())
}

/// `attachment; filename="<ascii>"` plus RFC 5987 `filename*` when the name is not plain ASCII.
fn set_attachment(res: &mut Response, name: &str) {
    let ascii: String = name
        .chars()
        .map(|c| match c {
            ' '..='~' if c != '"' && c != '\\' => c,
            _ => '_',
        })
        .collect();
    let mut value = format!("attachment; filename=\"{ascii}\"");
    if ascii != name {
        value.push_str("; filename*=UTF-8''");
        for b in name.bytes() {
            if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
                value.push(b as char);
            } else {
                let _ = write!(value, "%{b:02X}");
            }
        }
    }
    if let Ok(v) = HeaderValue::from_str(&value) {
        res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
}
