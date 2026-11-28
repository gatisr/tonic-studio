//! First-run model auto-download.
use std::path::Path;
use std::time::Duration;

use anyhow::bail;
use futures::StreamExt;
use tokio::io::AsyncWriteExt;

/// Default `MODEL_URL`: Supertonic 3 on Hugging Face, pinned to a commit.
pub const DEFAULT_MODEL_URL: &str = "https://huggingface.co/supertone-oss-archive/supertonic-3/resolve/aafc6e32416a594460b32413efc49d7fe4ce6d46";

/// Relative paths (under `models_dir` and the model URL) of every required model file.
pub fn model_files() -> Vec<String> {
    let onnx = [
        "tts.json",
        "unicode_indexer.json",
        "duration_predictor.onnx",
        "text_encoder.onnx",
        "vector_estimator.onnx",
        "vocoder.onnx",
    ];
    let voices = ["M1", "M2", "M3", "M4", "M5", "F1", "F2", "F3", "F4", "F5"];
    onnx.iter()
        .map(|f| format!("onnx/{f}"))
        .chain(voices.iter().map(|v| format!("voice_styles/{v}.json")))
        .collect()
}

/// Download any missing model files from `base_url` (`<base_url>/<relative path>`) into
/// `models_dir` (temp file + rename). No-op if all present; with no URL, missing files are an error.
/// Retries each file until it arrives (backoff up to 5 min): a first start without network
/// recovers on its own instead of leaving the engine failed until a restart. A 4xx other than
/// 408/429, or a local file error (read-only or full disk), won't change by retrying, so it
/// fails at once and the UI shows why.
pub async fn ensure_models(models_dir: &Path, base_url: Option<&str>) -> anyhow::Result<()> {
    let missing: Vec<String> = model_files()
        .into_iter()
        .filter(|f| !models_dir.join(f).is_file())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let Some(base_url) = base_url else {
        bail!(
            "model files missing in {} (downloads are off, MODEL_URL is empty): {}",
            models_dir.display(),
            missing.join(", ")
        );
    };
    // No overall timeout (files are ~100 MB); a stalled connection fails via read_timeout.
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .build()?;
    for rel in missing {
        let dest = models_dir.join(&rel);
        let url = format!("{base_url}/{rel}");
        for attempt in 1.. {
            tracing::info!("downloading {url}");
            match download(&client, &url, &dest).await {
                Ok(()) => break,
                Err(e) if is_permanent(&e) => return Err(e.context(format!("download {url}"))),
                Err(e) => {
                    let wait = (10 * attempt).min(300);
                    tracing::warn!(
                        "downloading {url} failed (attempt {attempt}, retry in {wait}s): {e:#}"
                    );
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                }
            }
        }
    }
    tracing::info!("all model files present in {}", models_dir.display());
    Ok(())
}

fn is_permanent(e: &anyhow::Error) -> bool {
    use reqwest::StatusCode as S;
    // Network failures are reqwest errors; io errors only come from our own file writes.
    e.is::<std::io::Error>()
        || e.downcast_ref::<reqwest::Error>()
            .and_then(reqwest::Error::status)
            .is_some_and(|s| {
                s.is_client_error() && s != S::REQUEST_TIMEOUT && s != S::TOO_MANY_REQUESTS
            })
}

async fn download(client: &reqwest::Client, url: &str, dest: &Path) -> anyhow::Result<()> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let resp = client.get(url).send().await?.error_for_status()?;
    let total = resp.content_length();
    let tmp = dest.with_extension("part");
    let mut file = tokio::fs::File::create(&tmp).await?;
    let mut stream = resp.bytes_stream();
    let (mut done, mut next_log) = (0u64, 0u64);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        file.write_all(&chunk).await?;
        done += chunk.len() as u64;
        if done >= next_log {
            tracing::info!("{}: {} / {:?} bytes", dest.display(), done, total);
            next_log = done + 50 * 1024 * 1024;
        }
    }
    if total.is_some_and(|t| t != done) {
        bail!("incomplete download: {done} of {total:?} bytes");
    }
    file.sync_all().await?;
    drop(file);
    tokio::fs::rename(&tmp, dest).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Downloads the real models into MODELS_DIR. Run with `--ignored`.
    #[tokio::test]
    #[ignore]
    async fn download_real_models() {
        let _ = tracing_subscriber::fmt().try_init();
        let dir = std::env::var("MODELS_DIR")
            .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/models").into());
        ensure_models(Path::new(&dir), Some(DEFAULT_MODEL_URL))
            .await
            .unwrap();
    }
}
