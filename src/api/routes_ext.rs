//! Routes of the engine, model, model_enable, stats, cloned-voice and transcription endpoints.
use axum::extract::DefaultBodyLimit;
use utoipa_axum::router::{OpenApiRouter, UtoipaMethodRouterExt};
use utoipa_axum::routes;

use super::{
    AppState, MB, engine, model, model_enable, stats, style_mix, transcribe, voices, voices_form,
};

pub(super) fn routes() -> OpenApiRouter<AppState> {
    let transcribe_limit = DefaultBodyLimit::max(transcribe::MAX_UPLOAD + MB);
    OpenApiRouter::new()
        .routes(routes!(engine::engines))
        .routes(routes!(model::get_models))
        .routes(routes!(model::patch_model))
        .routes(routes!(model::load_model))
        .routes(routes!(model::unload_model))
        .routes(routes!(model_enable::remove_files))
        .routes(routes!(stats::stats))
        .routes(routes!(style_mix::mix_styles))
        .routes(routes!(voices::list, voices::create).layer(voices_form::body_limit()))
        .routes(routes!(voices::get, voices::patch, voices::delete))
        .routes(routes!(voices::audio, voices::put_audio).layer(voices_form::body_limit()))
        .routes(routes!(transcribe::status))
        .routes(routes!(transcribe::transcribe).layer(transcribe_limit))
}
