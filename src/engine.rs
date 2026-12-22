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

use crate::preprocess::{UnicodeIndexer, is_supported_lang};
use crate::styles::Style;
use crate::text_rules::encode_with;
use crate::voices::style_of;

/// Opaque per-backend voice: Supertonic `Arc<Style>`, cloned voices `Arc<ClonedVoice>`.
pub type VoiceData = std::sync::Arc<dyn std::any::Any + Send + Sync>;

pub use crate::synth_error::SynthError;

/// One synthesis backend instance; lives on the single inference worker thread.
/// Mockable so tests run without model weights (see `crate::mock`).
pub trait SynthBackend: Send {
    fn sample_rate(&self) -> u32;
    /// Synthesize ONE already-chunked text (backend does preprocessing + encoding itself).
    /// Returns mono f32 samples in [-1, 1]. Returns short silence (not an error) if the text has
    /// nothing pronounceable. Must check `cancel` before every diffusion step. A `voice` of the
    /// wrong type is `SynthError::UnknownVoice`.
    fn synth(
        &mut self,
        text: &str,
        lang: &str,
        voice: &VoiceData,
        steps: u32,
        speed: f32,
        cancel: &CancellationToken,
    ) -> Result<Vec<f32>, SynthError>;
    /// Cloning: 24 kHz mono reference audio -> backend codes (stored as `voices/<id>/codes.bin`).
    fn clone_voice(&mut self, _pcm: &[f32]) -> Result<Vec<u8>, SynthError> {
        Err(SynthError::Unsupported)
    }
    /// Child process to count in `/api/stats` (OmniVoice worker).
    fn child_pid(&self) -> Option<u32> {
        None
    }
    fn set_text_rules(&mut self, _on: bool) {}
}

pub struct OnnxBackend {
    dp: Session,
    text_enc: Session,
    vector_est: Session,
    vocoder: Session,
    info: ModelInfo,
}

/// What every backend shares: the `tts.json` constants, the text indexer, and the steps around
/// the diffusion loop. Public so another backend (e.g. CoreML) keeps exactly this math.
pub struct ModelInfo {
    indexer: UnicodeIndexer,
    pub sample_rate: u32,
    base_chunk_size: usize,
    chunk_compress_factor: usize,
    latent_dim: usize,
    pub rules: bool,
}

/// One chunk, encoded and measured, ready for the diffusion loop (batch of 1).
pub struct Prepared {
    pub text_ids: Array2<i64>,
    text_mask: Array3<f32>,
    /// Audio length in seconds, capped.
    pub dur: f32,
    /// Latent frames; the latent mask is all ones over them.
    pub latent_len: usize,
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

impl ModelInfo {
    /// Reads `<models_dir>/onnx/tts.json` and `unicode_indexer.json`.
    pub fn load(models_dir: &Path) -> anyhow::Result<Self> {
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
        Ok(Self {
            indexer: UnicodeIndexer::from_json(
                &std::fs::read_to_string(onnx.join("unicode_indexer.json"))
                    .context("reading unicode_indexer.json")?,
            )?,
            sample_rate: get("ae", "sample_rate")? as u32,
            base_chunk_size: get("ae", "base_chunk_size")?,
            chunk_compress_factor: get("ttl", "chunk_compress_factor")?,
            latent_dim: get("ttl", "latent_dim")?,
            rules: true,
        })
    }

    /// Channels of the latent: `latent_dim * chunk_compress_factor`.
    pub fn latent_channels(&self) -> usize {
        self.latent_dim * self.chunk_compress_factor
    }

    /// What `synth` returns for text with nothing pronounceable.
    pub fn silence(&self) -> Vec<f32> {
        vec![0.0; self.sample_rate as usize / 10]
    }

