//! What a synthesis backend tells the server about itself.
use std::ops::RangeInclusive;

use crate::config::{CHUNK_LEN_RANGE, Config};
use crate::engine::{OnnxBackend, SynthBackend};
use crate::voices::validate::{MAX_REF_SECS, MIN_REF_SECS};

/// Default, minimum and maximum diffusion/decoding steps.
#[derive(Debug, Clone, Copy)]
pub struct StepRange {
    pub default: u32,
    pub min: u32,
    pub max: u32,
}

impl StepRange {
    pub fn clamp(&self, steps: u32) -> u32 {
        let c = steps.clamp(self.min, self.max);
        if c != steps {
            tracing::debug!(steps, clamped = c, "steps clamped to the engine's range");
        }
        c
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceKind {
    Styles,
    Cloned,
    /// The engine ships its own fixed voices (`EngineSpec::fixed_voices`).
    Builtin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelMode {
    Pinned,
    /// Unload after this many idle minutes.
    Idle(u32),
    OnDemand,
}

/// Download progress, percent 0..=100.
pub type Progress = dyn Fn(u8) + Send + Sync;
pub type PrepareFn = Box<dyn Fn(&Config, &Progress) -> anyhow::Result<()> + Send + Sync>;
pub type LoadFn = Box<dyn Fn(&Config) -> anyhow::Result<Box<dyn SynthBackend>> + Send + Sync>;
/// Whether the engine's model files are already present.
pub type InstalledFn = Box<dyn Fn(&Config) -> bool + Send + Sync>;
/// The paths the engine downloaded (all must be inside `models_dir`).
pub type FilesFn = Box<dyn Fn(&Config) -> Vec<std::path::PathBuf> + Send + Sync>;
/// Display label of one of the engine's fixed voices.
pub type VoiceLabelFn = Box<dyn Fn(&str) -> String + Send + Sync>;

pub struct EngineSpec {
    /// `supertonic`, `omnivoice` or `voxtream`.
    pub name: &'static str,
    /// The name people read (`Supertonic`, `VoXtream`); also in the "turned off" message.
    pub display: &'static str,
    /// (ISO code, display name).
    pub languages: Vec<(String, String)>,
    pub steps: StepRange,
    pub supports_speed: bool,
    pub chunk_chars: RangeInclusive<usize>,
    pub builtin_rules: bool,
    /// The text rules can be switched off for this engine (the backend applies them itself).
    pub rules_optional: bool,
    pub voices: VoiceKind,
    /// The engine can make voices from a recording (`SynthBackend::clone_voice`).
    pub clones: bool,
    /// Cloning reads the transcript of the recording, so `ref_text` is required.
    pub clone_needs_text: bool,
    /// (min, max used) seconds of reference audio: a shorter recording is rejected (400), of a
    /// longer one the engine uses only the first `max` seconds.
    pub clone_secs: (usize, usize),
    /// Voice names of a [`VoiceKind::Builtin`] engine; empty for other kinds.
    pub fixed_voices: Vec<String>,
    pub default_mode: ModelMode,
    /// Output rate in Hz, known before the first load.
    pub sample_rate: u32,
    /// Download the models; runs on the inference thread (no tokio runtime there).
    pub prepare: PrepareFn,
    /// May be called repeatedly.
    pub load: LoadFn,
    /// Model files present (migration: such an engine starts enabled). `None`: yes.
    pub installed: Option<InstalledFn>,
    /// Downloaded files, for the disk size and "remove files". `None`: removing is not offered.
    pub files: Option<FilesFn>,
    /// Label of a fixed voice in `/v1/styles`. `None`: the voice name.
    pub fixed_voice_label: Option<VoiceLabelFn>,
}

impl EngineSpec {
    pub fn supports_lang(&self, code: &str) -> bool {
        self.languages.iter().any(|(c, _)| c == code)
    }

    pub fn is_installed(&self, cfg: &Config) -> bool {
        self.installed.as_ref().is_none_or(|f| f(cfg))
    }

    /// The label of a built-in voice of this engine.
    pub fn voice_label(&self, name: &str) -> String {
        self.fixed_voice_label
            .as_ref()
            .map_or_else(|| name.to_string(), |f| f(name))
    }
}

/// The generic reference length window (the upload check of the API).
pub const DEFAULT_CLONE_SECS: (usize, usize) = (MIN_REF_SECS, MAX_REF_SECS);

/// The `/v1` contract of Supertonic: steps 1..=100, default 10.
const SUPERTONIC_STEPS: StepRange = StepRange {
    default: 10,
    min: 1,
    max: 100,
};

/// Supertonic's output rate in Hz.
pub const SUPERTONIC_SAMPLE_RATE: u32 = 44100;

pub fn supertonic_spec() -> EngineSpec {
    EngineSpec {
        name: "supertonic",
        display: "Supertonic",
        languages: crate::preprocess::LANGS
            .iter()
            .map(|c| (c.to_string(), c.to_string()))
            .collect(),
        steps: SUPERTONIC_STEPS,
        supports_speed: true,
        chunk_chars: CHUNK_LEN_RANGE,
        builtin_rules: true,
        rules_optional: true,
        voices: VoiceKind::Styles,
        clones: false,
        clone_needs_text: false,
        clone_secs: DEFAULT_CLONE_SECS,
        fixed_voices: Vec::new(),
        default_mode: ModelMode::Pinned,
        sample_rate: SUPERTONIC_SAMPLE_RATE,
        prepare: Box::new(|cfg, _| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(crate::download::ensure_models(
                    &cfg.models_dir,
                    cfg.model_url.as_deref(),
                ))
        }),
        load: Box::new(|cfg| {
            Ok(Box::new(OnnxBackend::load(
                &cfg.models_dir,
                cfg.ort_threads,
            )?))
        }),
        installed: None,
        files: None,
        fixed_voice_label: None,
    }
}
