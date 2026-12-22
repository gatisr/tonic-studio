//! All running engines; the first is the default. Every voice belongs to exactly one engine.
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::bail;

use crate::engine::VoiceData;
use crate::engine_spec::{EngineSpec, VoiceKind};
use crate::scheduler::Scheduler;
use crate::styles::StyleKind;

/// Names of the built-in Supertonic styles.
const SUPERTONIC_STYLES: [&str; 10] = ["M1", "M2", "M3", "M4", "M5", "F1", "F2", "F3", "F4", "F5"];

/// (name, kind, path) as in [`crate::voices::VoiceLookup::list`].
pub type ListedVoice = (String, StyleKind, Option<PathBuf>);

/// The 400 message for a voice of a turned-off engine (`display` is its `EngineSpec::display`).
pub fn turned_off(display: &str) -> String {
    format!("{display} is turned off \u{2014} turn it on in Settings")
}

#[derive(Clone)]
pub struct Engines(Arc<[Scheduler]>, Arc<tokio::sync::Mutex<()>>);

/// At least one engine, unique names, at most one engine per [`VoiceKind`], consistent
/// `clones` and `steps`.
pub fn check_specs<'a>(specs: impl IntoIterator<Item = &'a EngineSpec>) -> anyhow::Result<()> {
    let (mut names, mut kinds, mut any) = (HashSet::new(), Vec::new(), false);
    for s in specs {
        any = true;
        if !names.insert(s.name) {
            bail!("duplicate engine name '{}'", s.name);
        }
        if kinds.contains(&s.voices) {
            bail!("more than one engine with {:?} voices", s.voices);
        }
        if s.voices == VoiceKind::Cloned && !s.clones {
            bail!("engine '{}' has cloned voices but cannot clone", s.name);
        }
        if s.voices == VoiceKind::Styles && s.clones {
            bail!("engine '{}' has styles and cannot also clone", s.name);
        }
        if s.steps.min > s.steps.max {
            bail!("engine '{}': steps.min is above steps.max", s.name);
        }
        kinds.push(s.voices);
        for (i, v) in s.fixed_voices.iter().enumerate() {
            if SUPERTONIC_STYLES.contains(&v.as_str()) || s.fixed_voices[..i].contains(v) {
                bail!("engine '{}': voice '{v}' is not unique", s.name);
            }
        }
    }
    if !any {
        bail!("no engines");
    }
    Ok(())
}

impl Engines {
    pub fn new(list: Vec<Scheduler>) -> anyhow::Result<Self> {
        check_specs(list.iter().map(|s| &**s.spec()))?;
        Ok(Self(list.into(), Arc::default()))
    }

    /// Held while an engine is turned on/off or its files are removed: those steps (and the
    /// "last engine on" check) must not interleave.
    pub async fn switching(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.1.clone().lock_owned().await
    }

    pub fn default(&self) -> &Scheduler {
        &self.0[0]
    }

    /// The first engine that is on (else the default): health and status describe it, a turned-off
    /// engine's old load failure must not.
    pub fn primary(&self) -> &Scheduler {
        self.enabled().next().unwrap_or_else(|| self.default())
    }

    pub fn by_name(&self, name: &str) -> Option<&Scheduler> {
        self.iter().find(|s| s.spec().name == name)
    }

    /// Engines with style voices first: a custom style may share a name with a builtin voice
    /// and then wins (re-evaluated on every call, the style store can reload).
    fn by_priority(&self) -> impl Iterator<Item = &Scheduler> {
        let is_styles = |s: &&Scheduler| s.spec().voices == VoiceKind::Styles;
        self.enabled()
            .filter(is_styles)
            .chain(self.enabled().filter(move |s| !is_styles(s)))
    }

    /// The engines that are turned on.
    pub fn enabled(&self) -> impl Iterator<Item = &Scheduler> {
        self.iter().filter(|s| s.enabled())
    }

    pub fn is_enabled(&self, name: &str) -> bool {
        self.by_name(name).is_some_and(Scheduler::enabled)
    }

    pub fn for_voice(&self, voice: &str) -> Option<(&Scheduler, VoiceData)> {
        self.by_priority()
            .find_map(|s| Some((s, s.voices().get(voice)?)))
    }

    /// Every voice once as (engine name, voice); a shadowed builtin voice is left out.
    pub fn listed(&self) -> Vec<(&'static str, ListedVoice)> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for s in self.by_priority() {
            for v in s.voices().list() {
                if seen.insert(v.0.clone()) {
                    out.push((s.spec().name, v));
                }
            }
        }
        out
    }

    /// The engine of `voice`; a voice of a turned-off engine goes to that engine (it answers
    /// `engine_disabled`), an unknown one to the default engine, which reports it.
    pub fn of(&self, voice: &str) -> &Scheduler {
        let off = || self.iter().find(|s| s.voices().get(voice).is_some());
        // An unknown voice goes to an engine that is on, which reports it as unknown.
        let fallback = || self.enabled().next().unwrap_or(self.default());
        (self.for_voice(voice).map(|(s, _)| s))
            .or_else(off)
            .unwrap_or_else(fallback)
    }

    /// The first enabled engine that clones voices (the default of `POST /api/voices`).
    pub fn cloning(&self) -> Option<&Scheduler> {
        self.enabled().find(|s| s.spec().clones)
    }

    /// Whether an engine with style voices is on.
    pub fn has_styles(&self) -> bool {
        self.enabled().any(|s| s.spec().voices == VoiceKind::Styles)
    }

    /// Whether an engine of another kind than `kind` has a voice `name` (a lookup that
    /// doesn't touch the voice).
    pub fn taken_by_other(&self, name: &str, kind: VoiceKind) -> bool {
        self.iter()
            .filter(|s| s.spec().voices != kind)
            .any(|s| s.voices().list().iter().any(|v| v.0 == name))
    }

    /// Whether an engine other than `engine` has a voice `name`.
    pub fn taken_outside(&self, name: &str, engine: &str) -> bool {
        self.iter()
            .filter(|s| s.spec().name != engine)
            .any(|s| s.voices().list().iter().any(|v| v.0 == name))
    }

    pub fn iter(&self) -> impl Iterator<Item = &Scheduler> {
        self.0.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::check_specs;
    use crate::engine_spec::VoiceKind;
    use crate::mock::mock_spec;

    #[test]
    fn a_cloned_spec_must_be_able_to_clone() {
        let mut spec = mock_spec(VoiceKind::Cloned);
        assert!(check_specs([&spec]).is_ok());
        spec.clones = false;
        assert!(check_specs([&spec]).is_err());
    }

    #[test]
    fn styles_cannot_clone_and_steps_must_be_a_range() {
        let mut spec = mock_spec(VoiceKind::Styles);
        spec.clones = true;
        assert!(check_specs([&spec]).is_err());
        spec.clones = false;
        spec.steps.min = spec.steps.max + 1;
        assert!(check_specs([&spec]).is_err());
    }
}
