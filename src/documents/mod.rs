//! Document (long-form TTS) job manager / background worker.
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, broadcast};
use tokio_util::sync::CancellationToken;

use crate::config::{Config, MAX_THROTTLE_MS, SPEED_RANGE, STEPS_RANGE};
use crate::db::{ChapterRow, Db, JobStatus, NewJob};
use crate::input::Book;
use crate::scheduler::Scheduler;
use crate::styles::StyleStore;
use crate::{audio, chunker, preprocess};
use worker::drop_chunk_files;

mod files;
mod state;
#[cfg(test)]
mod tests;
mod worker;

#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error("job or chunk not found")]
    NotFound,
    #[error("file '{0}' not found")]
    FileNotFound(String),
    /// Bad input or action not allowed in the current state (API maps to 400).
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

/// Options for a new job (validated by `JobManager::create`).
#[derive(Debug, Clone)]
pub struct JobOptions {
    pub voice: String,
    pub lang: String,
    pub steps: u32,
    pub speed: f32,
    pub bitrate_kbps: u32,
    pub throttle_ms: u64,
}

/// Live-editable settings (PATCH / resume body); all optional.
#[derive(Debug, Clone, Default, serde::Deserialize, utoipa::ToSchema)]
#[schema(example = json!({"throttle_ms": 4000, "steps": 10, "speed": 1.1}))]
pub struct JobSettings {
    /// Pause between chunks in ms.
    #[schema(maximum = 60000)]
    pub throttle_ms: Option<u64>,
    #[schema(minimum = 1, maximum = 50)]
    pub steps: Option<u32>,
    #[schema(minimum = 0.7, maximum = 2.0)]
    pub speed: Option<f32>,
}

/// A document job (`Job` in the OpenAPI spec, `GET /openapi.json`).
#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
pub struct JobView {
    #[schema(example = "5f0c2d1e-8a4b-4c1e-9f3a-2b7d6e1c0a99")]
    pub id: String,
    #[schema(example = "My Book")]
    pub title: String,
    pub author: Option<String>,
    #[schema(example = "M3")]
    pub voice: String,
    #[schema(example = "en")]
    pub lang: String,
    #[schema(example = 8)]
    pub steps: u32,
    #[schema(example = 1.0)]
    pub speed: f32,
    /// MP3 bitrate: 64, 96 or 128.
    #[schema(example = 96)]
    pub bitrate_kbps: u32,
    #[schema(example = 1500)]
    pub throttle_ms: u64,
    pub status: JobStatus,
    pub total_chunks: i64,
    pub done_chunks: i64,
    /// `done_chunks / total_chunks`, 0-100, one decimal; 100 once fully completed (skipped
    /// chunks included).
    #[schema(example = 33.3)]
    pub percent: f64,
    /// Audio generated so far (done chunks incl. pauses).
    pub total_duration_ms: i64,
    /// Time spent converting the done chunks (synthesis + encoding, without the pauses between
    /// parts), so `total_duration_ms / total_synth_ms` is the speed of the speech engine itself.
    /// 0 (like `total_wall_ms`) when some done chunks finished before timing was recorded.
    pub total_synth_ms: i64,
    /// Elapsed time of the done chunks incl. the pauses between parts (not merging or waiting
    /// in the queue).
    pub total_wall_ms: i64,
    /// Audio seconds generated per wall-clock second in the current run; `null` when not running.
    pub speed_factor: Option<f64>,
    /// Estimated seconds left (recent chunk average); `null` when not running.
    pub eta_secs: Option<u64>,
    pub current_chunk_idx: Option<i64>,
    /// First ~80 characters of the chunk being read.
    #[schema(example = "Water leak detected in the kitchen.")]
    pub current_snippet: Option<String>,
    pub error_message: Option<String>,
    /// The chunk that failed 3 times (`paused_error`): edit or skip it.
    pub error_chunk_idx: Option<i64>,
    /// Full text of the stuck chunk.
    pub error_chunk_text: Option<String>,
    /// A merged MP3 exists (complete or partial).
    pub has_output: bool,
    /// File name of the merged MP3 in the output folder (see `GET /api/files`).
    #[schema(example = "My_Book_3f2a1b9c.mp3")]
    pub output_file: Option<String>,
    /// Size of the merged MP3 in bytes.
    pub output_bytes: Option<u64>,
    /// A partially saved (`completed`) document with chunks left: `POST /api/jobs/{id}/resume`
    /// continues it.
    pub can_continue: bool,
    /// 1-based place among `queued` jobs (1 = taken next); `null` when the job is not queued.
    #[schema(minimum = 1, example = 1)]
    pub queue_position: Option<usize>,
    /// Queue order: higher first, then oldest first. Raised by `move-to-front`.
    #[schema(example = 0)]
    pub priority: i64,
    pub chapters: Vec<ChapterRow>,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds.
    pub updated_at: i64,
}

