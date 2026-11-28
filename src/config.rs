use std::path::PathBuf;

/// Longest pause between document chunks (`DEFAULT_THROTTLE_MS`, per-job `throttle_ms`).
pub const MAX_THROTTLE_MS: u64 = 60_000;
/// Diffusion steps of document jobs (`/v1` allows 1..=100 like supertonic serve).
pub const STEPS_RANGE: std::ops::RangeInclusive<u32> = 1..=50;
pub const SPEED_RANGE: std::ops::RangeInclusive<f32> = 0.7..=2.0;
/// Characters per model call (`/v1` `max_chunk_length`, text rules' `max_chunk_len`): tiny
/// chunks would turn one request into thousands of model runs.
pub const CHUNK_LEN_RANGE: std::ops::RangeInclusive<usize> = 20..=1000;

#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub models_dir: PathBuf,
    /// Where missing model files are downloaded from; `None` (`MODEL_URL=""`): never download.
    pub model_url: Option<String>,
    pub data_dir: PathBuf,
    pub output_dir: PathBuf,
    pub default_lang: String,
    pub default_voice: String,
    pub default_steps: u32,
    pub default_speed: f32,
    pub ort_threads: usize,
    pub default_throttle_ms: u64,
    pub chunk_timeout_secs: u64,
    pub keep_chunk_files: bool,
    pub auto_resume_jobs: bool,
    /// Extra host names (lowercase) the guard trusts besides IPs and local names; `*` = any.
    pub allowed_hosts: Vec<String>,
}

/// `key` parsed as `T`; unset → `default`, unparsable → `default` with a warning.
fn var<T: std::str::FromStr>(key: &str, default: T) -> T {
    match std::env::var(key) {
        Ok(v) => v.trim().parse().unwrap_or_else(|_| {
            tracing::warn!("{key}={v:?} is not valid, using the default");
            default
        }),
        Err(_) => default,
    }
}

/// `var` limited to `range` (out of range → `default` with a warning; NaN is out of range).
fn var_in<T>(key: &str, default: T, range: std::ops::RangeInclusive<T>) -> T
where
    T: std::str::FromStr + PartialOrd + std::fmt::Debug + Copy,
{
    let v = var(key, default);
    if range.contains(&v) {
        v
    } else {
        tracing::warn!("{key}={v:?} is outside {range:?}, using the default");
        default
    }
}

fn flag(key: &str, default: bool) -> bool {
    let Ok(v) = std::env::var(key) else {
        return default;
    };
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => {
            tracing::warn!("{key}={v:?} is not a boolean, using the default ({default})");
            default
        }
    }
}

/// `DEFAULT_LANG`, lowercased; an unsupported code falls back to `en` (it would fail every
/// request that relies on it, e.g. OpenAI-style clients that never send `lang`).
fn lang() -> String {
    let v = var("DEFAULT_LANG", "en".to_string()).to_ascii_lowercase();
    if crate::preprocess::is_supported_lang(&v) {
        v
    } else {
        tracing::warn!("DEFAULT_LANG={v:?} is not a supported language, using en");
        "en".into()
    }
}

/// An `ALLOWED_HOSTS` entry as the bare lowercase name the guard compares: a pasted scheme,
/// port or path (`https://tts.example.com:8443/`) is dropped instead of never matching.
fn host_name(entry: &str) -> String {
    let h = entry.trim();
    let h = h.split_once("://").map_or(h, |(_, rest)| rest);
    let h = h.split('/').next().unwrap_or_default();
    let h = h
        .parse::<axum::http::uri::Authority>()
        .map_or(h.into(), |a| a.host().to_string());
    h.trim_end_matches('.').to_ascii_lowercase()
}

impl Config {
    pub fn from_env() -> Self {
        Self {
            // Loopback outside Docker (no auth: other machines must be let in on purpose);
            // the image sets 0.0.0.0.
            host: var("HOST", "127.0.0.1".to_string()),
            port: var("PORT", 7788),
            // Relative so a plain `cargo run` works; the image sets /models, /data, /output.
            models_dir: var("MODELS_DIR", PathBuf::from("models")),
            model_url: match std::env::var("MODEL_URL") {
                Ok(v) => Some(v.trim().trim_end_matches('/').to_string()).filter(|v| !v.is_empty()),
                Err(_) => Some(crate::download::DEFAULT_MODEL_URL.into()),
            },
            data_dir: var("DATA_DIR", PathBuf::from("data")),
            output_dir: var("OUTPUT_DIR", PathBuf::from("output")),
            default_lang: lang(),
            default_voice: var("DEFAULT_VOICE", "M3".to_string()),
            default_steps: var_in("DEFAULT_STEPS", 8, STEPS_RANGE),
            default_speed: var_in("DEFAULT_SPEED", 1.0, SPEED_RANGE),
            // More than ~4 barely helps; fewer on 1–2 core hosts so they aren't oversubscribed.
            ort_threads: var(
                "ORT_THREADS",
                std::thread::available_parallelism().map_or(4, |n| n.get().min(4)),
            ),
            default_throttle_ms: var_in("DEFAULT_THROTTLE_MS", 1500, 0..=MAX_THROTTLE_MS),
            chunk_timeout_secs: var_in("CHUNK_TIMEOUT_SECS", 120, 1..=3600),
            keep_chunk_files: flag("KEEP_CHUNK_FILES", false),
            auto_resume_jobs: flag("AUTO_RESUME_JOBS", false),
            allowed_hosts: std::env::var("ALLOWED_HOSTS")
                .unwrap_or_default()
                .split(',')
                .map(host_name)
                .filter(|h| !h.is_empty())
                .collect(),
        }
    }

    pub fn custom_styles_dir(&self) -> PathBuf {
        self.data_dir.join("custom_styles")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn host_name() {
        for (entry, name) in [
            (" TTS.example.com. ", "tts.example.com"),
            ("https://tts.example.com:8443/studio", "tts.example.com"),
            ("tts.example.com:7788", "tts.example.com"),
            ("*", "*"),
        ] {
            assert_eq!(super::host_name(entry), name, "{entry}");
        }
    }
}
