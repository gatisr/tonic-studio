//! Chapter and chunk rows: reads, chunk status changes, merge marks.
use anyhow::{Result, bail};
use rusqlite::types::ToSql;
use rusqlite::{OptionalExtension, params};

use super::{
    CHAPTER_COLS, CHUNK_COLS, ChapterRow, ChunkRow, Db, chapter_from_row, chunk_from_row,
    refresh_counters,
};

impl Db {
    pub fn chapters(&self, job_id: &str) -> Result<Vec<ChapterRow>> {
        let sql =
            format!("SELECT {CHAPTER_COLS} FROM chapters WHERE job_id = ?1 ORDER BY chapter_idx");
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([job_id], chapter_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn chunk(&self, job_id: &str, idx: i64) -> Result<Option<ChunkRow>> {
        let sql = format!("SELECT {CHUNK_COLS} FROM chunks WHERE job_id = ?1 AND chunk_idx = ?2");
        Ok(self
            .conn()?
            .query_row(&sql, params![job_id, idx], chunk_from_row)
            .optional()?)
    }

    pub fn chunks(&self, job_id: &str) -> Result<Vec<ChunkRow>> {
        let sql = format!("SELECT {CHUNK_COLS} FROM chunks WHERE job_id = ?1 ORDER BY chunk_idx");
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([job_id], chunk_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Store merged-MP3 offsets: `(chapter_idx, start_ms, end_ms)`.
    pub fn set_chapter_marks(&self, job_id: &str, marks: &[(i64, i64, i64)]) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        // Clear first: a chapter left out of this merge (all chunks skipped) keeps no stale marks.
        tx.execute(
            "UPDATE chapters SET start_ms = NULL, end_ms = NULL WHERE job_id = ?1",
            [job_id],
        )?;
        {
            let mut stmt = tx.prepare(
                "UPDATE chapters SET start_ms = ?3, end_ms = ?4 WHERE job_id = ?1 AND chapter_idx = ?2",
            )?;
            for (idx, start, end) in marks {
                stmt.execute(params![job_id, idx, start, end])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Lowest-index chunk whose status is not `done`/`skipped` (pending, processing or failed).
    pub fn next_unfinished_chunk(&self, job_id: &str) -> Result<Option<ChunkRow>> {
        let sql = format!(
            "SELECT {CHUNK_COLS} FROM chunks WHERE job_id = ?1
             AND status NOT IN ('done', 'skipped') ORDER BY chunk_idx LIMIT 1"
        );
        Ok(self
            .conn()?
            .query_row(&sql, [job_id], chunk_from_row)
            .optional()?)
    }

    /// Run a single chunk UPDATE (`?1` = job_id, `?2` = chunk_idx) and refresh job counters in
    /// the same transaction; errors if the chunk doesn't exist.
    fn update_chunk(&self, job_id: &str, idx: i64, set: &str, extra: &[&dyn ToSql]) -> Result<()> {
        let sql = format!("UPDATE chunks SET {set} WHERE job_id = ?1 AND chunk_idx = ?2");
        let mut p: Vec<&dyn ToSql> = vec![&job_id, &idx];
        p.extend_from_slice(extra);
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        if tx.execute(&sql, p.as_slice())? == 0 {
            bail!("chunk {job_id}/{idx} not found");
        }
        refresh_counters(&tx, job_id)?;
        tx.commit()?;
        Ok(())
    }

    /// Set a chunk's status without touching the counters (`processing` ↔ `pending` never
    /// changes them, so no per-chunk recount of the whole job).
    fn set_chunk_status(&self, job_id: &str, idx: i64, status: &str) -> Result<()> {
        self.conn()?.execute(
            "UPDATE chunks SET status = ?3 WHERE job_id = ?1 AND chunk_idx = ?2",
            params![job_id, idx, status],
        )?;
        Ok(())
    }

    pub fn mark_chunk_processing(&self, job_id: &str, idx: i64) -> Result<()> {
        self.set_chunk_status(job_id, idx, "processing")
    }

    /// The job's `processing` chunk (cancelled or interrupted by an error) goes back to `pending`.
    pub fn reset_processing(&self, job_id: &str) -> Result<()> {
        self.conn()?.execute(
            "UPDATE chunks SET status = 'pending' WHERE job_id = ?1 AND status = 'processing'",
            params![job_id],
        )?;
        Ok(())
    }

    /// `duration_ms` = encoded audio length incl. the trailing pause; `synth_ms` = time spent
    /// converting it; `wall_ms` = `synth_ms` plus the pause before the chunk. Only a chunk still
    /// `processing`: one edited meanwhile (pending again) keeps its new text and is redone.
    pub fn mark_chunk_done(
        &self,
        job_id: &str,
        idx: i64,
        duration_ms: i64,
        synth_ms: i64,
        wall_ms: i64,
    ) -> Result<bool> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let n = tx.execute(
            "UPDATE chunks SET status = 'done', duration_ms = ?3, synth_ms = ?4, wall_ms = ?5, error = NULL
             WHERE job_id = ?1 AND chunk_idx = ?2 AND status = 'processing'",
            params![job_id, idx, duration_ms, synth_ms, wall_ms],
        )?;
        refresh_counters(&tx, job_id)?;
        tx.commit()?;
        Ok(n == 1)
    }

    pub fn mark_chunk_failed(&self, job_id: &str, idx: i64, error: &str) -> Result<()> {
        self.update_chunk(job_id, idx, "status = 'failed', error = ?3", &[&error])
    }

    pub fn mark_chunk_skipped(&self, job_id: &str, idx: i64) -> Result<()> {
        self.update_chunk(job_id, idx, "status = 'skipped', duration_ms = NULL", &[])
    }

    /// Replace the text and reset the chunk to `pending` (no error, no duration).
    pub fn edit_chunk_text(&self, job_id: &str, idx: i64, text: &str) -> Result<()> {
        self.update_chunk(
            job_id,
            idx,
            "text = ?3, status = 'pending', error = NULL, duration_ms = NULL",
            &[&text],
        )
    }

    /// `(chapter_idx, chunk_idx)` of `done` chunks in order — the merge input.
    pub fn done_chunk_files_order(&self, job_id: &str) -> Result<Vec<(i64, i64)>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT chapter_idx, chunk_idx FROM chunks WHERE job_id = ?1 AND status = 'done'
             ORDER BY chunk_idx",
        )?;
        let rows = stmt.query_map([job_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
