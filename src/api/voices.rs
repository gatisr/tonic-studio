//! `/api/voices`: cloned voices of every cloning engine (`engine` says which). Without a cloning
//! engine the list is empty (styles are at `/v1/styles`), creation is 501, and `DELETE` removes a
//! custom style. The `{name}` path parameter is the voice id (axum needs one name per position).
use axum::Json;
use axum::extract::{Path, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use utoipa::ToSchema;

use super::error::{
    BadRequest, Conflict, NotFound, NotImplemented, PayloadTooLarge, ServerError, Unavailable,
    Unprocessable,
};
use super::studio::TAG;
use super::{AppState, Binary, default_voice};
use crate::scheduler::Scheduler;
use crate::voices::meta::{StoreError, Voice};
use crate::voices::store::ClonedStore;
use crate::voices::validate;
use std::sync::Arc;

use super::voices_form::*;

/// List cloned voices
///
/// Voices of every cloning engine (`engine` says which). Empty when no engine clones (styles are at `/v1/styles`).
#[utoipa::path(get, path = "/api/voices", tag = TAG, responses((status = 200, body = Vec<Voice>)))]
pub async fn list(State(st): State<AppState>) -> Json<Vec<Voice>> {
    let on =
        |s: &&std::sync::Arc<crate::voices::store::ClonedStore>| st.engines.is_enabled(s.engine());
    Json(
        st.cloned
            .iter()
            .filter(on)
            .flat_map(|s| s.voices())
            .collect(),
    )
}

/// Clone a voice
///
/// Multipart: `audio` (WAV, 24 kHz mono, 2-30 s and at least the engine's `clone_secs.min`, at most 10 MB: a request body over 10 MB plus form overhead gets 413, a bigger audio part inside that 400), `name`
/// (at most 80 characters), `language` (an engine language code) and `ref_text` (transcript of the
/// audio, at most 500 characters; required only when the engine's `clone_needs_text` is true) and optionally `engine` (default: the first engine that
/// clones; 400 for an unknown one or one that cannot clone). 501 if no engine can clone.
#[utoipa::path(post, path = "/api/voices", tag = TAG,
    request_body(content_type = "multipart/form-data", content = inline(Binary)),
    responses((status = 201, body = Voice), BadRequest, Conflict, PayloadTooLarge, NotImplemented, ServerError, Unavailable))]
pub async fn create(
    State(st): State<AppState>,
    req: Request,
) -> ApiResult<(StatusCode, Json<Voice>)> {
    let up = read_upload(req).await?;
    let (engine, store) = cloner(&st, up.fields.get("engine").map(String::as_str))?;
    let name = validate::name(up.field("name")?)?;
    if st.engines.taken_outside(&name, engine.spec().name)
        || engine.spec().fixed_voices.contains(&name)
    {
        return Err(super::v1_limits::name_taken(&name));
    }
    let language = language(engine, up.field("language")?)?;
    let ref_text = if engine.spec().clone_needs_text {
        validate::ref_text(up.field("ref_text")?, true)?
    } else {
        validate::ref_text(up.fields.get("ref_text").map_or("", String::as_str), false)?
    };
    let pcm = reference(&up, engine)?;
    let codes = engine.clone_voice(pcm.clone()).await?;
    let meta = Voice {
        id: validate::new_id(&name),
        name,
        language,
        ref_text,
        notes: String::new(),
        created: validate::now_rfc3339(),
        engine: engine.spec().name.into(),
    };
    let (store, wav) = (store.clone(), up.audio()?.clone());
    let voice = blocking(move || store.create(meta, &wav, pcm, codes)).await?;
    Ok((StatusCode::CREATED, Json(voice)))
}

/// A cloned voice
#[utoipa::path(get, path = "/api/voices/{name}", tag = TAG,
    params(("name" = String, Path, description = "Voice id (`^[a-z0-9-]{1,40}$`).")),
    responses((status = 200, body = Voice), BadRequest, NotFound, NotImplemented))]
pub async fn get(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Voice>> {
    let store = owner(&st, &id)?.1;
    Ok(Json(store.voice(&id).ok_or(StoreError::NotFound)?))
}

/// Reference audio of a cloned voice
#[utoipa::path(get, path = "/api/voices/{name}/audio", tag = TAG,
    params(("name" = String, Path, description = "Voice id.")),
    responses((status = 200, body = inline(Binary), content_type = "audio/wav"), BadRequest, NotFound, NotImplemented, ServerError))]
pub async fn audio(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult<Response> {
    let path = owner(&st, &id)?.1.audio_path(&id)?;
    let bytes = tokio::fs::read(path).await.map_err(StoreError::Io)?;
    Ok(([(header::CONTENT_TYPE, "audio/wav")], bytes).into_response())
}

/// Fields to change; omitted fields stay as they are.
#[derive(Debug, Deserialize, ToSchema)]
pub struct VoicePatch {
    name: Option<String>,
    language: Option<String>,
    ref_text: Option<String>,
    /// At most 1000 characters.
    notes: Option<String>,
}

/// Edit a cloned voice
#[utoipa::path(patch, path = "/api/voices/{name}", tag = TAG, request_body = VoicePatch,
    params(("name" = String, Path, description = "Voice id.")),
    responses((status = 200, body = Voice), BadRequest, Conflict, NotFound, NotImplemented, ServerError, Unprocessable))]
