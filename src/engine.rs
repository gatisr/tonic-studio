//! Supertonic 3 ONNX engine, ported from supertonic-py v1.3.1 `core.py`.
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, anyhow};
use ndarray::{Array1, Array2, Array3, ArrayD};
use ort::session::{Session, SessionOutputs, builder::GraphOptimizationLevel};
use ort::value::TensorRef;
use rand::RngExt;
use rand_distr::StandardNormal;
use tokio_util::sync::CancellationToken;

use crate::preprocess::{UnicodeIndexer, encode, is_supported_lang};
use crate::styles::Style;

#[derive(Debug, thiserror::Error)]
pub enum SynthError {
    #[error("cancelled")]
    Cancelled,
    #[error("unknown voice '{0}'")]
    UnknownVoice(String),
    #[error("model is still loading")]
    NotReady,
    #[error("{0}")]
    InvalidInput(String),
    #[error("timed out")]
    Timeout,
    #[error("inference failed: {0}")]
    Backend(String),
}

impl From<ort::Error> for SynthError {
    fn from(e: ort::Error) -> Self {
        SynthError::Backend(e.to_string())
    }
}

/// One synthesis backend instance; lives on the single inference worker thread.
/// Mockable so tests run without model weights (see `crate::mock`).
pub trait SynthBackend: Send {
    fn sample_rate(&self) -> u32;
    /// Synthesize ONE already-chunked text (backend does preprocessing + encoding itself).
    /// Returns mono f32 samples in [-1, 1]. Returns short silence (not an error) if the text has
    /// nothing pronounceable. Must check `cancel` before every diffusion step.
    fn synth(
        &mut self,
        text: &str,
        lang: &str,
        style: &Style,
        steps: u32,
        speed: f32,
        cancel: &CancellationToken,
    ) -> Result<Vec<f32>, SynthError>;
}

pub struct OnnxBackend {
    dp: Session,
    text_enc: Session,
    vector_est: Session,
    vocoder: Session,
    indexer: UnicodeIndexer,
    sample_rate: u32,
    base_chunk_size: usize,
    chunk_compress_factor: usize,
    latent_dim: usize,
}

/// First output of a session run as an owned f32 array.
fn first_f32(out: &SessionOutputs) -> Result<ArrayD<f32>, SynthError> {
    Ok(out[0].try_extract_array::<f32>()?.to_owned())
}

/// The process-wide ONNX Runtime environment: ort allows only one, so every backend
/// (e.g. a CoreML one) shares it. Called from the single inference thread.
pub fn ort_env() -> anyhow::Result<&'static ort::environment::Environment> {
    static ENV: std::sync::OnceLock<ort::environment::Environment> = std::sync::OnceLock::new();
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let env = ort::init().with_name("tonic-studio").build()?;
    Ok(ENV.get_or_init(|| env))
}

impl OnnxBackend {
    pub fn load(models_dir: &Path, intra_threads: usize) -> anyhow::Result<Self> {
        let onnx = models_dir.join("onnx");
        let cfg: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(onnx.join("tts.json")).context("reading tts.json")?,
        )?;
        let get = |a: &str, b: &str| {
            cfg[a][b]
                .as_u64()
                .map(|v| v as usize)
                .ok_or_else(|| anyhow!("tts.json: missing {a}.{b}"))
        };
        let indexer = UnicodeIndexer::from_json(
            &std::fs::read_to_string(onnx.join("unicode_indexer.json"))
                .context("reading unicode_indexer.json")?,
        )?;
        let env = ort_env()?;
        let session = |name: &str| -> anyhow::Result<Session> {
            Session::builder(env)?
                .with_optimization_level(GraphOptimizationLevel::All)
                .map_err(|e| anyhow!("{e}"))?
                .with_intra_threads(intra_threads)
                .map_err(|e| anyhow!("{e}"))?
                .commit_from_file(onnx.join(name))
                .with_context(|| format!("loading {name}"))
        };
        Ok(Self {
            dp: session("duration_predictor.onnx")?,
            text_enc: session("text_encoder.onnx")?,
            vector_est: session("vector_estimator.onnx")?,
            vocoder: session("vocoder.onnx")?,
            indexer,
            sample_rate: get("ae", "sample_rate")? as u32,
            base_chunk_size: get("ae", "base_chunk_size")?,
            chunk_compress_factor: get("ttl", "chunk_compress_factor")?,
            latent_dim: get("ttl", "latent_dim")?,
        })
    }
}