/// An MP3 in the output folder (`GET /api/files`).
#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
pub struct OutputFile {
    #[schema(example = "My_Book_3f2a1b9c.mp3")]
    pub name: String,
    pub size_bytes: u64,
    /// Unix seconds.
    pub modified_at: i64,
    /// `null` when the file's document was deleted.
    pub job_id: Option<String>,
    pub job_title: Option<String>,
}

#[derive(Debug, Clone)]
pub enum JobEvent {
    Job(Box<JobView>),
    Deleted(String),
}

/// The job the worker currently owns + its run-session stats.
struct Active {
    id: String,
    token: CancellationToken,
    current: Option<(i64, String)>,
    started: Instant,
    audio_ms: i64,
    /// Wall time of recent chunks incl. retries and throttle (last 10).
    recent: VecDeque<Duration>,
}

/// Longest edited chunk text: a few chunker-sized sentences, so one chunk stays one synthesis.
const MAX_CHUNK_CHARS: usize = 1000;
/// Synthesis attempts per chunk before the job pauses with `paused_error`.
const MAX_ATTEMPTS: usize = 3;
/// Longest document (characters to speak): ~5x a very long novel. Bounds memory and the
/// single DB transaction that stores its chunks, during which other requests wait.
const MAX_DOC_CHARS: usize = 20_000_000;

use JobStatus::*;
const RESUMABLE: [JobStatus; 3] = [Paused, PausedError, Failed];
const ALL: [JobStatus; 8] = [
    Queued,
    Running,
    Paused,
    PausedError,
    Merging,
    Completed,
    Cancelled,
    Failed,
];

pub struct JobManager {
    pub db: Db,
    pub scheduler: Scheduler,
    pub styles: Arc<StyleStore>,
    pub config: Arc<Config>,
    /// Sleep after the 1st / 2nd failed attempt of a chunk.
    backoff: [Duration; MAX_ATTEMPTS - 1],
    events: broadcast::Sender<JobEvent>,
    wake: Notify,
    /// Guards every job status change that races with the worker (claim, pause, cancel, ...).
    active: Mutex<Option<Active>>,
    /// Orders read-and-send in `emit`, so an older view of a job is never sent after a newer one.
    emit_lock: Mutex<()>,
    /// Cached `api_priority` setting: read on every `/v1` request, so it must not wait on the DB.
    api_priority: AtomicBool,
}

fn job_dir(cfg: &Config, id: &str) -> PathBuf {
    cfg.data_dir.join("jobs").join(id)
}

fn chunk_path(cfg: &Config, id: &str, idx: i64) -> PathBuf {
    job_dir(cfg, id)
        .join("chunks")
        .join(format!("{idx:06}.mp3"))
}

fn not_allowed(status: JobStatus) -> JobError {
    JobError::Invalid(format!("not allowed while the job is {}", status.as_str()))
}

pub fn check_settings(s: &JobSettings) -> Result<(), JobError> {
    if s.throttle_ms.is_some_and(|t| t > MAX_THROTTLE_MS) {
        return Err(JobError::Invalid(format!(
            "throttle_ms must be at most {MAX_THROTTLE_MS}"
        )));
    }
    if s.steps.is_some_and(|v| !STEPS_RANGE.contains(&v)) {
        return Err(JobError::Invalid(format!(
            "steps must be between {} and {}",
            STEPS_RANGE.start(),
            STEPS_RANGE.end()
        )));
    }
    if s.speed.is_some_and(|v| !SPEED_RANGE.contains(&v)) {
        return Err(JobError::Invalid(format!(
            "speed must be between {} and {}",
            SPEED_RANGE.start(),
            SPEED_RANGE.end()
        )));
    }
    Ok(())
}

impl JobManager {
    pub fn new(
        db: Db,
        scheduler: Scheduler,
        styles: Arc<StyleStore>,
        config: Arc<Config>,
    ) -> Arc<Self> {
        let api_priority = db
            .setting("api_priority")
            .ok()
            .flatten()
            .is_none_or(|v| v != "false");
        Arc::new(Self {
            db,
            scheduler,
            styles,
            config,
            backoff: [Duration::from_secs(1), Duration::from_secs(3)],
            events: broadcast::channel(256).0,
            wake: Notify::new(),
            active: Mutex::new(None),
            emit_lock: Mutex::new(()),
            api_priority: AtomicBool::new(api_priority),
        })
    }

