//! The background worker: claims queued jobs, synthesizes chunks, merges the MP3.
use std::collections::VecDeque;
use std::fs;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use futures::FutureExt;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use super::{Active, JobManager, MAX_ATTEMPTS, chunk_path, job_dir};
use crate::audio;
use crate::config::Config;
use crate::db::{Db, Job, JobStatus};
use crate::engine::SynthError;
use crate::merge::{self, BookMeta, ChapterInput};
use crate::scheduler::{EngineStatus, Priority, SynthJob};
use JobStatus::*;

/// Why a chunk did not produce audio.
enum Stop {
    Cancelled,
    Failed(String),
}

/// Merge the job's done chunks into `<output_dir>/<title>_<id8>.mp3`, store chapter marks
/// and the output path. The chunk files stay: see [`drop_chunk_files`].
fn merge_job(db: &Db, cfg: &Config, id: &str) -> anyhow::Result<()> {
    let job = db.get_job(id)?.context("job not found")?;
    let done = db.done_chunk_files_order(id)?;
    anyhow::ensure!(!done.is_empty(), "nothing to save: every chunk was skipped");
    let chapters = db.chapters(id)?;
    // Only chapters with audio, so `merge_book`'s marks line up 1:1 with `idxs`.
    let (idxs, inputs): (Vec<i64>, Vec<ChapterInput>) = chapters
        .iter()
        .map(|c| {
            let chunk_files: Vec<_> = done
                .iter()
                .filter(|(ch, _)| *ch == c.chapter_idx)
                .map(|(_, idx)| chunk_path(cfg, id, *idx))
                .collect();
            (
                c.chapter_idx,
                ChapterInput {
                    title: c.title.clone(),
                    chunk_files,
                },
            )
        })
        .filter(|(_, i)| !i.chunk_files.is_empty())
        .unzip();
    fs::create_dir_all(&cfg.output_dir)?;
    let short = id.get(..8).unwrap_or(id);
    let out = cfg.output_dir.join(format!(
        "{}_{short}.mp3",
        merge::sanitize_filename(&job.title)
    ));
    let meta = BookMeta {
        title: job.title,
        author: job.author,
        voice: job.voice,
    };
    let res = merge::merge_book(&inputs, &out, &meta)?;
    let marks: Vec<(i64, i64, i64)> = idxs
        .iter()
        .zip(&res.chapters)
        .map(|(&c, m)| (c, m.start_ms as i64, m.end_ms as i64))
        .collect();
    db.set_chapter_marks(id, &marks)?;
    // Only the file name: OUTPUT_DIR may move (another mount) without orphaning the job.
    let name = out.file_name().map(|n| n.to_string_lossy());
    db.set_job_output(id, name.as_deref())?;
    Ok(())
}

/// Once `completed` is stored (a crash before that re-merges from the chunk files), drop them
/// unless configured to keep them or the merge was partial (a resume needs them for the full one).
pub(super) async fn drop_chunk_files(db: &Db, cfg: &Arc<Config>, id: &str) {
    let (db, cfg, id) = (db.clone(), cfg.clone(), id.to_string());
    // Blocking pool: a long book has thousands of chunk files.
    let _ = tokio::task::spawn_blocking(move || {
        if !cfg.keep_chunk_files && db.next_unfinished_chunk(&id).is_ok_and(|c| c.is_none()) {
            let _ = fs::remove_dir_all(job_dir(&cfg, &id).join("chunks"));
        }
    })
    .await;
}

impl JobManager {
    pub(super) async fn merge(&self, id: &str) -> (JobStatus, Option<String>) {
        let (db, cfg, jid) = (self.db.clone(), self.config.clone(), id.to_string());
        match tokio::task::spawn_blocking(move || merge_job(&db, &cfg, &jid)).await {
            Ok(Ok(())) => (Completed, None),
            Ok(Err(e)) => (Failed, Some(format!("merge failed: {e:#}"))),
            Err(e) => (Failed, Some(format!("merge failed: {e}"))),
        }
    }