impl SynthBackend for OnnxBackend {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn synth(
        &mut self,
        text: &str,
        lang: &str,
        style: &Style,
        steps: u32,
        speed: f32,
        cancel: &CancellationToken,
    ) -> Result<Vec<f32>, SynthError> {
        if !is_supported_lang(lang) {
            return Err(SynthError::InvalidInput(format!(
                "unsupported language '{lang}'"
            )));
        }
        if !(speed.is_finite() && speed > 0.0) {
            return Err(SynthError::InvalidInput(format!("invalid speed {speed}")));
        }
        let Some(ids) = encode(text, lang, &self.indexer) else {
            return Ok(vec![0.0; self.sample_rate as usize / 10]);
        };
        let t = ids.len();
        let text_ids =
            Array2::from_shape_vec((1, t), ids).map_err(|e| SynthError::Backend(e.to_string()))?;
        let text_mask = Array3::<f32>::ones((1, 1, t));

        let stage_t0 = Instant::now();
        let dur = first_f32(&self.dp.run(ort::inputs! {
            "text_ids" => TensorRef::from_array_view(&text_ids)?,
            "style_dp" => TensorRef::from_array_view(&style.dp)?,
            "text_mask" => TensorRef::from_array_view(&text_mask)?,
        })?)?;
        let dp_time = stage_t0.elapsed();
        // Capped: a hostile imported voice (`style_dp`) could ask for an absurd length, and the
        // noise buffer below would abort the process. 1000 chars at 0.7x is well under 300 s.
        let dur = (dur.iter().next().copied().unwrap_or(0.0) / speed).min(300.0);

        let stage_t0 = Instant::now();
        let text_emb = first_f32(&self.text_enc.run(ort::inputs! {
            "text_ids" => TensorRef::from_array_view(&text_ids)?,
            "style_ttl" => TensorRef::from_array_view(&style.ttl)?,
            "text_mask" => TensorRef::from_array_view(&text_mask)?,
        })?)?;
        let text_enc_time = stage_t0.elapsed();

        // B=1: latent_mask is all ones over latent_len (see `sample_noisy_latent`).
        let sr = self.sample_rate as f32;
        let chunk = (self.base_chunk_size * self.chunk_compress_factor) as f32;
        let latent_len = (((dur * sr + chunk - 1.0) / chunk) as usize).max(1);
        let latent_ch = self.latent_dim * self.chunk_compress_factor;
        let mut rng = rand::rng();
        let noise: Vec<f32> = (0..latent_ch * latent_len)
            .map(|_| rng.sample(StandardNormal))
            .collect();
        let mut xt: ArrayD<f32> = Array3::from_shape_vec((1, latent_ch, latent_len), noise)
            .map_err(|e| SynthError::Backend(e.to_string()))?
            .into_dyn();
        let latent_mask = Array3::<f32>::ones((1, 1, latent_len));
        let total_step = Array1::from_elem(1, steps as f32);

        let stage_t0 = Instant::now();
        for step in 0..steps {
            if cancel.is_cancelled() {
                return Err(SynthError::Cancelled);
            }
            let current_step = Array1::from_elem(1, step as f32);
            xt = first_f32(&self.vector_est.run(ort::inputs! {
                "noisy_latent" => TensorRef::from_array_view(&xt)?,
                "text_emb" => TensorRef::from_array_view(&text_emb)?,
                "style_ttl" => TensorRef::from_array_view(&style.ttl)?,
                "text_mask" => TensorRef::from_array_view(&text_mask)?,
                "latent_mask" => TensorRef::from_array_view(&latent_mask)?,
                "current_step" => TensorRef::from_array_view(&current_step)?,
                "total_step" => TensorRef::from_array_view(&total_step)?,
            })?)?;
        }
        let vector_est_time = stage_t0.elapsed();
        let vector_est_avg = vector_est_time / steps.max(1);
        if cancel.is_cancelled() {
            return Err(SynthError::Cancelled);
        }

        let stage_t0 = Instant::now();
        let wav = first_f32(&self.vocoder.run(ort::inputs! {
            "latent" => TensorRef::from_array_view(&xt)?,
        })?)?;
        let vocoder_time = stage_t0.elapsed();
        tracing::debug!(
            dp_ms = dp_time.as_secs_f64() * 1000.0,
            text_enc_ms = text_enc_time.as_secs_f64() * 1000.0,
            vector_est_ms = vector_est_time.as_secs_f64() * 1000.0,
            vector_est_avg_ms = vector_est_avg.as_secs_f64() * 1000.0,
            steps,
            vocoder_ms = vocoder_time.as_secs_f64() * 1000.0,
            "stage timing"
        );
        let len = ((dur * sr) as usize).min(wav.len());
        Ok(wav.iter().take(len).map(|s| s.clamp(-1.0, 1.0)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::styles::StyleStore;

    fn models_dir() -> std::path::PathBuf {
        std::env::var("MODELS_DIR")
            .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/models").into())
            .into()
    }

    #[test]
    #[ignore]
    fn real_model_smoke() {
        // Per-stage timings from `synth` (shown with --nocapture).
        let _ = tracing_subscriber::fmt()
            .with_env_filter("tonic_studio::engine=debug")
            .with_test_writer()
            .try_init();
        let dir = models_dir();
        let tmp = std::env::temp_dir().join("tonic-studio-engine-test-custom");
        let styles = StyleStore::load(&dir, &tmp).unwrap();
        let style = styles.get("M3").unwrap();
        let mut be = OnnxBackend::load(&dir, 4).unwrap();
        for (s, name) in [
            (&be.dp, "dp"),
            (&be.text_enc, "te"),
            (&be.vector_est, "ve"),
            (&be.vocoder, "voc"),
        ] {
            let ins: Vec<_> = s.inputs().iter().map(|o| o.name().to_string()).collect();
            let outs: Vec<_> = s.outputs().iter().map(|o| o.name().to_string()).collect();
            eprintln!("{name}: inputs {ins:?} outputs {outs:?}");
        }
        let token = CancellationToken::new();
        let text = "Water leak detected in the kitchen. Please check!";
        // Warm-up run so the timing below excludes one-off graph initialisation.
        be.synth(text, "en", &style, 8, 1.05, &token).unwrap();
        let start = std::time::Instant::now();
        let wav = be.synth(text, "en", &style, 8, 1.05, &token).unwrap();
        let elapsed = start.elapsed().as_secs_f32();
        let secs = wav.len() as f32 / be.sample_rate() as f32;
        let rms = (wav.iter().map(|s| s * s).sum::<f32>() / wav.len() as f32).sqrt();
        eprintln!(
            "audio {secs:.2}s, synth {elapsed:.2}s, RTF {:.3}, rms {rms:.4}",
            elapsed / secs
        );
        assert!(secs > 1.0 && secs < 10.0, "duration {secs}");
        assert!(rms > 0.01, "rms {rms}");
        assert!(wav.iter().all(|s| (-1.0..=1.0).contains(s)));
        let out = std::env::var("SMOKE_WAV").unwrap_or_else(|_| {
            std::env::temp_dir()
                .join("tonic-studio-smoke.wav")
                .display()
                .to_string()
        });
        std::fs::write(&out, crate::audio::wav_bytes(&wav, be.sample_rate())).unwrap();
        eprintln!("wrote {out}");

        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(matches!(
            be.synth(text, "en", &style, 8, 1.05, &cancelled),
            Err(SynthError::Cancelled)
        ));
        assert!(matches!(
            be.synth(text, "xx", &style, 8, 1.05, &token),
            Err(SynthError::InvalidInput(_))
        ));
        let silence = be.synth("😀", "en", &style, 8, 1.05, &token).unwrap();
        assert_eq!(silence.len(), 4410);
        assert!(silence.iter().all(|&s| s == 0.0));
    }
}