pub async fn patch(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(p): Json<VoicePatch>,
) -> ApiResult<Json<Voice>> {
    let found = owner(&st, &id);
    let name = p.name.as_deref().map(validate::name).transpose()?;
    if let Some(n) = &name {
        check_name(&st, n, &found)?;
    }
    let (engine, store) = found?;
    let lang = p
        .language
        .as_deref()
        .map(|l| language(engine, l))
        .transpose()?;
    let needs = engine.spec().clone_needs_text;
    let ref_text = (p.ref_text.as_deref())
        .map(|t| validate::ref_text(t, needs))
        .transpose()?;
    let notes = p.notes.as_deref().map(validate::notes).transpose()?;
    if ref_text.is_some() {
        st.jobs.ensure_voice_free(&id)?;
    }
    let edit = |v: &mut Voice| {
        v.name = name.unwrap_or_else(|| v.name.clone());
        v.language = lang.unwrap_or_else(|| v.language.clone());
        v.ref_text = ref_text.unwrap_or_else(|| v.ref_text.clone());
        v.notes = notes.unwrap_or_else(|| v.notes.clone());
    };
    Ok(Json(store.update(&id, edit, None)?))
}

/// A taken name wins over an unknown voice (the voice's own engine is exempt).
fn check_name(
    st: &AppState,
    n: &String,
    found: &ApiResult<(&Scheduler, &Arc<ClonedStore>)>,
) -> ApiResult<()> {
    let own = found.as_ref().map_or("", |o| o.0.spec().name);
    let fixed = found
        .as_ref()
        .is_ok_and(|o| o.0.spec().fixed_voices.contains(n));
    if fixed || st.engines.taken_outside(n, own) {
        return Err(super::v1_limits::name_taken(n));
    }
    Ok(())
}

/// Replace the reference audio
///
/// Multipart `audio` (as for creation) and optionally `ref_text`; the codes are re-created.
#[utoipa::path(put, path = "/api/voices/{name}/audio", tag = TAG,
    request_body(content_type = "multipart/form-data", content = inline(Binary)),
    params(("name" = String, Path, description = "Voice id.")),
    responses((status = 200, body = Voice), BadRequest, NotFound, PayloadTooLarge, NotImplemented, ServerError, Unavailable))]
pub async fn put_audio(
    State(st): State<AppState>,
    Path(id): Path<String>,
    req: Request,
) -> ApiResult<Json<Voice>> {
    let (engine, store) = owner(&st, &id)?;
    st.jobs.ensure_voice_free(&id)?;
    let up = read_upload(req).await?;
    let ref_text = up
        .fields
        .get("ref_text")
        .map(|t| validate::ref_text(t, engine.spec().clone_needs_text))
        .transpose()?;
    let pcm = reference(&up, engine)?;
    let codes = engine.clone_voice(pcm.clone()).await?;
    // A job may have taken the voice while the codes were being made.
    st.jobs.ensure_voice_free(&id)?;
    let edit = |v: &mut Voice| v.ref_text = ref_text.unwrap_or_else(|| v.ref_text.clone());
    let (store, wav) = (store.clone(), up.audio()?.clone());
    Ok(Json(
        blocking(move || store.update(&id, edit, Some((&wav, pcm, codes)))).await?,
    ))
}

fn is_fixed(st: &AppState, name: &str) -> bool {
    (st.engines.iter()).any(|s| s.spec().fixed_voices.iter().any(|v| v == name))
}

/// Delete a voice
///
/// Cloned engines: a cloned voice (400 if an unfinished document uses it; it stops being the
/// default voice). Styles engines: a custom style (built-in styles and styles in use cannot be
/// deleted, 400; unknown name 400 `unknown_voice`).
#[utoipa::path(delete, path = "/api/voices/{name}", tag = TAG,
    params(("name" = String, Path, description = "Voice id or custom style name.", example = "Mine")),
    responses((status = 204, description = "Deleted."), BadRequest, ServerError))]
pub async fn delete(State(st): State<AppState>, Path(name): Path<String>) -> ApiResult<StatusCode> {
    st.jobs.ensure_voice_free(&name)?;
    // The voice's owner: a style of the Styles engine, else the cloned store.
    let store = st.cloned.iter().find(|s| s.voice(&name).is_some());
    match store {
        Some(store) if st.styles.get(&name).is_none() => store.remove(&name)?,
        None if st.styles.get(&name).is_none() && is_fixed(&st, &name) => {
            return Err(super::error::ApiError::bad_request(format!(
                "built-in voice '{name}' can't be deleted"
            )));
        }
        _ => st.styles.remove(&name)?,
    }
    if default_voice::setting(&st).as_deref() == Some(name.as_str()) {
        st.jobs.set_default_voice("")?;
    }
    Ok(StatusCode::NO_CONTENT)
}
