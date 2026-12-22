//! Mock `SynthBackend` for tests/CI (no model weights).
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ndarray::Array3;
use tokio_util::sync::CancellationToken;

use crate::config::CHUNK_LEN_RANGE;
use crate::engine::{SynthBackend, SynthError, VoiceData};
use crate::engine_spec::{
    DEFAULT_CLONE_SECS, EngineSpec, ModelMode, SUPERTONIC_SAMPLE_RATE, VoiceKind, supertonic_spec,
};
use crate::scheduler::Scheduler;
use crate::styles::{Style, StyleEntry, StyleKind, StyleStore};
use crate::voices::{ClonedVoice, MemoryVoices, VoiceLookup};

/// 44.1 kHz sine, 10 ms per input char (min 10 ms). Sleeps `step_delay` per step (checking
/// `cancel` before each), fails on texts containing `"FAIL"`, and logs every text it receives.
pub struct MockBackend {
    pub step_delay: Duration,
    pub log: Arc<Mutex<Vec<String>>>,
    /// `steps` of every synth call.
    pub steps_log: Arc<Mutex<Vec<u32>>>,
    /// Reported output rate (the samples are the same sine).
    pub sample_rate: u32,
    /// The last text-rules switch the scheduler passed (`None`: never).
    pub rules: Arc<Mutex<Option<bool>>>,
}

impl MockBackend {
    pub fn new(step_delay: Duration) -> (Self, Arc<Mutex<Vec<String>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                step_delay,
                log: log.clone(),
                steps_log: Default::default(),
                sample_rate: SUPERTONIC_SAMPLE_RATE,
                rules: Default::default(),
            },
            log,
        )
    }
}

impl SynthBackend for MockBackend {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn set_text_rules(&mut self, on: bool) {
        if let Ok(mut r) = self.rules.lock() {
            *r = Some(on);
        }
    }

    fn clone_voice(&mut self, pcm: &[f32]) -> Result<Vec<u8>, SynthError> {
        if pcm.is_empty() {
            return Err(SynthError::InvalidInput("empty reference audio".into()));
        }
        Ok(pcm.len().to_le_bytes().to_vec())
    }

    fn synth(
        &mut self,
        text: &str,
        _lang: &str,
        voice: &VoiceData,
        steps: u32,
        _speed: f32,
        cancel: &CancellationToken,
    ) -> Result<Vec<f32>, SynthError> {
        if !voice.is::<Style>() && !voice.is::<ClonedVoice>() && !voice.is::<String>() {
            return Err(SynthError::UnknownVoice("mock: unknown voice type".into()));
        }
        if let Ok(mut l) = self.steps_log.lock() {
            l.push(steps);
        }
        if let Ok(mut log) = self.log.lock() {
            log.push(text.to_string());
        }
        if text.contains("FAIL") {
            return Err(SynthError::Backend(format!("mock failure for '{text}'")));
        }
        for _ in 0..steps {
            if cancel.is_cancelled() {
                return Err(SynthError::Cancelled);
            }
            std::thread::sleep(self.step_delay);
        }
        let n = text.chars().count().max(1) * 441;
        Ok((0..n)
            .map(|i| {
                0.1 * (i as f32 * 440.0 * std::f32::consts::TAU / SUPERTONIC_SAMPLE_RATE as f32)
                    .sin()
            })
            .collect())
    }
}

const MOCK_FIXED_CLONE_SECS: (usize, usize) = (3, 20);

/// Supertonic-like spec whose `load` returns a zero-delay [`MockBackend`].
pub fn mock_spec(voices: VoiceKind) -> EngineSpec {
    EngineSpec {
        name: "mock",
        display: "Mock",
        languages: supertonic_spec().languages,
        steps: supertonic_spec().steps,
        supports_speed: true,
        chunk_chars: CHUNK_LEN_RANGE,
        builtin_rules: true,
        rules_optional: false,
        voices,
        clones: voices == VoiceKind::Cloned,
        clone_needs_text: voices == VoiceKind::Cloned,
        // The Builtin mock behaves like VoXtream: needs 3 s, uses at most 20 s.
        clone_secs: if voices == VoiceKind::Builtin {
            MOCK_FIXED_CLONE_SECS
        } else {
            DEFAULT_CLONE_SECS
        },
        fixed_voices: if voices == VoiceKind::Builtin {
            vec!["xx-female".into(), "xx-male".into()]
        } else {
            Vec::new()
        },
        default_mode: ModelMode::Pinned,
        sample_rate: SUPERTONIC_SAMPLE_RATE,
        prepare: Box::new(|_, _| Ok(())),
        load: Box::new(|_| Ok(Box::new(MockBackend::new(Duration::ZERO).0))),
        installed: None,
        files: None,
        fixed_voice_label: None,
    }
}

