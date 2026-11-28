//! Job rows: create, read, status and settings updates, queue order, crash recovery.
use anyhow::{Result, bail};
use rusqlite::types::ToSql;
use rusqlite::{OptionalExtension, params};

use super::{Db, JOB_COLS, Job, JobStatus, NewJob, QUEUE_SQL, job_from_row, now, refresh_counters};
use crate::chunker::BookChunk;

impl Db {
    /// Insert a job with its chapters and chunks (status `queued`).
    /// `chunks[i].chapter_idx` indexes `chapter_titles`; chapters without chunks are dropped and
    /// the remaining ones renumbered densely (chunks' `chapter_idx` is remapped accordingly).
    /// Chunks must be grouped by chapter in book order (as `chunk_book` produces them).
    pub fn create_job(
        &self,
        new: &NewJob,
        chapter_titles: &[String],
        chunks: &[BookChunk],
    ) -> Result<Job> {
        let id = uuid::Uuid::new_v4().to_string();
        let ts = now();
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO jobs (id, title, author, voice, lang, steps, speed, bitrate_kbps,
                throttle_ms, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
            params![
                id,
                new.title,
                new.author,
                new.voice,
                new.lang,
                new.steps,
                new.speed,
                new.bitrate_kbps,
                new.throttle_ms as i64,
                JobStatus::Queued,
                ts
            ],
        )?;
        // (book chapter idx, dense idx, start chunk, end chunk)
        let mut chapters: Vec<(usize, i64, i64, i64)> = Vec::new();
        {
            let mut ins = tx.prepare(
                "INSERT INTO chunks (job_id, chunk_idx, chapter_idx, text, pause_after_ms, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'pending')",
            )?;
            for (i, c) in chunks.iter().enumerate() {
                let i = i as i64;
                match chapters.last_mut() {
                    Some(ch) if ch.0 == c.chapter_idx => ch.3 = i,
                    _ => chapters.push((c.chapter_idx, chapters.len() as i64, i, i)),
                }
                let dense = chapters.len() as i64 - 1;
                ins.execute(params![id, i, dense, c.text, c.pause_after_ms])?;
            }
            let mut ins = tx.prepare(
                "INSERT INTO chapters (job_id, chapter_idx, title, start_chunk_idx, end_chunk_idx)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for (book_idx, dense, start, end) in &chapters {
                let title = chapter_titles
                    .get(*book_idx)
                    .cloned()
                    .unwrap_or_else(|| format!("Chapter {}", dense + 1));
                ins.execute(params![id, dense, title, start, end])?;
            }
        }
        refresh_counters(&tx, &id)?;
        let job = tx.query_row(
            &format!("SELECT {JOB_COLS} FROM jobs WHERE id = ?1"),
            [&id],
            job_from_row,
        )?;
        tx.commit()?;
        Ok(job)
    }

    pub fn get_job(&self, id: &str) -> Result<Option<Job>> {
        let sql = format!("SELECT {JOB_COLS} FROM jobs WHERE id = ?1");
        Ok(self
            .conn()?
            .query_row(&sql, [id], job_from_row)
            .optional()?)
    }

    /// Newest first.
    pub fn list_jobs(&self) -> Result<Vec<Job>> {
        let sql = format!("SELECT {JOB_COLS} FROM jobs ORDER BY created_at DESC, rowid DESC");
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], job_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Run a single job UPDATE (`?1` = id, `?2` = updated_at); errors if the job doesn't exist.
    fn update_job(&self, id: &str, set: &str, extra: &[&dyn ToSql]) -> Result<()> {
        let sql = format!("UPDATE jobs SET updated_at = ?2, {set} WHERE id = ?1");
        let ts = now();
        let mut p: Vec<&dyn ToSql> = vec![&id, &ts];
        p.extend_from_slice(extra);
        if self.conn()?.execute(&sql, p.as_slice())? == 0 {
            bail!("job {id} not found");
        }
        Ok(())
    }

    /// Set status and the error fields (pass `None` to clear them).
    pub fn set_job_status(
        &self,
        id: &str,
        status: JobStatus,
        error_message: Option<&str>,
        error_chunk_idx: Option<i64>,
    ) -> Result<()> {
        self.update_job(
            id,
            "status = ?3, error_message = ?4, error_chunk_idx = ?5",
            &[&status, &error_message, &error_chunk_idx],
        )
    }

    /// Update any subset of the live-adjustable settings (`None` = keep).
    pub fn update_job_settings(
        &self,
        id: &str,
        throttle_ms: Option<u64>,
        steps: Option<u32>,
        speed: Option<f32>,
    ) -> Result<()> {
        self.update_job(
            id,
            "throttle_ms = COALESCE(?3, throttle_ms), steps = COALESCE(?4, steps),
             speed = COALESCE(?5, speed)",
            &[&throttle_ms.map(|t| t as i64), &steps, &speed],
        )
    }

    pub fn set_job_output(&self, id: &str, path: Option<&str>) -> Result<()> {
        self.update_job(id, "output_mp3_path = ?3", &[&path])
    }

    /// Crash recovery: `processing` chunks → `pending`; `running`/`merging` jobs →
    /// `queued` if `auto_resume`, else `paused`. A job interrupted while saving a partial MP3
    /// (`merging` with chunks left) is always `paused`: the user asked to stop, not to convert.
    pub fn recover_on_startup(&self, auto_resume: bool) -> Result<()> {
        let target = if auto_resume {
            JobStatus::Queued
        } else {
            JobStatus::Paused
        };
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE chunks SET status = 'pending' WHERE status = 'processing'",
            [],
        )?;
        tx.execute(
            "UPDATE jobs SET updated_at = ?2, status = CASE
                WHEN status = 'merging' AND EXISTS (SELECT 1 FROM chunks c WHERE c.job_id = jobs.id
                     AND c.status NOT IN ('done', 'skipped')) THEN 'paused'
                ELSE ?1 END
             WHERE status IN ('running', 'merging')",
            params![target, now()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Ids of `queued` jobs in the order the worker takes them.
    pub fn queue(&self) -> Result<Vec<String>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(QUEUE_SQL)?;
        let ids = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    /// Give the job a priority above every other job, so it is taken next.
    pub fn move_to_front(&self, id: &str) -> Result<()> {
        let n = self.conn()?.execute(
            "UPDATE jobs SET priority = (SELECT COALESCE(MAX(priority), 0) + 1 FROM jobs), \
             updated_at = ?2 WHERE id = ?1",
            params![id, now()],
        )?;
        if n == 0 {
            bail!("job {id} not found");
        }
        Ok(())
    }

    /// Some job that may still convert reads with this voice: not cancelled, and not completed
    /// unless partially saved (unfinished chunks can be resumed).
    pub fn voice_in_use(&self, voice: &str) -> Result<bool> {
        Ok(self.conn()?.query_row(
            "SELECT EXISTS (SELECT 1 FROM jobs j WHERE voice = ?1 AND status != 'cancelled'
             AND (status != 'completed' OR EXISTS (SELECT 1 FROM chunks c WHERE c.job_id = j.id
                  AND c.status NOT IN ('done', 'skipped'))))",
            [voice],
            |r| r.get(0),
        )?)
    }

    /// Delete the job and (via cascade) its chapters and chunks. Missing id is not an error.
    pub fn delete_job(&self, id: &str) -> Result<()> {
        self.conn()?
            .execute("DELETE FROM jobs WHERE id = ?1", [id])?;
        Ok(())
    }
}
