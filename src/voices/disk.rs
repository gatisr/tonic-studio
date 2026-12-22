//! Files of one voice folder: atomic writes, reading, persisting.
use std::path::Path;
use std::sync::Arc;

use super::ClonedVoice;
use super::meta::{CODES, META, Voice, WAV};
use super::validate::{self, valid_id};

pub(super) struct Entry {
    pub(super) meta: Voice,
    pub(super) voice: Arc<ClonedVoice>,
}

fn tmp_path(path: &Path) -> std::path::PathBuf {
    path.with_extension("tmp")
}

/// Written and synced to disk: a power loss after the rename must not leave an empty file.
fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::File::create(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Temp file in the same directory, then rename.
pub(super) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = tmp_path(path);
    write_synced(&tmp, bytes)?;
    std::fs::rename(tmp, path)
}

pub(super) fn read_voice(dir: &Path, engine: &str) -> anyhow::Result<Entry> {
    let mut meta: Voice = serde_json::from_slice(&std::fs::read(dir.join(META))?)?;
    anyhow::ensure!(valid_id(&meta.id), "bad id {:?}", meta.id);
    let pcm = validate::parse_wav(&std::fs::read(dir.join(WAV))?)
        .map_err(|e| anyhow::anyhow!(e.message))?;
    // Stale (no codes, or made by another engine): empty codes, `get` re-creates them. The old
    // file goes, because `meta.engine` is rewritten to the owner and would vouch for it.
    let codes = match std::fs::read(dir.join(CODES)) {
        Ok(c) if meta.engine == engine => c,
        _ => {
            let _ = std::fs::remove_file(dir.join(CODES));
            Vec::new()
        }
    };
    meta.engine = engine.into();
    let voice = Arc::new(ClonedVoice {
        ref_text: meta.ref_text.clone(),
        codes,
        pcm,
    });
    Ok(Entry { meta, voice })
}

/// Every new file is written under a temp name first and renamed only when all writes worked,
/// so a failed write leaves the old voice intact. `voice.json` is renamed last.
pub(super) fn persist(
    dir: &Path,
    meta: &Voice,
    audio: Option<(&[u8], &[u8])>,
) -> std::io::Result<()> {
    let meta_json = serde_json::to_vec_pretty(meta)?;
    let mut files = Vec::new();
    if let Some((wav, codes)) = audio {
        files.push((dir.join(WAV), wav));
        files.push((dir.join(CODES), codes));
    }
    files.push((dir.join(META), &meta_json));
    let staged = files
        .iter()
        .try_for_each(|(p, b)| write_synced(&tmp_path(p), b));
    if let Err(e) = staged {
        files
            .iter()
            .for_each(|(p, _)| drop(std::fs::remove_file(tmp_path(p))));
        return Err(e);
    }
    if audio.is_some() {
        // No codes.bin while the wav is replaced: a partial rename re-codes lazily.
        match std::fs::remove_file(dir.join(CODES)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    files
        .iter()
        .try_for_each(|(p, _)| std::fs::rename(tmp_path(p), p))
}
