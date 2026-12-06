//! Shared-state internals: the active job, views and events, guarded status changes.
use std::fs;
use std::sync::{MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use super::{Active, JobError, JobEvent, JobManager, JobView, RESUMABLE, not_allowed};
use crate::db::{Db, Job, JobStatus};
use JobStatus::*;

impl JobManager {
    pub(super) fn active(&self) -> MutexGuard<'_, Option<Active>> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn job(&self, id: &str) -> Result<Job, JobError> {
        self.db.get_job(id)?.ok_or(JobError::NotFound)
    }

    pub(super) fn view(&self, j: Job) -> anyhow::Result<JobView> {
        let chapters = self.db.chapters(&j.id)?;
        let error_chunk_text = match j.error_chunk_idx {
            Some(i) => self.db.chunk(&j.id, i)?.map(|c| c.text),
            None => None,
        };
        let (speed_factor, eta_secs, current) = match self.active().as_ref() {
            Some(a) if a.id == j.id => {
                let secs = a.started.elapsed().as_secs_f64();
                let sf = (a.audio_ms > 0).then(|| a.audio_ms as f64 / 1000.0 / secs);
                let avg = a.recent.iter().sum::<Duration>().as_secs_f64() / a.recent.len() as f64;
                let remaining = (j.total_chunks - j.done_chunks).max(0) as f64;
                let eta = (!a.recent.is_empty()).then(|| (avg * remaining).round() as u64);
                (sf, eta, a.current.clone())
            }
            _ => (None, None, None),
        };
        let can_continue = j.status == Completed && self.db.next_unfinished_chunk(&j.id)?.is_some();
        // A finished document is 100% even when some chunks were skipped.
        let percent = if j.status == Completed && !can_continue {
            100.0
        } else if j.total_chunks > 0 {
            (j.done_chunks as f64 * 1000.0 / j.total_chunks as f64).round() / 10.0
        } else {
            0.0
        };
        let output_meta = self.output_of(&j).and_then(|p| {
            let meta = fs::metadata(&p).ok()?;
            Some((p.file_name()?.to_string_lossy().into_owned(), meta.len()))
        });
        let queue_position = match j.status {
            Queued => self
                .db
                .queue()?
                .iter()
                .position(|q| *q == j.id)
                .map(|p| p + 1),
            _ => None,
        };
        Ok(JobView {
            queue_position,
            priority: j.priority,
            can_continue,
            has_output: output_meta.is_some(),
            output_file: output_meta.as_ref().map(|(n, _)| n.clone()),
            output_bytes: output_meta.map(|(_, b)| b),
            id: j.id,
            title: j.title,
            author: j.author,
            voice: j.voice,
            lang: j.lang,
            steps: j.steps,
            speed: j.speed,
            bitrate_kbps: j.bitrate_kbps,
            throttle_ms: j.throttle_ms,
            status: j.status,
            total_chunks: j.total_chunks,
            done_chunks: j.done_chunks,
            percent,
            total_duration_ms: j.total_duration_ms,
            total_synth_ms: j.total_synth_ms,
            total_wall_ms: j.total_wall_ms,
            speed_factor,
            eta_secs,
            current_chunk_idx: current.as_ref().map(|c| c.0),
            current_snippet: current.map(|c| c.1),
            error_message: j.error_message,
            error_chunk_idx: j.error_chunk_idx,
            error_chunk_text,
            chapters,
            created_at: j.created_at,
            updated_at: j.updated_at,
        })
    }

    pub(super) fn emit(&self, id: &str) {
        let _order = self
            .emit_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Ok(Some(job)) = self.db.get_job(id)
            && let Ok(v) = self.view(job)
        {
            let _ = self.events.send(JobEvent::Job(Box::new(v)));
        }
    }

    /// Re-send every queued job (their `queue_position` shifts when the queue changes).
    pub(super) fn emit_queue(&self) {
        for id in self.db.queue().unwrap_or_default() {
            self.emit(&id);
        }
    }

    /// Atomically (w.r.t. the worker) move a job from one of `allowed` to `target`, clearing the
    /// error, and cancel the worker if it is on this job.
    pub(super) fn transition(
        &self,
        id: &str,
        allowed: &[JobStatus],
        target: JobStatus,
    ) -> Result<Job, JobError> {
        let job = {
            let active = self.active();
            let job = self.job(id)?;
            if !allowed.contains(&job.status) {
                return Err(not_allowed(job.status));
            }
            self.db.set_job_status(id, target, None, None)?;
            if let Some(a) = active.as_ref().filter(|a| a.id == id) {
                a.token.cancel();
            }
            job
        };
        self.emit(id);
        self.emit_queue();
        Ok(job)
    }

    /// Wait until the worker has let go of `id` (it reacts to cancellation within ms, except
    /// while encoding a chunk or merging, which are bounded but not interruptible).
    pub(super) async fn wait_released(&self, id: &str) {
        let t0 = Instant::now();
        let mut warned = false;
        while self.active().as_ref().is_some_and(|a| a.id == id) {
            if !warned && t0.elapsed() > Duration::from_secs(10) {
                tracing::warn!("job {id}: still waiting for the worker to stop");
                warned = true;
            }
            sleep(Duration::from_millis(10)).await;
        }
    }

    /// Apply `change` to a chunk of a paused job. Under `active`, so a concurrent resume can't
    /// hand the chunk to the worker between the check and the write.
    pub(super) fn change_chunk(
        &self,
        id: &str,
        idx: i64,
        change: impl FnOnce(&Db) -> anyhow::Result<()>,
    ) -> Result<(), JobError> {
        let active = self.active();
        let held = active.as_ref().is_some_and(|a| a.id == id);
        if held || !RESUMABLE.contains(&self.job(id)?.status) {
            return Err(JobError::Invalid(
                "pause the job before changing chunks".into(),
            ));
        }
        self.db.chunk(id, idx)?.ok_or(JobError::NotFound)?;
        Ok(change(&self.db)?)
    }

    /// Worker-side status write: skipped if the job was paused/cancelled meanwhile.
    pub(super) fn set_status_live(
        &self,
        token: &CancellationToken,
        id: &str,
        status: JobStatus,
        err: Option<&str>,
        err_idx: Option<i64>,
    ) -> bool {
        let written = {
            let _guard = self.active();
            !token.is_cancelled()
                && self
                    .db
                    .set_job_status(id, status, err, err_idx)
                    .inspect_err(|e| tracing::error!("job {id}: {e:#}"))
                    .is_ok()
        };
        if written {
            self.emit(id);
        }
        written
    }
}