    /// Claim the first job in queue order (→ running) as the active one.
    fn claim_next(&self) -> anyhow::Result<Option<(String, CancellationToken)>> {
        let mut active = self.active();
        let Some(id) = self.db.queue()?.into_iter().next() else {
            return Ok(None);
        };
        let job = self.db.get_job(&id)?.context("job vanished")?;
        self.db.set_job_status(&job.id, Running, None, None)?;
        let token = CancellationToken::new();
        *active = Some(Active {
            id: job.id.clone(),
            token: token.clone(),
            current: None,
            started: Instant::now(),
            audio_ms: 0,
            recent: VecDeque::new(),
        });
        Ok(Some((job.id, token)))
    }

    pub(super) async fn worker(self: Arc<Self>) {
        loop {
            match self.claim_next() {
                Ok(Some((id, token))) => {
                    self.emit(&id);
                    self.emit_queue();
                    let run = AssertUnwindSafe(self.run_job(&id, &token))
                        .catch_unwind()
                        .await;
                    let err = match run {
                        Ok(r) => r.err().map(|e| format!("{e:#}")),
                        Err(_) => Some("internal error (panic) while converting".to_string()),
                    };
                    if let Some(e) = err {
                        tracing::error!("job {id} failed: {e}");
                        // Else the interrupted chunk shows as `processing` on a failed job.
                        if let Err(e) = self.db.reset_processing(&id) {
                            tracing::error!("job {id}: {e:#}");
                        }
                        self.set_status_live(&token, &id, Failed, Some(&e), None);
                    }
                    *self.active() = None;
                    self.emit(&id);
                }
                Ok(None) => self.wake.notified().await,
                Err(e) => {
                    tracing::error!("job worker: {e:#}");
                    sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }

    async fn run_job(&self, id: &str, token: &CancellationToken) -> anyhow::Result<()> {
        let mut first = true;
        loop {
            let t0 = Instant::now();
            // Re-read every chunk so PATCHed steps/speed/throttle apply live.
            let job = self.db.get_job(id)?.context("job vanished")?;
            let Some(chunk) = self.db.next_unfinished_chunk(id)? else {
                if self.set_status_live(token, id, Merging, None, None) {
                    let (status, err) = self.merge(id).await;
                    if self.set_status_live(token, id, status, err.as_deref(), None)
                        && status == Completed
                    {
                        drop_chunk_files(&self.db, &self.config, id).await;
                    }
                }
                return Ok(());
            };
            let job = if std::mem::take(&mut first) {
                job
            } else {
                // Rest between chunks only, not after the last one. Re-read every second, so a
                // PATCHed pause (e.g. 60 s → Turbo) and other settings apply to this chunk.
                let rest = Instant::now();
                loop {
                    let job = self.db.get_job(id)?.context("job vanished")?;
                    let left =
                        Duration::from_millis(job.throttle_ms).saturating_sub(rest.elapsed());
                    if left.is_zero() {
                        break job;
                    }
                    tokio::select! {
                        _ = token.cancelled() => return Ok(()),
                        _ = sleep(left.min(Duration::from_secs(1))) => {}
                    }
                }
            };
            if token.is_cancelled() {
                return Ok(());
            }
            let idx = chunk.chunk_idx;
            if let Some(a) = self.active().as_mut() {
                a.current = Some((idx, chunk.text.chars().take(80).collect()));
            }
            self.db.mark_chunk_processing(id, idx)?;
            self.emit(id);
            let (samples, synth_t0) = match self.synth_with_retries(&job, &chunk.text, token).await
            {
                Ok(r) => r,
                Err(Stop::Cancelled) => {
                    self.db.reset_processing(id)?;
                    return Ok(());
                }
                Err(Stop::Failed(msg)) => {
                    self.db.mark_chunk_failed(id, idx, &msg)?;
                    self.set_status_live(token, id, PausedError, Some(&msg), Some(idx));
                    return Ok(());
                }
            };

            let sr = self.scheduler.sample_rate();
            let path = chunk_path(&self.config, id, idx);
            let (kbps, pause) = (job.bitrate_kbps, chunk.pause_after_ms);
            let duration_ms = tokio::task::spawn_blocking(move || -> anyhow::Result<i64> {
                let mut samples = samples;
                samples.extend(audio::silence(pause, sr));
                let mp3 = audio::mp3_bytes(&samples, sr, kbps)?;
                if let Some(dir) = path.parent() {
                    fs::create_dir_all(dir)?;
                }
                // Duration of the encoded frames (incl. LAME padding), so chunk offsets sum
                // exactly to positions in the merged MP3 (used to hand live playback over).
                let ms = merge::mp3_duration_ms(&mp3) as i64;
                let tmp = path.with_extension("mp3.tmp");
                // fsync before the rename: the chunk is marked done right after.
                let mut f = fs::File::create(&tmp)?;
                std::io::Write::write_all(&mut f, &mp3)?;
                f.sync_all()?;
                fs::rename(&tmp, &path)?;
                Ok(ms)
            })
            .await??;
            let synth_ms = synth_t0.elapsed().as_millis() as i64;
            let wall_ms = t0.elapsed().as_millis() as i64; // t0 is before the pause
            if self
                .db
                .mark_chunk_done(id, idx, duration_ms, synth_ms, wall_ms)?
                && let Some(a) = self.active().as_mut()
            {
                a.audio_ms += duration_ms;
            }
            self.emit(id);

            // A document moved to the front takes over between chunks (never mid-chunk);
            // this one goes back to the queue and continues afterwards.
            if let Some(next) = self.db.queue()?.first()
                && self
                    .db
                    .get_job(next)?
                    .is_some_and(|n| n.priority > job.priority)
            {
                if self.set_status_live(token, id, Queued, None, None) {
                    tracing::info!("job {id} yields to prioritized job {next}");
                }
                return Ok(());
            }

            if let Some(a) = self.active().as_mut() {
                a.recent.push_back(t0.elapsed());
                if a.recent.len() > 10 {
                    a.recent.pop_front();
                }
            }
        }
    }

    /// Up to [`MAX_ATTEMPTS`] attempts (backoff between them); engine `NotReady` waits without
    /// counting. Returns the samples and when the successful attempt started.
    async fn synth_with_retries(
        &self,
        job: &Job,
        text: &str,
        token: &CancellationToken,
    ) -> Result<(Vec<f32>, Instant), Stop> {
        let limit = Duration::from_secs(self.config.chunk_timeout_secs);
        let mut failures = 0;
        loop {
            let req = SynthJob {
                chunks: vec![text.to_string()],
                lang: job.lang.clone(),
                voice: job.voice.clone(),
                steps: job.steps,
                speed: job.speed,
                silence_s: 0.0,
            };
            let started = Instant::now();
            let synth =
                self.scheduler
                    .synth_timed(Priority::Document, req, token.child_token(), limit);
            let res = tokio::select! {
                biased;
                _ = token.cancelled() => return Err(Stop::Cancelled),
                r = synth => r,
            };
            let (msg, wait) = match res {
                Ok(samples) => return Ok((samples, started)),
                Err(SynthError::NotReady) => (None, Duration::from_secs(2)),
                // The engine itself failed to load: not this chunk's fault, so don't count it
                // (the banner shows the engine error; a restart recovers the job).
                Err(SynthError::Backend(_))
                    if matches!(self.scheduler.status(), EngineStatus::Failed(_)) =>
                {
                    (None, Duration::from_secs(10))
                }
                Err(SynthError::Timeout) => {
                    let m = format!(
                        "chunk timed out after {} s (raise CHUNK_TIMEOUT_SECS on slow hardware)",
                        limit.as_secs()
                    );
                    (Some(m), Duration::ZERO)
                }
                Err(e) => (Some(e.to_string()), Duration::ZERO),
            };
            let wait = match msg {
                Some(msg) => {
                    failures += 1;
                    tracing::warn!(
                        "job {}: attempt {failures}/{MAX_ATTEMPTS} failed: {msg}",
                        job.id
                    );
                    if failures >= MAX_ATTEMPTS {
                        return Err(Stop::Failed(msg));
                    }
                    self.backoff[failures - 1]
                }
                None => wait,
            };
            tokio::select! {
                biased;
                _ = token.cancelled() => return Err(Stop::Cancelled),
                _ = sleep(wait) => {}
            }
        }
    }
}
