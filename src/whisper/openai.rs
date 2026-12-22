//! OpenAI-compatible `/v1/audio/transcriptions` client.
use reqwest::multipart::{Form, Part};

use super::{CONNECT_TIMEOUT, STATUS_TIMEOUT, TRANSCRIBE_TIMEOUT};

const MAX_RESPONSE: usize = 1024 * 1024;

fn client(total: std::time::Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(total)
        .build()
        .map_err(|e| e.to_string())
}

/// Reachable if the host answers any HTTP response.
pub async fn ping(url: &str) -> Result<(), String> {
    let c = client(STATUS_TIMEOUT)?;
    c.get(url)
        .send()
        .await
        .map(drop)
        .map_err(|e| format!("no answer: {e}"))
}

pub async fn transcribe(
    url: &str,
    model: &str,
    wav: Vec<u8>,
    language: &str,
) -> Result<String, String> {
    let part = Part::bytes(wav)
        .file_name("audio.wav")
        .mime_str("audio/wav")
        .map_err(|e| e.to_string())?;
    let mut form = Form::new().part("file", part);
    if !model.is_empty() {
        form = form.text("model", model.to_string());
    }
    if !language.is_empty() {
        form = form.text("language", language.to_string());
    }
    let mut res = client(TRANSCRIBE_TIMEOUT)?
        .post(url)
        .multipart(form)
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("Whisper server answered {}", res.status()));
    }
    let mut body = Vec::new();
    while let Some(c) = res.chunk().await.map_err(|e| e.to_string())? {
        body.extend_from_slice(&c);
        if body.len() > MAX_RESPONSE {
            return Err("Whisper response too large".into());
        }
    }
    let v: serde_json::Value =
        serde_json::from_slice(&body).map_err(|e| format!("bad answer: {e}"))?;
    v["text"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "answer has no text".into())
}
