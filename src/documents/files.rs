//! Output folder: merged MP3s, chunk audio and the chapters ZIP.
use std::fs;
use std::path::{Path, PathBuf};

use super::{JobError, JobManager, OutputFile, chunk_path};
use crate::db::{ChunkStatus, Job};
use crate::merge::{self, ChapterMark};

impl JobManager {
    /// Path of a done chunk's MP3, if it exists on disk.
    pub fn chunk_audio_path(&self, id: &str, idx: i64) -> Result<PathBuf, JobError> {
        self.db
            .chunk(id, idx)?
            .filter(|c| c.status == ChunkStatus::Done)
            .map(|_| chunk_path(&self.config, id, idx))
            .filter(|p| p.exists())
            .ok_or(JobError::NotFound)
    }

    /// Merged output MP3 path, if it exists.
    pub fn output_path(&self, id: &str) -> Result<PathBuf, JobError> {
        self.output_of(&self.job(id)?)
            .filter(|p| p.exists())
            .ok_or(JobError::NotFound)
    }

    /// Every MP3 in the output folder, newest first, with the document it belongs to (if any —
    /// a document can be deleted while keeping its MP3).
    pub fn output_files(&self) -> Result<Vec<OutputFile>, JobError> {
        let jobs = self.db.list_jobs()?;
        let owner = |name: &str| {
            jobs.iter()
                .find(|j| j.output_mp3_path.as_deref() == Some(name))
        };
        let mut files: Vec<OutputFile> = match fs::read_dir(&self.config.output_dir) {
            Ok(rd) => rd
                .flatten()
                .filter_map(|e| {
                    let path = e.path();
                    let name = path.file_name()?.to_str()?.to_string();
                    let meta = e.metadata().ok().filter(|m| m.is_file())?;
                    // Skips `.mp3.tmp` of a merge in progress, and dotfiles `output_file_path` refuses.
                    if !name.ends_with(".mp3") || name.starts_with('.') {
                        return None;
                    }
                    let job = owner(&name);
                    Some(OutputFile {
                        name,
                        size_bytes: meta.len(),
                        modified_at: meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map_or(0, |d| d.as_secs() as i64),
                        job_id: job.map(|j| j.id.clone()),
                        job_title: job.map(|j| j.title.clone()),
                    })
                })
                .collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(anyhow::Error::from(e).into()),
        };
        files.sort_by(|a, b| b.modified_at.cmp(&a.modified_at).then(a.name.cmp(&b.name)));
        Ok(files)
    }

    /// Path of a file listed by `output_files`. `name` must be a bare `*.mp3` file name.
    pub fn output_file_path(&self, name: &str) -> Result<PathBuf, JobError> {
        let bare = Path::new(name).file_name().and_then(|n| n.to_str()) == Some(name);
        if !bare || name.starts_with('.') || !name.ends_with(".mp3") {
            return Err(JobError::Invalid(format!("invalid file name '{name}'")));
        }
        let path = self.config.output_dir.join(name);
        if path.is_file() {
            Ok(path)
        } else {
            Err(JobError::FileNotFound(name.to_string()))
        }
    }

    /// Delete an output MP3; its document (if any) keeps existing without output.
    pub fn delete_output_file(&self, name: &str) -> Result<(), JobError> {
        let path = self.output_file_path(name)?;
        fs::remove_file(&path).map_err(anyhow::Error::from)?;
        let jobs = self.db.list_jobs()?;
        if let Some(j) = jobs
            .iter()
            .find(|j| j.output_mp3_path.as_deref() == Some(name))
        {
            self.db.set_job_output(&j.id, None)?;
            self.emit(&j.id);
        }
        Ok(())
    }

    /// Stream the chapters ZIP into `w` (blocking; call from spawn_blocking).
    pub fn write_chapters_zip<W: std::io::Write>(&self, id: &str, w: W) -> Result<(), JobError> {
        let path = self.output_path(id)?;
        let marks: Vec<ChapterMark> = self
            .db
            .chapters(id)?
            .into_iter()
            .filter_map(|c| {
                Some(ChapterMark {
                    start_ms: u64::try_from(c.start_ms?).ok()?,
                    end_ms: u64::try_from(c.end_ms?).ok()?,
                    title: c.title,
                })
            })
            .collect();
        Ok(merge::write_chapters_zip(w, &path, &marks)?)
    }

    /// The job's merged MP3 (`output_mp3_path` holds its file name in the output folder).
    pub(super) fn output_of(&self, j: &Job) -> Option<PathBuf> {
        j.output_mp3_path
            .as_deref()
            .map(|n| self.config.output_dir.join(n))
    }
}
