//! SQLite persistence.
//!
//! All methods are synchronous and hold the connection lock only for one statement/transaction.
//! Job counters (`total_chunks`, `done_chunks`, `total_duration_ms`, `total_synth_ms`,
//! `total_wall_ms`) are recomputed from `chunks`
//! inside every chunk-mutating transaction, so they never drift.
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde::Serialize;

mod chunks;
mod jobs;
#[cfg(test)]
mod tests;

/// Bump on any schema change (`PRAGMA user_version`).
const SCHEMA_VERSION: i64 = 2;
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS jobs (
    id                TEXT PRIMARY KEY,
    title             TEXT NOT NULL,
    author            TEXT,
    voice             TEXT NOT NULL,
    lang              TEXT NOT NULL,
    steps             INTEGER NOT NULL,
    speed             REAL NOT NULL,
    bitrate_kbps      INTEGER NOT NULL DEFAULT 96,
    throttle_ms       INTEGER NOT NULL,
    status            TEXT NOT NULL,
    total_chunks      INTEGER NOT NULL DEFAULT 0,
    done_chunks       INTEGER NOT NULL DEFAULT 0,
    total_duration_ms INTEGER NOT NULL DEFAULT 0,
    error_message     TEXT,
    error_chunk_idx   INTEGER,
    output_mp3_path   TEXT,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL,
    priority          INTEGER NOT NULL DEFAULT 0,
    total_synth_ms    INTEGER NOT NULL DEFAULT 0,
    total_wall_ms     INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS jobs_status ON jobs(status);
CREATE TABLE IF NOT EXISTS chapters (
    job_id          TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    chapter_idx     INTEGER NOT NULL,
    title           TEXT NOT NULL,
    start_chunk_idx INTEGER NOT NULL,
    end_chunk_idx   INTEGER NOT NULL,
    start_ms        INTEGER,
    end_ms          INTEGER,
    PRIMARY KEY (job_id, chapter_idx)
);
CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS chunks (
    job_id         TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    chunk_idx      INTEGER NOT NULL,
    chapter_idx    INTEGER NOT NULL,
    text           TEXT NOT NULL,
    pause_after_ms INTEGER NOT NULL,
    status         TEXT NOT NULL,
    duration_ms    INTEGER,
    error          TEXT,
    synth_ms       INTEGER,
    wall_ms        INTEGER,
    PRIMARY KEY (job_id, chunk_idx)
);
CREATE INDEX IF NOT EXISTS chunks_status ON chunks(job_id, status);
";

macro_rules! str_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize, utoipa::ToSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $s),+ }
            }
        }

        impl FromStr for $name {
            type Err = anyhow::Error;
            fn from_str(s: &str) -> Result<Self> {
                match s {
                    $($s => Ok(Self::$variant),)+
                    _ => Err(anyhow!(concat!("invalid ", stringify!($name), ": {}"), s)),
                }
            }
        }

        impl ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                Ok(self.as_str().into())
            }
        }

        impl FromSql for $name {
            fn column_result(v: ValueRef<'_>) -> FromSqlResult<Self> {
                v.as_str()?.parse().map_err(|e: anyhow::Error| FromSqlError::Other(e.into()))
            }
        }
    };
}

str_enum!(
    /// `paused_error`: a chunk failed 3 times; edit or skip it (`error_chunk_idx`), or resume to
    /// retry. `merging`: building the MP3. `completed` may be partial (see `finish-partial`).
    JobStatus {
    Queued => "queued",
    Running => "running",
    Paused => "paused",
    PausedError => "paused_error",
    Merging => "merging",
    Completed => "completed",
    Cancelled => "cancelled",
    Failed => "failed",
});

str_enum!(ChunkStatus {
    Pending => "pending",
    Processing => "processing",
    Done => "done",
    Skipped => "skipped",
    Failed => "failed",
});