    /// Validates the input, encodes the text and runs the duration predictor `dp`.
    /// `None`: nothing pronounceable, return [`Self::silence`].
    pub fn prepare(
        &self,
        dp: &mut Session,
        text: &str,
        lang: &str,
        style: &Style,
        speed: f32,
    ) -> Result<Option<Prepared>, SynthError> {
        if !is_supported_lang(lang) {
            return Err(SynthError::InvalidInput(format!(
                "unsupported language '{lang}'"
            )));
        }
        if !(speed.is_finite() && speed > 0.0) {
            return Err(SynthError::InvalidInput(format!("invalid speed {speed}")));
        }
        let Some(ids) = encode_with(self.rules, text, lang, &self.indexer) else {
            return Ok(None);
        };
        let t = ids.len();
        let text_ids =
            Array2::from_shape_vec((1, t), ids).map_err(|e| SynthError::Backend(e.to_string()))?;
        let text_mask = Array3::<f32>::ones((1, 1, t));
        let dur = first_f32(&dp.run(ort::inputs! {
            "text_ids" => TensorRef::from_array_view(&text_ids)?,
            "style_dp" => TensorRef::from_array_view(&style.dp)?,
            "text_mask" => TensorRef::from_array_view(&text_mask)?,
        })?)?;
        // Capped: a hostile imported voice (`style_dp`) could ask for an absurd length, and the
        // noise buffer would abort the process. 1000 chars at 0.7x is well under 300 s.
        let dur = (dur.iter().next().copied().unwrap_or(0.0) / speed).min(300.0);
        let chunk = (self.base_chunk_size * self.chunk_compress_factor) as f32;
        let latent_len = (((dur * self.sample_rate as f32 + chunk - 1.0) / chunk) as usize).max(1);
        Ok(Some(Prepared {
            text_ids,
            text_mask,
            dur,
            latent_len,
        }))
    }

    /// Standard-normal starting latent, `[latent_channels, latent_len]` row-major.
    pub fn noise(&self, latent_len: usize) -> Vec<f32> {
        let mut rng = rand::rng();
        (0..self.latent_channels() * latent_len)
            .map(|_| rng.sample(StandardNormal))
            .collect()
    }

    /// The vocoder output trimmed to `dur` seconds and clamped to [-1, 1].
    pub fn finish(&self, wav: impl Iterator<Item = f32>, dur: f32) -> Vec<f32> {
        let len = (dur * self.sample_rate as f32) as usize;
        wav.take(len).map(|s| s.clamp(-1.0, 1.0)).collect()
    }
}

impl Prepared {
    /// Runs the text encoder: `[1, C, T]` text embedding.
    pub fn text_emb(
        &self,
        text_enc: &mut Session,
        style: &Style,
    ) -> Result<ArrayD<f32>, SynthError> {
        first_f32(&text_enc.run(ort::inputs! {
            "text_ids" => TensorRef::from_array_view(&self.text_ids)?,
            "style_ttl" => TensorRef::from_array_view(&style.ttl)?,
            "text_mask" => TensorRef::from_array_view(&self.text_mask)?,
        })?)
    }
}

impl OnnxBackend {
    pub fn load(models_dir: &Path, intra_threads: usize) -> anyhow::Result<Self> {
        let info = ModelInfo::load(models_dir)?;
        let onnx = models_dir.join("onnx");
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
            info,
        })
    }
}

impl SynthBackend for OnnxBackend {
    fn sample_rate(&self) -> u32 {
        self.info.sample_rate
    }
    fn set_text_rules(&mut self, on: bool) {
        self.info.rules = on;
    }

    fn synth(
        &mut self,
        text: &str,
        lang: &str,
        voice: &VoiceData,
        steps: u32,
        speed: f32,
        cancel: &CancellationToken,
    ) -> Result<Vec<f32>, SynthError> {
        let style = style_of(voice)?;
        let stage_t0 = Instant::now();
        let Some(p) = self.info.prepare(&mut self.dp, text, lang, style, speed)? else {
            return Ok(self.info.silence());
        };
        let dp_time = stage_t0.elapsed();
        let stage_t0 = Instant::now();
        let text_emb = p.text_emb(&mut self.text_enc, style)?;
        let text_enc_time = stage_t0.elapsed();

        let latent_ch = self.info.latent_channels();
        let mut xt: ArrayD<f32> =
            Array3::from_shape_vec((1, latent_ch, p.latent_len), self.info.noise(p.latent_len))
                .map_err(|e| SynthError::Backend(e.to_string()))?
                .into_dyn();
        let latent_mask = Array3::<f32>::ones((1, 1, p.latent_len));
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
                "text_mask" => TensorRef::from_array_view(&p.text_mask)?,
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
        Ok(self.info.finish(wav.iter().copied(), p.dur))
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
        let style: VoiceData = styles.get("M3").unwrap();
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
