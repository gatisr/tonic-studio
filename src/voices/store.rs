//! Cloned voices on disk: `<dir>/<id>/{voice.json, ref.wav, codes.bin}`, every write atomic.
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use super::disk::{Entry, persist, read_voice, write_atomic};
use super::meta::{CODES, StoreError, Voice, WAV};
use super::{ClonedVoice, VoiceLookup};
use crate::engine::VoiceData;
use crate::scheduler::Scheduler;
use crate::styles::StyleKind;
use crate::synth_error::SynthError;

pub struct ClonedStore {
    dir: PathBuf,
    /// `EngineSpec::name` of the running engine.
    engine: &'static str,
    entries: Mutex<BTreeMap<String, Entry>>,
    /// Ids being re-coded now.
    recoding: Mutex<HashSet<String>>,
    scheduler: OnceLock<Scheduler>,
    rt: tokio::runtime::Handle,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ClonedStore {
    /// Loads every voice folder; broken ones are skipped with a warning. Call inside the runtime.
    pub fn load(dir: PathBuf, engine: &'static str) -> Arc<Self> {
        let mut entries = BTreeMap::new();
        for d in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            match read_voice(&d.path(), engine) {
                Ok(e) if d.file_name().to_str() == Some(e.meta.id.as_str()) => {
                    entries.insert(e.meta.id.clone(), e);
                }
                Ok(_) => tracing::warn!(
                    "skipping {}: folder name differs from id",
                    d.path().display()
                ),
                Err(e) => tracing::warn!("skipping voice folder {}: {e:#}", d.path().display()),
            }
        }
        Arc::new(Self {
            dir,
            engine,
            entries: Mutex::new(entries),
            recoding: Default::default(),
            scheduler: OnceLock::new(),
            rt: tokio::runtime::Handle::current(),
        })
    }

