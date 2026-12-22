//! What a cloned voice is on disk and in the API.
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub const META: &str = "voice.json";
pub const WAV: &str = "ref.wav";
pub const CODES: &str = "codes.bin";

/// A cloned voice as stored in `voice.json` and returned by the API.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"id": "anna-3f2a1b", "name": "Anna", "language": "lv",
    "ref_text": "Labdien, es esmu Anna.", "notes": "", "created": "2026-12-19T10:00:00Z",
    "engine": "omnivoice"}))]
pub struct Voice {
    /// `^[a-z0-9-]{1,40}$`
    pub id: String,
    pub name: String,
    pub language: String,
    /// Transcript of the reference audio.
    pub ref_text: String,
    #[serde(default)]
    pub notes: String,
    /// RFC 3339 UTC.
    pub created: String,
    /// The engine that owns the voice (whose store it is in).
    pub engine: String,
}

#[derive(Debug)]
pub enum StoreError {
    NotFound,
    Exists,
    Io(std::io::Error),
}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