/// What a [`mock_engine`] backend received: texts and `steps` of every synth call.
pub type MockLogs = (Arc<Mutex<Vec<String>>>, Arc<Mutex<Vec<u32>>>);

/// One engine of a multi-engine test: `spec` (see [`mock_spec`]) on a pinned scheduler whose
/// backend (new on every load) sleeps `step_delay` per step and reports `spec.sample_rate`.
pub fn mock_engine(
    spec: EngineSpec,
    voices: Arc<dyn VoiceLookup>,
    step_delay: Duration,
) -> (Scheduler, MockLogs) {
    let log = Arc::<Mutex<Vec<String>>>::default();
    let steps_log = Arc::<Mutex<Vec<u32>>>::default();
    let logs = (log.clone(), steps_log.clone());
    let rate = spec.sample_rate;
    // Every load (also after an unload) gets a fresh backend writing to the same logs.
    let load = Box::new(move || {
        let (mut backend, _) = MockBackend::new(step_delay);
        (backend.log, backend.steps_log, backend.sample_rate) =
            (log.clone(), steps_log.clone(), rate);
        Ok(Box::new(backend) as Box<dyn SynthBackend>)
    });
    let mode = spec.default_mode;
    let s = Scheduler::spawn_with(Arc::new(spec), voices, mode, Box::new(|_| Ok(())), load);
    (s, logs)
}

/// Pinned-style spawn: `loader` runs once (the first load); later loads replay its error.
pub fn spawn_once<F>(spec: Arc<EngineSpec>, voices: Arc<dyn VoiceLookup>, loader: F) -> Scheduler
where
    F: FnOnce() -> anyhow::Result<Box<dyn SynthBackend>> + Send + 'static,
{
    const SINGLE_USE: &str = "engine loader was single-use";
    let cell = Mutex::new((Some(loader), SINGLE_USE.to_string()));
    let load = Box::new(move || {
        let mut c = cell.lock().map_err(|_| anyhow::anyhow!(SINGLE_USE))?;
        match c.0.take() {
            Some(f) => f().inspect_err(|e| c.1 = format!("{e:#}")),
            None => anyhow::bail!("{}", c.1),
        }
    });
    let mode = spec.default_mode;
    Scheduler::spawn_with(spec, voices, mode, Box::new(|_| Ok(())), load)
}

/// In-memory cloned voices.
pub fn mock_cloned(names: &[&str]) -> Arc<dyn VoiceLookup> {
    let voice = |_: &&str| {
        Arc::new(ClonedVoice {
            ref_text: "ref".into(),
            codes: Vec::new(),
            pcm: vec![0.0; 8],
        })
    };
    Arc::new(MemoryVoices(
        names.iter().map(|n| (n.to_string(), voice(n))).collect(),
    ))
}

/// Store with builtin voices `M1`..`M5`, `F1`..`F5` (tiny dummy tensors).
pub fn mock_styles() -> Arc<StyleStore> {
    let store = StyleStore::default();
    if let Ok(mut map) = store.entries.write() {
        for name in (1..=5).flat_map(|i| [format!("M{i}"), format!("F{i}")]) {
            let style = Style {
                ttl: Array3::zeros((1, 1, 1)),
                dp: Array3::zeros((1, 1, 1)),
            };
            map.insert(
                name,
                StyleEntry {
                    style: Arc::new(style),
                    kind: StyleKind::Builtin,
                    path: None,
                },
            );
        }
    }
    Arc::new(store)
}