    /// `EngineSpec::name` of the engine the store belongs to.
    pub fn engine(&self) -> &'static str {
        self.engine
    }

    /// The scheduler exists only after the store (it takes the store as its voices).
    pub fn attach(&self, scheduler: Scheduler) {
        let _ = self.scheduler.set(scheduler);
    }

    pub fn voices(&self) -> Vec<Voice> {
        lock(&self.entries)
            .values()
            .map(|e| e.meta.clone())
            .collect()
    }

    pub fn voice(&self, id: &str) -> Option<Voice> {
        lock(&self.entries).get(id).map(|e| e.meta.clone())
    }

    pub fn audio_path(&self, id: &str) -> Result<PathBuf, StoreError> {
        self.voice(id)
            .map(|_| self.dir.join(id).join(WAV))
            .ok_or(StoreError::NotFound)
    }

    pub fn create(
        &self,
        meta: Voice,
        wav: &[u8],
        pcm: Vec<f32>,
        codes: Vec<u8>,
    ) -> Result<Voice, StoreError> {
        let mut entries = lock(&self.entries);
        if entries.contains_key(&meta.id) {
            return Err(StoreError::Exists);
        }
        let dir = self.dir.join(&meta.id);
        std::fs::create_dir_all(&self.dir)?;
        std::fs::create_dir(&dir).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => StoreError::Exists,
            _ => e.into(),
        })?;
        if let Err(e) = persist(&dir, &meta, Some((wav, &codes))) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e.into());
        }
        let voice = Arc::new(ClonedVoice {
            ref_text: meta.ref_text.clone(),
            codes,
            pcm,
        });
        entries.insert(
            meta.id.clone(),
            Entry {
                meta: meta.clone(),
                voice,
            },
        );
        Ok(meta)
    }

    /// New text fields and/or new audio (with its fresh codes) for an existing voice.
    pub fn update(
        &self,
        id: &str,
        edit: impl FnOnce(&mut Voice),
        audio: Option<(&[u8], Vec<f32>, Vec<u8>)>,
    ) -> Result<Voice, StoreError> {
        let mut entries = lock(&self.entries);
        let e = entries.get_mut(id).ok_or(StoreError::NotFound)?;
        let mut meta = e.meta.clone();
        edit(&mut meta);
        persist(
            &self.dir.join(id),
            &meta,
            audio.as_ref().map(|(w, _, c)| (*w, c.as_slice())),
        )?;
        // Same audio and text: keep the Arc (a running re-code recognises its voice by it).
        let voice = match audio {
            Some((_, pcm, codes)) => Arc::new(ClonedVoice {
                ref_text: meta.ref_text.clone(),
                codes,
                pcm,
            }),
            None if meta.ref_text == e.voice.ref_text => e.voice.clone(),
            None => Arc::new(ClonedVoice {
                ref_text: meta.ref_text.clone(),
                codes: e.voice.codes.clone(),
                pcm: e.voice.pcm.clone(),
            }),
        };
        *e = Entry {
            meta: meta.clone(),
            voice,
        };
        Ok(meta)
    }

    pub fn remove(&self, id: &str) -> Result<(), StoreError> {
        let mut entries = lock(&self.entries);
        if !entries.contains_key(id) {
            return Err(StoreError::NotFound);
        }
        std::fs::remove_dir_all(self.dir.join(id))?;
        entries.remove(id);
        Ok(())
    }

    /// Empty codes (missing or from another engine): re-create them once in the background.
    fn recode(self: &Arc<Self>, id: &str, old: Arc<ClonedVoice>) {
        let Some(sched) = self.scheduler.get().cloned() else {
            return;
        };
        // Not while the engine is off: it would fail; the next lookup after turn-on starts it.
        if !sched.enabled() || !lock(&self.recoding).insert(id.to_string()) {
            return;
        }
        let (store, id) = (self.clone(), id.to_string());
        // A failed id stays in `recoding` (not retried until restart), except a still-loading or turned-off engine.
        self.rt.spawn(async move {
            match sched.clone_voice(old.pcm.clone()).await {
                Ok(codes) => store.finish_recode(&id, &old, codes),
                Err(SynthError::NotReady | SynthError::EngineDisabled(_)) => {}
                Err(e) => {
                    tracing::warn!("re-coding voice {id} failed: {e}");
                    return; // stays in `recoding`: not retried until restart
                }
            }
            lock(&store.recoding).remove(&id);
        });
    }

    fn finish_recode(&self, id: &str, old: &Arc<ClonedVoice>, codes: Vec<u8>) {
        let mut entries = lock(&self.entries);
        // The voice changed meanwhile (new audio and codes): this result is stale.
        let Some(e) = entries.get_mut(id).filter(|e| Arc::ptr_eq(&e.voice, old)) else {
            return;
        };
        let meta = e.meta.clone();
        let dir = self.dir.join(id);
        let saved =
            write_atomic(&dir.join(CODES), &codes).and_then(|()| persist(&dir, &meta, None));
        match saved {
            Ok(()) => {
                let (ref_text, pcm) = (meta.ref_text.clone(), e.voice.pcm.clone());
                *e = Entry {
                    meta,
                    voice: Arc::new(ClonedVoice {
                        ref_text,
                        codes,
                        pcm,
                    }),
                };
            }
            Err(err) => tracing::warn!("saving codes of voice {id} failed: {err}"),
        }
    }
}

/// `get` needs the `Arc<Self>` to spawn the re-coding, so the lookup is on the Arc.
impl VoiceLookup for Arc<ClonedStore> {
    fn get(&self, name: &str) -> Option<VoiceData> {
        let (voice, stale) = {
            let entries = lock(&self.entries);
            let e = entries.get(name)?;
            (e.voice.clone(), e.voice.codes.is_empty())
        };
        if stale {
            self.recode(name, voice.clone());
        }
        Some(voice as VoiceData)
    }

    fn list(&self) -> Vec<(String, StyleKind, Option<PathBuf>)> {
        lock(&self.entries)
            .keys()
            .map(|id| {
                (
                    id.clone(),
                    StyleKind::Cloned,
                    Some(self.dir.join(id).join(WAV)),
                )
            })
            .collect()
    }
}
