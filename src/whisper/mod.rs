//! Generic Whisper client (off by default): Wyoming (TCP) or an OpenAI-compatible endpoint.
//! Nothing is bundled or started; the user supplies the address in the settings.
mod audio;
pub mod openai;
#[cfg(test)]
mod tests;
pub mod wyoming;

pub use audio::{decode_wav, resample};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::db::Db;

pub const SAMPLE_RATE: u32 = 16_000;
pub const MAX_URL_LEN: usize = 512;
pub const MAX_NAME_LEN: usize = 64;
pub const MAX_AUDIO_SECS: u32 = 60;
const KINDS: [&str; 3] = ["off", "wyoming", "openai"];

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const STATUS_TIMEOUT: Duration = Duration::from_secs(3);
pub const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(120);

/// Whisper failure: the client's audio/config (400) or the Whisper server (502).
#[derive(Debug)]
pub enum WhisperError {
    Invalid(String),
    Upstream(String),
}

/// Persisted Whisper settings.
#[derive(Debug, Default, Clone, Serialize, ToSchema)]
pub struct Config {
    /// `off` (default), `wyoming` (`tcp://127.0.0.1:10300`) or `openai`
    /// (`http://127.0.0.1:8000/v1/audio/transcriptions`).
    #[serde(rename = "whisper_kind")]
    pub kind: String,
    #[serde(rename = "whisper_url")]
    pub url: String,
    /// Model name sent to OpenAI-compatible servers (optional).
    #[serde(rename = "whisper_model")]
    pub model: String,
    /// Default language code (optional).
    #[serde(rename = "whisper_language")]
    pub language: String,
}

/// Whisper fields to change; omitted ones stay as they are.
#[derive(Debug, Default, Clone, Deserialize, ToSchema)]
pub struct Patch {
    whisper_kind: Option<String>,
    whisper_url: Option<String>,
    whisper_model: Option<String>,
    whisper_language: Option<String>,
}

impl Config {
    pub fn load(db: &Db) -> Self {
        let get = |k: &str| db.setting(k).ok().flatten().unwrap_or_default();
        let kind = get("whisper_kind");
        Self {
            kind: if kind.is_empty() { "off".into() } else { kind },
            url: get("whisper_url"),
            model: get("whisper_model"),
            language: get("whisper_language"),
        }
    }

    pub fn configured(&self) -> bool {
        self.kind != "off" && !self.url.is_empty()
    }

    /// Apply `p`, validate the result, persist only the keys sent. Nothing is stored on error.
    pub fn patch(db: &Db, p: Patch) -> Result<Self, String> {
        let mut c = Self::load(db);
        p.validate(&c)?;
        let sent = p.apply(&mut c);
        for (k, v) in sent {
            db.set_setting(k, &v).map_err(|e| e.to_string())?;
        }
        Ok(c)
    }

    fn validate(&self) -> Result<(), String> {
        if !KINDS.contains(&self.kind.as_str()) {
            return Err("whisper_kind must be one of: off, wyoming, openai".into());
        }
        if self.url.len() > MAX_URL_LEN || self.model.len() > MAX_NAME_LEN {
            return Err("whisper_url or whisper_model is too long".into());
        }
        if self.language.len() > MAX_NAME_LEN {
            return Err("whisper_language is too long".into());
        }
        if self.url.is_empty() {
            return Ok(());
        }
        let url = reqwest::Url::parse(&self.url).map_err(|e| format!("whisper_url: {e}"))?;
        let ok = match self.kind.as_str() {
            "wyoming" => url.scheme() == "tcp" && url.port().is_some(),
            "openai" => matches!(url.scheme(), "http" | "https"),
            _ => true,
        };
        if !ok || (self.kind != "off" && url.host_str().is_none()) {
            return Err(format!(
                "whisper_url does not fit whisper_kind '{}' (wyoming: tcp://host:port, openai: http(s)://...)",
                self.kind
            ));
        }
        Ok(())
    }
}

impl Patch {
    /// Write the sent fields into `c`; returns the `(key, value)` pairs that were sent.
    fn apply(self, c: &mut Config) -> Vec<(&'static str, String)> {
        let mut sent = Vec::new();
        for (k, v, f) in [
            ("whisper_kind", self.whisper_kind, &mut c.kind),
            ("whisper_url", self.whisper_url, &mut c.url),
            ("whisper_model", self.whisper_model, &mut c.model),
            ("whisper_language", self.whisper_language, &mut c.language),
        ] {
            if let Some(v) = v {
                *f = v.trim().to_string();
                sent.push((k, f.clone()));
            }
        }
        sent
    }

    /// Check the merged result against `current` without storing anything.
    pub fn validate(&self, current: &Config) -> Result<(), String> {
        let mut c = current.clone();
        self.clone().apply(&mut c);
        c.validate()
    }
}

/// Live reachability check: `(reachable, detail)`.
pub async fn status(c: &Config) -> (bool, String) {
    if !c.configured() {
        return (
            false,
            "Whisper is not configured (see /api/settings)".into(),
        );
    }
    let r = match c.kind.as_str() {
        "wyoming" => wyoming::describe(&c.url).await,
        _ => openai::ping(&c.url).await,
    };
    match r {
        Ok(()) => (true, "ok".into()),
        Err(e) => (false, e),
    }
}

/// Transcribe a WAV file (validated and decoded here) with the configured server.
pub async fn transcribe(c: &Config, wav: Vec<u8>, language: &str) -> Result<String, WhisperError> {
    let text = match c.kind.as_str() {
        "wyoming" => {
            let (pcm, rate) = decode_wav(&wav).map_err(WhisperError::Invalid)?;
            let pcm = resample(&pcm, rate, SAMPLE_RATE);
            wyoming::transcribe(&c.url, &pcm, language).await
        }
        "openai" => {
            decode_wav(&wav).map_err(WhisperError::Invalid)?;
            openai::transcribe(&c.url, &c.model, wav, language).await
        }
        _ => return Err(WhisperError::Invalid("Whisper is not configured".into())),
    };
    text.map(|t| t.trim().to_string())
        .map_err(WhisperError::Upstream)
}