    /// Refuses deleting or replacing a voice an unfinished document reads with (it would fail,
    /// or switch narrator mid-book).
    pub fn ensure_voice_free(&self, voice: &str) -> Result<(), JobError> {
        if self.db.voice_in_use(voice)? {
            return Err(JobError::Invalid(format!(
                "voice '{voice}' is used by an unfinished document: finish or delete it first"
            )));
        }
        Ok(())
    }

    /// Studio switch "API first" (default on): `/v1` requests go ahead of document chunks.
    /// Off: they wait while a document is converting. Persisted in the `settings` table.
    pub fn api_priority(&self) -> bool {
        self.api_priority.load(Ordering::Relaxed)
    }

    pub fn set_api_priority(&self, on: bool) -> Result<(), JobError> {
        self.db
            .set_setting("api_priority", if on { "true" } else { "false" })?;
        self.api_priority.store(on, Ordering::Relaxed);
        Ok(())
    }

    /// Id of the document the worker is converting (or merging).
    pub fn converting(&self) -> Option<String> {
        self.active().as_ref().map(|a| a.id.clone())
    }

    /// Crash recovery (db.recover_on_startup) + spawn the background worker task.
    pub fn start(self: &Arc<Self>) -> anyhow::Result<()> {
        self.db.recover_on_startup(self.config.auto_resume_jobs)?;
        // Merges cut short by a kill leave `<name>.mp3.tmp` behind (hidden from Files).
        for e in fs::read_dir(&self.config.output_dir)
            .into_iter()
            .flatten()
            .flatten()
        {
            if e.file_name().to_string_lossy().ends_with(".mp3.tmp") {
                let _ = fs::remove_file(e.path());
            }
        }
        tokio::spawn(self.clone().worker());
        Ok(())
    }

    pub fn subscribe(&self) -> broadcast::Receiver<JobEvent> {
        self.events.subscribe()
    }

    pub fn create(&self, book: Book, opts: JobOptions) -> Result<JobView, JobError> {
        let invalid = |m: &str| Err(JobError::Invalid(m.into()));
        if self.styles.get(&opts.voice).is_none() {
            return invalid(&format!("unknown voice '{}'", opts.voice));
        }
        if !preprocess::is_supported_lang(&opts.lang) {
            return invalid(&format!("unsupported language '{}'", opts.lang));
        }
        check_settings(&JobSettings {
            throttle_ms: Some(opts.throttle_ms),
            steps: Some(opts.steps),
            speed: Some(opts.speed),
        })?;
        if !audio::BITRATES.contains(&opts.bitrate_kbps) {
            return invalid(&format!(
                "bitrate_kbps must be one of {:?}",
                audio::BITRATES
            ));
        }
        let chars: usize = book.chapters.iter().map(|c| c.text.chars().count()).sum();
        if chars > MAX_DOC_CHARS {
            return invalid(&format!(
                "the document has {chars} characters; the limit is {MAX_DOC_CHARS}"
            ));
        }
        let chunks = chunker::chunk_book(&book, &opts.lang);
        if chunks.is_empty() {
            return invalid("the book contains no text");
        }
        let new = NewJob {
            title: book.title,
            author: book.author,
            voice: opts.voice,
            lang: opts.lang,
            steps: opts.steps,
            speed: opts.speed,
            bitrate_kbps: opts.bitrate_kbps,
            throttle_ms: opts.throttle_ms,
        };
        let titles: Vec<String> = book.chapters.into_iter().map(|c| c.title).collect();
        let job = self.db.create_job(&new, &titles, &chunks)?;
        self.emit(&job.id);
        self.wake.notify_one();
        Ok(self.view(job)?)
    }

    pub fn get(&self, id: &str) -> Result<JobView, JobError> {
        Ok(self.view(self.job(id)?)?)
    }

    pub fn list(&self) -> Result<Vec<JobView>, JobError> {
        let jobs = self.db.list_jobs()?;
        Ok(jobs
            .into_iter()
            .map(|j| self.view(j))
            .collect::<anyhow::Result<_>>()?)
    }

    pub async fn pause(&self, id: &str) -> Result<JobView, JobError> {
        self.transition(id, &[Queued, Running], Paused)?;
        self.wait_released(id).await;
        self.get(id)
    }

