//! Backend-agnostic voice access: the scheduler and API see opaque [`VoiceData`].
mod disk;
pub mod meta;
pub mod store;
pub mod validate;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use crate::engine::{SynthError, VoiceData};
use crate::styles::{Style, StyleKind, StyleStore};

/// A cloned voice: reference text plus what the backend needs to speak with it.
pub struct ClonedVoice {
    pub ref_text: String,
    /// Backend codes from `clone_voice`; empty: the backend uses `pcm`.
    pub codes: Vec<u8>,
    /// 24 kHz mono reference.
    pub pcm: Vec<f32>,
}

pub trait VoiceLookup: Send + Sync {
    fn get(&self, name: &str) -> Option<VoiceData>;
    /// Sorted (name, kind, path) for `/v1/styles`.
    fn list(&self) -> Vec<(String, StyleKind, Option<PathBuf>)>;
}

impl VoiceLookup for StyleStore {
    fn get(&self, name: &str) -> Option<VoiceData> {
        StyleStore::get(self, name).map(|s| s as VoiceData)
    }

    fn list(&self) -> Vec<(String, StyleKind, Option<PathBuf>)> {
        StyleStore::list(self)
    }
}

/// Fixed in-memory cloned voices (tests).
pub struct MemoryVoices(pub BTreeMap<String, Arc<ClonedVoice>>);

impl VoiceLookup for MemoryVoices {
    fn get(&self, name: &str) -> Option<VoiceData> {
        self.0.get(name).map(|v| v.clone() as VoiceData)
    }

    fn list(&self) -> Vec<(String, StyleKind, Option<PathBuf>)> {
        self.0
            .keys()
            .map(|n| (n.clone(), StyleKind::Cloned, None))
            .collect()
    }
}

/// The fixed voices of a Builtin engine; a voice is its name.
pub struct FixedVoices(pub Vec<String>);

impl VoiceLookup for FixedVoices {
    fn get(&self, name: &str) -> Option<VoiceData> {
        let n = self.0.iter().find(|n| *n == name)?;
        Some(Arc::new(n.clone()) as VoiceData)
    }

    fn list(&self) -> Vec<(String, StyleKind, Option<PathBuf>)> {
        let mut v: Vec<_> = self
            .0
            .iter()
            .map(|n| (n.clone(), StyleKind::Builtin, None))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }
}

/// A Builtin engine that also clones: its fixed voices, then its cloned ones.
pub struct FixedAndCloned(pub FixedVoices, pub Arc<store::ClonedStore>);

impl VoiceLookup for FixedAndCloned {
    fn get(&self, name: &str) -> Option<VoiceData> {
        self.0.get(name).or_else(|| self.1.get(name))
    }

    fn list(&self) -> Vec<(String, StyleKind, Option<PathBuf>)> {
        self.0.list().into_iter().chain(self.1.list()).collect()
    }
}

pub fn fixed_voice_of(v: &VoiceData) -> Result<&str, SynthError> {
    v.downcast_ref::<String>()
        .map(String::as_str)
        .ok_or_else(|| SynthError::UnknownVoice("not a fixed voice".into()))
}

pub fn style_of(v: &VoiceData) -> Result<&Style, SynthError> {
    v.downcast_ref::<Style>()
        .ok_or_else(|| SynthError::UnknownVoice("not a Supertonic voice style".into()))
}

pub fn cloned_of(v: &VoiceData) -> Result<&ClonedVoice, SynthError> {
    v.downcast_ref::<ClonedVoice>()
        .ok_or_else(|| SynthError::UnknownVoice("not a cloned voice".into()))
}
