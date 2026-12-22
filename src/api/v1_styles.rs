//! `/v1/styles` and `/v1/styles/import`: voices of every engine, custom styles of the Styles engine.
use std::path::PathBuf;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{FromRequest, RawQuery, Request, State};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use super::error::{
    ApiError, BadRequest, Conflict, NotImplemented, PayloadTooLarge, ServerError, Unavailable,
};
use super::v1::{TAG, query_flag};
use super::v1_limits;
use super::{AppState, is_multipart, read_form};
use crate::styles::StyleKind;

#[derive(Serialize, ToSchema)]
pub struct StyleInfo {
    #[schema(example = "F1")]
    name: String,
    /// Name of the engine the voice belongs to.
    #[schema(example = "supertonic")]
    engine: &'static str,
    kind: StyleKind,
    /// What to show: the style name, the display name of a cloned voice, or the engine's label
    /// of a built-in voice (`Latvian \u{b7} female`).
    #[schema(example = "M1")]
    label: String,
    /// File of a custom style; `null` for built-ins.
    #[schema(value_type = Option<String>)]
    path: Option<PathBuf>,
}

#[derive(Serialize, ToSchema)]
pub struct StyleList {
    styles: Vec<StyleInfo>,
}

pub(super) fn label(st: &AppState, engine: &str, name: &str, kind: StyleKind) -> String {
    match kind {
        StyleKind::Custom => name.to_string(),
        StyleKind::Cloned => (st.cloned.iter().filter(|c| c.engine() == engine))
            .find_map(|c| c.voice(name))
            .map_or_else(|| name.to_string(), |v| v.name),
        StyleKind::Builtin => st
            .engines
            .by_name(engine)
            .map_or_else(|| name.to_string(), |e| e.spec().voice_label(name)),
    }
}

/// List voice styles
///
/// Voices of every engine: built-in styles (`M1`..`M5`, `F1`..`F5`), imported custom styles and
/// cloned voices; `engine` and `kind` say which, `label` is the name to show. Voices of an
/// engine that is turned off are not listed. Any `name` can be used as `voice`.
#[utoipa::path(get, path = "/v1/styles", tag = TAG, responses((status = 200, body = StyleList)))]
pub async fn styles(State(st): State<AppState>) -> Json<StyleList> {
    let styles = st
        .engines
        .listed()
        .into_iter()
        .map(|(engine, (name, kind, path))| StyleInfo {
            label: label(&st, engine, &name, kind),
            name,
            engine,
            kind,
            path,
        })
        .collect();
    Json(StyleList { styles })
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

impl StyleImported {
    pub(super) fn new(name: &str, stored_at: PathBuf) -> Self {
        Self {
            name: name.into(),
            stored_at,
        }
    }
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
        BadRequest, Conflict, PayloadTooLarge, NotImplemented, ServerError, Unavailable,
    ),
)]
pub async fn import_style(
    State(st): State<AppState>,
    RawQuery(query): RawQuery,
    req: Request,
) -> Result<Json<StyleImported>, ApiError> {
    v1_limits::styles_only(&st)?;
    let overwrite = query_flag(query.as_deref(), "overwrite");
    let (name, style) = if is_multipart(&req) {
        let mut form = read_form(req, "file").await?;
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
    v1_limits::ensure_style_name_free(&st, name)?;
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

fn parse_json(bytes: &[u8]) -> Result<Value, ApiError> {
    serde_json::from_slice(bytes).map_err(|e| ApiError::bad_request(format!("invalid JSON: {e}")))
}
