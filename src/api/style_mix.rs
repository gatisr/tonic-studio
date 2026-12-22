//! `POST /v1/styles/mix`: a new custom style as the weighted sum of existing ones.
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use ndarray::Array3;
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::AppState;
use super::error::{
    ApiError, BadRequest, Conflict, NotImplemented, PayloadTooLarge, ServerError, Unavailable,
};
use super::v1::TAG;
use super::v1_limits;
use super::v1_styles::StyleImported;
use crate::styles::{Style, StyleKind};

const MIN_PARTS: usize = 2;
const MAX_PARTS: usize = 4;

#[derive(Deserialize, ToSchema)]
pub struct MixPart {
    /// An existing voice of the styles engine (built-in or custom).
    #[schema(example = "M1")]
    style: String,
    /// Relative share; finite and above 0 (the weights are normalised to sum 1).
    #[schema(example = 3.0)]
    weight: f64,
}

#[derive(Deserialize, ToSchema)]
pub struct StyleMix {
    /// Name of the new style (same rules as `/v1/styles/import`).
    #[schema(pattern = "^[A-Za-z0-9_-]{1,64}$", example = "Blend")]
    name: String,
    /// 2 to 4 styles with equal tensor dims.
    parts: Vec<MixPart>,
    /// Replace an existing custom style with this name.
    #[serde(default)]
    overwrite: bool,
}

/// Mix voice styles
///
/// Stores `name` as a custom style (like an import, so it survives a restart): the weighted sum
/// of 2 to 4 existing styles. Existing custom names need `overwrite: true`.
#[utoipa::path(post, path = "/v1/styles/mix", tag = TAG,
    request_body = StyleMix,
    responses(
        (status = 200, description = "Stored and loaded.", body = StyleImported),
        BadRequest, Conflict, PayloadTooLarge, NotImplemented, ServerError, Unavailable,
    ),
)]
pub async fn mix_styles(
    State(st): State<AppState>,
    body: Bytes,
) -> Result<Json<StyleImported>, ApiError> {
    v1_limits::styles_only(&st)?;
    let req: StyleMix = serde_json::from_slice(&body)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON: {e}")))?;
    let name = req.name.trim();
    v1_limits::ensure_style_name_free(&st, name)?;
    let existing = st
        .styles
        .list()
        .into_iter()
        .find(|(n, ..)| n.eq_ignore_ascii_case(name));
    // Overwrite needs the exact name (import checks it): no hint that cannot work.
    if let Some((n, StyleKind::Custom, _)) = &existing
        && n != name
    {
        return Err(ApiError::bad_request(format!(
            "custom voice '{n}' already exists (to replace it, send overwrite and the exact name '{n}')"
        )));
    }
    if existing.is_some_and(|(_, kind, _)| kind == StyleKind::Custom) && !req.overwrite {
        return Err(v1_limits::exists(name));
    }
    if req.overwrite {
        st.jobs.ensure_voice_free(name)?;
    }
    let mixed = mix(&st, &req.parts)?;
    let stored_at =
        st.styles
            .import(&st.config.custom_styles_dir(), name, &mixed, req.overwrite)?;
    Ok(Json(StyleImported::new(name, stored_at)))
}

/// The style JSON (`style_ttl`, `style_dp`) of the weighted sum.
fn mix(st: &AppState, parts: &[MixPart]) -> Result<Value, ApiError> {
    if !(MIN_PARTS..=MAX_PARTS).contains(&parts.len()) {
        return Err(ApiError::bad_request(format!(
            "'parts' needs {MIN_PARTS} to {MAX_PARTS} entries"
        )));
    }
    let total: f64 = parts.iter().map(|p| p.weight).sum();
    if !parts.iter().all(|p| p.weight.is_finite() && p.weight > 0.0) || !total.is_finite() {
        return Err(ApiError::bad_request(
            "every weight must be a finite number above 0",
        ));
    }
    let styles: Vec<Arc<Style>> = parts
        .iter()
        .map(|p| {
            st.styles
                .get(&p.style)
                .ok_or_else(|| ApiError::bad_request(format!("unknown style '{}'", p.style)))
        })
        .collect::<Result<_, _>>()?;
    let shares: Vec<f32> = parts.iter().map(|p| (p.weight / total) as f32).collect();
    let (ttl, dp): (Vec<_>, Vec<_>) = styles.iter().map(|s| (&s.ttl, &s.dp)).unzip();
    Ok(json!({"style_ttl": weighted(&ttl, &shares)?, "style_dp": weighted(&dp, &shares)?}))
}

fn weighted(tensors: &[&Array3<f32>], shares: &[f32]) -> Result<Value, ApiError> {
    let dims = tensors[0].dim();
    if tensors.iter().any(|t| t.dim() != dims) {
        return Err(ApiError::bad_request("the styles' tensor dims differ"));
    }
    let mut sum = Array3::<f32>::zeros(dims);
    for (t, w) in tensors.iter().zip(shares) {
        sum.scaled_add(*w, t);
    }
    Ok(json!({"dims": [dims.0, dims.1, dims.2], "data": sum.iter().collect::<Vec<_>>()}))
}