    /// Also continues a partially saved (`completed` with unfinished chunks) document; the
    /// final merge then replaces the partial MP3.
    pub async fn resume(&self, id: &str, settings: JobSettings) -> Result<JobView, JobError> {
        let partial =
            self.job(id)?.status == Completed && self.db.next_unfinished_chunk(id)?.is_some();
        let allowed: &[JobStatus] = if partial { &[Completed] } else { &RESUMABLE };
        // Validate, store the settings, then queue: the worker may claim the job right away.
        check_settings(&settings)?;
        let status = self.job(id)?.status;
        if !allowed.contains(&status) {
            return Err(not_allowed(status));
        }
        self.update_settings(id, settings)?;
        self.transition(id, allowed, Queued)?;
        self.wake.notify_one();
        self.get(id)
    }

    /// Take this document next. A running one yields to it after its current chunk.
    pub fn move_to_front(&self, id: &str) -> Result<JobView, JobError> {
        if matches!(self.job(id)?.status, Completed | Cancelled) {
            return Err(JobError::Invalid("job is already finished".into()));
        }
        self.db.move_to_front(id)?;
        self.wake.notify_one();
        self.emit(id);
        self.emit_queue();
        self.get(id)
    }

    pub fn update_settings(&self, id: &str, s: JobSettings) -> Result<JobView, JobError> {
        check_settings(&s)?;
        if self.job(id)?.status == Cancelled {
            return Err(JobError::Invalid("job is cancelled".into()));
        }
        self.db
            .update_job_settings(id, s.throttle_ms, s.steps, s.speed)?;
        self.emit(id);
        self.get(id)
    }

    pub async fn finish_partial(self: &Arc<Self>, id: &str) -> Result<JobView, JobError> {
        if self.job(id)?.done_chunks == 0 {
            return Err(JobError::Invalid("no finished chunks to merge yet".into()));
        }
        let allowed = [Queued, Running, Paused, PausedError, Failed];
        self.transition(id, &allowed, Merging)?;
        // Detached: a dropped request (client gone) must not leave the job stuck in `merging`.
        let (this, jid) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            this.wait_released(&jid).await;
            let (status, err) = this.merge(&jid).await;
            this.db.set_job_status(&jid, status, err.as_deref(), None)?;
            if status == Completed {
                drop_chunk_files(&this.db, &this.config, &jid).await;
            }
            this.emit(&jid);
            anyhow::Ok(())
        })
        .await
        .map_err(anyhow::Error::from)??;
        self.get(id)
    }

    pub async fn delete(&self, id: &str, delete_output: bool) -> Result<(), JobError> {
        // Not while merging: the merge can't be interrupted and would race the cleanup.
        let deletable: Vec<JobStatus> = ALL.into_iter().filter(|s| *s != Merging).collect();
        self.transition(id, &deletable, Cancelled)?;
        self.wait_released(id).await;
        // Keep the row if the folder can't go: a retried delete then finds it again.
        match tokio::fs::remove_dir_all(job_dir(&self.config, id)).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(JobError::Internal(anyhow::anyhow!(
                    "couldn't delete the job's folder: {e}"
                )));
            }
            _ => {}
        }
        // Read after waiting: a merge that was running may have just stored its output.
        let out = self.output_of(&self.job(id)?);
        if let Some(out) = out.filter(|_| delete_output) {
            let _ = tokio::fs::remove_file(out).await;
        }
        // Under emit_lock: a concurrent emit can't send this job again after `deleted`.
        let _order = self
            .emit_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.db.delete_job(id)?;
        let _ = self.events.send(JobEvent::Deleted(id.to_string()));
        Ok(())
    }

    pub async fn edit_chunk(&self, id: &str, idx: i64, text: String) -> Result<JobView, JobError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(JobError::Invalid("chunk text must not be empty".into()));
        }
        if text.chars().count() > MAX_CHUNK_CHARS {
            return Err(JobError::Invalid(format!(
                "chunk text must be at most {MAX_CHUNK_CHARS} characters"
            )));
        }
        self.change_chunk(id, idx, |db| db.edit_chunk_text(id, idx, text))?;
        self.resume(id, JobSettings::default()).await
    }

    pub async fn skip_chunk(&self, id: &str, idx: i64) -> Result<JobView, JobError> {
        self.change_chunk(id, idx, |db| db.mark_chunk_skipped(id, idx))?;
        self.resume(id, JobSettings::default()).await
    }

    pub fn chunks(&self, id: &str) -> Result<Vec<crate::db::ChunkRow>, JobError> {
        self.job(id)?;
        Ok(self.db.chunks(id)?)
    }
}