/// Parameters for [`Db::create_job`].
#[derive(Debug, Clone)]
pub struct NewJob {
    pub title: String,
    pub author: Option<String>,
    pub voice: String,
    pub lang: String,
    pub steps: u32,
    pub speed: f32,
    pub bitrate_kbps: u32,
    pub throttle_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Job {
    pub id: String,
    pub title: String,
    pub author: Option<String>,
    pub voice: String,
    pub lang: String,
    pub steps: u32,
    pub speed: f32,
    pub bitrate_kbps: u32,
    pub throttle_ms: u64,
    pub status: JobStatus,
    pub total_chunks: i64,
    pub done_chunks: i64,
    /// Sum of `duration_ms` of done chunks (incl. their trailing pauses).
    pub total_duration_ms: i64,
    pub error_message: Option<String>,
    pub error_chunk_idx: Option<i64>,
    /// File name of the merged MP3 in the output folder.
    pub output_mp3_path: Option<String>,
    /// Unix seconds.
    pub created_at: i64,
    pub updated_at: i64,
    /// Queue order: higher first, then oldest first (see `queue`).
    pub priority: i64,
    /// Sum of the done chunks' conversion time (synthesis + encoding, no pauses between parts);
    /// 0 if a done chunk has no timing (finished before the v2 upgrade).
    pub total_synth_ms: i64,
    /// Sum of the done chunks' elapsed time, incl. the pause before each one; 0 like above.
    pub total_wall_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[schema(as = Chapter)]
pub struct ChapterRow {
    pub job_id: String,
    /// Dense 0.. index over the job's non-empty chapters (also stored in `chunks.chapter_idx`).
    pub chapter_idx: i64,
    #[schema(example = "Chapter 1")]
    pub title: String,
    pub start_chunk_idx: i64,
    /// Inclusive.
    pub end_chunk_idx: i64,
    /// Offset in the merged MP3; filled after merging (`Db::set_chapter_marks`).
    pub start_ms: Option<i64>,
    /// Offset in the merged MP3; filled after merging.
    pub end_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[schema(as = Chunk)]
pub struct ChunkRow {
    pub job_id: String,
    /// 0-based, across the whole document.
    pub chunk_idx: i64,
    /// Matches `chapters[].chapter_idx` of the job.
    pub chapter_idx: i64,
    #[schema(example = "Water leak detected in the kitchen.")]
    pub text: String,
    /// Silence appended after this chunk: 300 within a paragraph, 700 at a paragraph end, 1400 at
    /// a chapter end.
    pub pause_after_ms: u32,
    pub status: ChunkStatus,
    /// Exact length of the chunk's encoded MP3, incl. its trailing pause; `null` until done. The
    /// sum of the earlier done chunks' durations is this chunk's start offset in the merged MP3.
    pub duration_ms: Option<i64>,
    /// Last error of this chunk.
    pub error: Option<String>,
}

const JOB_COLS: &str = "id, title, author, voice, lang, steps, speed, bitrate_kbps, throttle_ms, \
    status, total_chunks, done_chunks, total_duration_ms, error_message, error_chunk_idx, \
    output_mp3_path, created_at, updated_at, priority, total_synth_ms, total_wall_ms";
const QUEUE_SQL: &str =
    "SELECT id FROM jobs WHERE status = 'queued' ORDER BY priority DESC, created_at, rowid";
const CHAPTER_COLS: &str =
    "job_id, chapter_idx, title, start_chunk_idx, end_chunk_idx, start_ms, end_ms";
const CHUNK_COLS: &str =
    "job_id, chunk_idx, chapter_idx, text, pause_after_ms, status, duration_ms, error";

fn job_from_row(r: &Row) -> rusqlite::Result<Job> {
    Ok(Job {
        id: r.get(0)?,
        title: r.get(1)?,
        author: r.get(2)?,
        voice: r.get(3)?,
        lang: r.get(4)?,
        steps: r.get(5)?,
        speed: r.get(6)?,
        bitrate_kbps: r.get(7)?,
        throttle_ms: r.get::<_, i64>(8)? as u64, // rusqlite has no u64 ToSql/FromSql
        status: r.get(9)?,
        total_chunks: r.get(10)?,
        done_chunks: r.get(11)?,
        total_duration_ms: r.get(12)?,
        error_message: r.get(13)?,
        error_chunk_idx: r.get(14)?,
        output_mp3_path: r.get(15)?,
        created_at: r.get(16)?,
        updated_at: r.get(17)?,
        priority: r.get(18)?,
        total_synth_ms: r.get(19)?,
        total_wall_ms: r.get(20)?,
    })
}

fn chapter_from_row(r: &Row) -> rusqlite::Result<ChapterRow> {
    Ok(ChapterRow {
        job_id: r.get(0)?,
        chapter_idx: r.get(1)?,
        title: r.get(2)?,
        start_chunk_idx: r.get(3)?,
        end_chunk_idx: r.get(4)?,
        start_ms: r.get(5)?,
        end_ms: r.get(6)?,
    })
}

fn chunk_from_row(r: &Row) -> rusqlite::Result<ChunkRow> {
    Ok(ChunkRow {
        job_id: r.get(0)?,
        chunk_idx: r.get(1)?,
        chapter_idx: r.get(2)?,
        text: r.get(3)?,
        pause_after_ms: r.get(4)?,
        status: r.get(5)?,
        duration_ms: r.get(6)?,
        error: r.get(7)?,
    })
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Recompute the job's chunk counters from `chunks` and bump `updated_at`.
fn refresh_counters(tx: &Transaction, job_id: &str) -> Result<()> {
    tx.execute(
        "UPDATE jobs SET
            total_chunks = (SELECT COUNT(*) FROM chunks WHERE job_id = ?1),
            done_chunks = (SELECT COUNT(*) FROM chunks WHERE job_id = ?1 AND status = 'done'),
            total_duration_ms = (SELECT COALESCE(SUM(duration_ms), 0) FROM chunks
                                 WHERE job_id = ?1 AND status = 'done'),
            -- 0 while a done chunk predates timing (v1 upgrade), so no skewed speed is shown.
            total_synth_ms = (SELECT IIF(COUNT(synth_ms) = COUNT(*), COALESCE(SUM(synth_ms), 0), 0)
                              FROM chunks WHERE job_id = ?1 AND status = 'done'),
            total_wall_ms = (SELECT IIF(COUNT(wall_ms) = COUNT(*), COALESCE(SUM(wall_ms), 0), 0)
                             FROM chunks WHERE job_id = ?1 AND status = 'done'),
            updated_at = ?2
         WHERE id = ?1",
        params![job_id, now()],
    )?;
    Ok(())
}

#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

impl Db {
    /// Open (or create) the database file, creating its parent directory.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        let mode =
            conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            // Typically a network share (NFS/SMB): SQLite locking is unreliable there.
            tracing::warn!(
                "{}: journal mode is {mode}, not WAL; keep DATA_DIR on a local disk",
                path.display()
            );
        }
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        // Only additive migrations; a database from a newer schema version is refused, not misread.
        // One write-locked transaction: a crash mid-migration must not leave added columns under
        // the old version, and a second process opening the file meanwhile waits, then sees v2.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version == 1 {
            tx.execute_batch(
                "ALTER TABLE jobs ADD COLUMN total_synth_ms INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE jobs ADD COLUMN total_wall_ms INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE chunks ADD COLUMN synth_ms INTEGER;
                 ALTER TABLE chunks ADD COLUMN wall_ms INTEGER;",
            )?;
        } else if version != 0 && version != SCHEMA_VERSION {
            bail!(
                "database schema v{version} is not supported (this build uses v{SCHEMA_VERSION}); \
                 move studio.db away to start fresh"
            );
        }
        tx.execute_batch(SCHEMA)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
        Ok(Self(Arc::new(Mutex::new(conn))))
    }

    fn conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.0.lock().map_err(|_| anyhow!("db mutex poisoned"))
    }

    /// A persisted Studio setting (`settings` table), `None` if never set.
    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn()?
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn()?.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }
}
