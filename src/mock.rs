//! Mock `SynthBackend` for tests/CI (no model weights).
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ndarray::Array3;
use tokio_util::sync::CancellationToken;

use crate::engine::{SynthBackend, SynthError};
use crate::styles::{Style, StyleEntry, StyleKind, StyleStore};

/// 44.1 kHz sine, 10 ms per input char (min 10 ms). Sleeps `step_delay` per step (checking
/// `cancel` before each), fails on texts containing `"FAIL"`, and logs every text it receives.
pub struct MockBackend {
    pub step_delay: Duration,
    pub log: Arc<Mutex<Vec<String>>>,
}

impl MockBackend {
    pub fn new(step_delay: Duration) -> (Self, Arc<Mutex<Vec<String>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                step_delay,
                log: log.clone(),
            },
            log,
        )
    }
}

impl SynthBackend for MockBackend {
    fn sample_rate(&self) -> u32 {
        44100
    }

    fn synth(
        &mut self,
        text: &str,
        _lang: &str,
        _style: &Style,
        steps: u32,
        _speed: f32,
        cancel: &CancellationToken,
    ) -> Result<Vec<f32>, SynthError> {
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
            .map(|i| 0.1 * (i as f32 * 440.0 * std::f32::consts::TAU / 44100.0).sin())
            .collect())
    }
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
