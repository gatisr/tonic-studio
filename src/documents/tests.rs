use super::*;
use crate::db::ChunkStatus;
use crate::engine_spec::VoiceKind;
use crate::input::Chapter;
use crate::merge;
use crate::mock::{MockBackend, mock_spec, mock_styles};
use crate::scheduler::EngineStatus;
use std::sync::atomic::Ordering;
use tokio::time::sleep;

type Log = Arc<Mutex<Vec<String>>>;

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn setup(db: Db, step_ms: u64, keep: bool) -> (Arc<JobManager>, Log, TempDir) {
    let dir = std::env::temp_dir().join(format!("sts-ab-{}", uuid::Uuid::new_v4()));
    let config = Config {
        data_dir: dir.join("data"),
        output_dir: dir.join("output"),
        chunk_timeout_secs: 10,
        keep_chunk_files: keep,
        auto_resume_jobs: false,
        ..Config::from_env()
    };
    let (backend, log) = MockBackend::new(Duration::from_millis(step_ms));
    let styles = mock_styles();
    let scheduler =
        crate::mock::spawn_once(Arc::new(mock_spec(VoiceKind::Styles)), styles, move || {
            Ok(Box::new(backend) as _)
        });
    while scheduler.status() == EngineStatus::Loading {
        sleep(Duration::from_millis(2)).await;
    }
    let engines = crate::engines::Engines::new(vec![scheduler]).unwrap();
    let mut m = JobManager::new(db, engines, Arc::new(config));
    Arc::get_mut(&mut m).unwrap().backoff = [Duration::from_millis(1); MAX_ATTEMPTS - 1];
    m.start().unwrap();
    (m, log, TempDir(dir))
}

/// One chapter per slice; one chunk per paragraph.
fn book(chapters: &[&[&str]]) -> Book {
    Book {
        title: "Test Book".into(),
        author: None,
        lang: None,
        chapters: chapters
            .iter()
            .enumerate()
            .map(|(i, paras)| Chapter {
                title: format!("Chapter {}", i + 1),
                text: paras.join("\n\n"),
            })
            .collect(),
    }
}

fn opts() -> JobOptions {
    JobOptions {
        voice: "M1".into(),
        lang: "en".into(),
        steps: 4,
        speed: 1.0,
        bitrate_kbps: 64,
        throttle_ms: 0,
    }
}

async fn wait_for(m: &JobManager, id: &str, f: impl Fn(&JobView) -> bool) -> JobView {
    for _ in 0..500 {
        let v = m.get(id).unwrap();
        if f(&v) {
            return v;
        }
        sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out; job = {:?}", m.get(id).unwrap());
}

const SIX: &[&str] = &[
    "One a.", "Two b.", "Three c.", "Four d.", "Five e.", "Six f.",
];

/// Slow job paused after at least one chunk is done.
async fn paused_midway(m: &JobManager) -> String {
    let id = m.create(book(&[SIX]), opts()).unwrap().id;
    wait_for(m, &id, |v| v.done_chunks >= 1).await;
    let v = m.pause(&id).await.unwrap();
    assert_eq!(v.status, Paused);
    assert!(v.done_chunks < v.total_chunks);
    id
}

#[tokio::test]
async fn move_to_front_preempts_between_chunks() {
    let (m, _, _dir) = setup(Db::open_in_memory().unwrap(), 15, false).await;
    let long = m.create(book(&[SIX, SIX]), opts()).unwrap().id;
    wait_for(&m, &long, |v| v.status == Running && v.done_chunks >= 1).await;
    let short = m.create(book(&[&["Urgent."]]), opts()).unwrap();
    assert_eq!(
        short.queue_position,
        Some(1),
        "waiting is visible, not silent"
    );

    let mut rx = m.subscribe();
    m.move_to_front(&short.id).unwrap();
    wait_for(&m, &short.id, |v| v.status == Completed).await;
    let l = m.get(&long).unwrap();
    assert!(l.done_chunks < l.total_chunks, "short one finished first");
    let mut long_requeued = false;
    while let Ok(e) = rx.try_recv() {
        if let JobEvent::Job(v) = e {
            long_requeued |= v.id == long && v.status == Queued && v.queue_position == Some(1);
        }
    }
    assert!(long_requeued, "long job went back to the queue visibly");

    let l = wait_for(&m, &long, |v| v.status == Completed).await;
    assert_eq!(l.done_chunks, l.total_chunks);
    assert!(
        m.move_to_front(&long).is_err(),
        "finished jobs can't be moved"
    );
}

#[tokio::test]
async fn shorter_pause_applies_while_resting() {
    let (m, _, _dir) = setup(Db::open_in_memory().unwrap(), 0, false).await;
    let slow = JobOptions {
        throttle_ms: 60_000,
        ..opts()
    };
    let v = m.create(book(&[SIX, SIX]), slow).unwrap();
    assert!(v.total_chunks >= 2, "needs a rest between chunks");
    let id = v.id;
    wait_for(&m, &id, |v| v.done_chunks >= 1).await;
    let turbo = JobSettings {
        throttle_ms: Some(0),
        steps: None,
        speed: None,
    };
    m.update_settings(&id, turbo).unwrap();
    wait_for(&m, &id, |v| v.status == Completed).await; // not after the old 60 s
}

#[tokio::test]
async fn full_job_completes_with_chapters() {
    let (m, _, _dir) = setup(Db::open_in_memory().unwrap(), 0, false).await;
    let mut rx = m.subscribe();
    let mut b = book(&[&["Hello there.", "Second para."], &["Chapter two text."]]);
    b.title = "My Book".into();
    let v = m.create(b, opts()).unwrap();
    assert_eq!((v.title.as_str(), v.total_chunks), ("My Book", 3));
    wait_for(&m, &v.id, |v| v.status == Completed).await;
    // The chunk files go after `completed` is stored, while the worker still holds the job.
    let v = wait_for(&m, &v.id, |_| m.converting().is_none()).await;
    assert!(v.has_output && v.done_chunks == 3 && v.percent == 100.0);
    assert_eq!(v.chapters[1].start_ms, v.chapters[0].end_ms);

    let out = m.output_path(&v.id).unwrap();
    let tag = id3::Tag::read_from_path(&out).unwrap();
    assert_eq!(tag.chapters().count(), 2);
    assert!(
        !m.config
            .data_dir
            .join("jobs")
            .join(&v.id)
            .join("chunks")
            .exists()
    );
    assert!(m.chunk_audio_path(&v.id, 0).is_err());
    let mut zip = Vec::new();
    m.write_chapters_zip(&v.id, &mut zip).unwrap();
    let zip = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
    assert_eq!(zip.len(), 2);

    let mut statuses = Vec::new();
    while let Ok(JobEvent::Job(j)) = rx.try_recv() {
        statuses.push(j.status);
    }
    assert!(statuses.contains(&Running) && statuses.contains(&Completed));

    let bad = JobOptions {
        voice: "nope".into(),
        ..opts()
    };
    assert!(matches!(
        m.create(book(&[SIX]), bad),
        Err(JobError::Invalid(_))
    ));
    assert!(matches!(
        m.create(book(&[&[" "]]), opts()),
        Err(JobError::Invalid(_))
    ));
}

#[tokio::test]
async fn pause_then_resume_completes() {
    let (m, _, _dir) = setup(Db::open_in_memory().unwrap(), 15, true).await;
    let id = paused_midway(&m).await;
    assert!(m.chunk_audio_path(&id, 0).unwrap().exists());
    let chunks = m.db.chunks(&id).unwrap();
    assert!(chunks.iter().all(|c| c.status != ChunkStatus::Processing));
    let v = m
        .resume(
            &id,
            JobSettings {
                throttle_ms: Some(0),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(v.status, Queued);
    let v = wait_for(&m, &id, |v| v.status == Completed).await;
    assert_eq!(v.done_chunks, 6);
}

#[tokio::test]
async fn skipping_every_chunk_fails_instead_of_an_empty_mp3() {
    let (m, _log, _dir) = setup(Db::open_in_memory().unwrap(), 0, false).await;
    let id = m.create(book(&[&["This FAIL chunk."]]), opts()).unwrap().id;
    wait_for(&m, &id, |v| v.status == PausedError).await;
    // Its voice is still needed: the Studio must not delete it.
    assert!(m.db.voice_in_use("M1").unwrap());
    m.skip_chunk(&id, 0).await.unwrap();
    let v = wait_for(&m, &id, |v| v.status == Failed).await;
    assert!(!v.has_output);
    assert!(v.error_message.unwrap().contains("every chunk was skipped"));
    assert!(
        m.db.voice_in_use("M1").unwrap(),
        "failed jobs can be resumed"
    );
    m.delete(&id, true).await.unwrap();
    assert!(!m.db.voice_in_use("M1").unwrap());
}

#[tokio::test]
async fn failing_chunk_then_edit_or_skip() {
    for edit in [true, false] {
        let (m, log, _dir) = setup(Db::open_in_memory().unwrap(), 0, false).await;
        let b = book(&[&["Good one.", "This FAIL chunk.", "Good three."]]);
        let id = m.create(b, opts()).unwrap().id;
        let v = wait_for(&m, &id, |v| v.status == PausedError).await;
        assert_eq!(v.error_chunk_idx, Some(1));
        assert_eq!(v.error_chunk_text.as_deref(), Some("This FAIL chunk."));
        let fails = log
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.contains("FAIL"))
            .count();
        assert_eq!(fails, 3);
        let v = if edit {
            m.edit_chunk(&id, 1, "Fixed chunk.".into()).await.unwrap()
        } else {
            m.skip_chunk(&id, 1).await.unwrap()
        };
        assert_eq!((v.status, v.error_message), (Queued, None));
        let v = wait_for(&m, &id, |v| v.status == Completed).await;
        assert_eq!(v.done_chunks, if edit { 3 } else { 2 });
    }
}

#[tokio::test]
async fn finish_partial_merges_done_chunks() {
    let (m, _, _dir) = setup(Db::open_in_memory().unwrap(), 15, false).await;
    let id = paused_midway(&m).await;
    let v = m.finish_partial(&id).await.unwrap();
    assert_eq!(v.status, Completed);
    assert!(v.has_output && v.can_continue && v.done_chunks < v.total_chunks);
    assert!(
        m.db.voice_in_use(&v.voice).unwrap(),
        "a partial document can still continue"
    );
    let bytes = fs::read(m.output_path(&id).unwrap()).unwrap();
    let ms = merge::mp3_duration_ms(&bytes) as i64;
    // Chunk durations are frame-exact, so they sum to the merged length (±1 ms rounding each).
    assert!(
        (ms - v.total_duration_ms).abs() <= v.done_chunks,
        "{ms} vs {}",
        v.total_duration_ms
    );

    // Changed my mind: continue the partial document to the end.
    m.resume(&id, JobSettings::default()).await.unwrap();
    let full = wait_for(&m, &id, |v| {
        v.status == Completed && v.done_chunks == v.total_chunks
    })
    .await;
    let full_ms = merge::mp3_duration_ms(&fs::read(m.output_path(&id).unwrap()).unwrap()) as i64;
    assert!(full_ms > ms && full.total_duration_ms > v.total_duration_ms);
    assert!(!full.can_continue);
    assert!(!m.db.voice_in_use(&full.voice).unwrap());
    assert!(
        m.resume(&id, JobSettings::default()).await.is_err(),
        "nothing left to continue"
    );
}

#[tokio::test]
async fn delete_removes_files_and_row() {
    let (m, _, _dir) = setup(Db::open_in_memory().unwrap(), 0, true).await;
    let id = m.create(book(&[SIX]), opts()).unwrap().id;
    wait_for(&m, &id, |v| v.status == Completed).await;
    let out = m.output_path(&id).unwrap();
    let mut rx = m.subscribe();
    m.delete(&id, true).await.unwrap();
    assert!(!out.exists());
    assert!(!m.config.data_dir.join("jobs").join(&id).exists());
    assert!(matches!(m.get(&id), Err(JobError::NotFound)));
    let mut deleted = false;
    while let Ok(e) = rx.try_recv() {
        deleted |= matches!(e, JobEvent::Deleted(d) if d == id);
    }
    assert!(deleted);
}

#[tokio::test]
async fn crash_recovery_pauses_running_job() {
    let db = Db::open_in_memory().unwrap();
    let chunks = crate::chunker::chunk_book(&book(&[SIX]), "en");
    let new = NewJob {
        title: "T".into(),
        author: None,
        voice: "M1".into(),
        lang: "en".into(),
        steps: 4,
        speed: 1.0,
        bitrate_kbps: 64,
        throttle_ms: 0,
    };
    let id = db.create_job(&new, &["C".into()], &chunks).unwrap().id;
    db.set_job_status(&id, Running, None, None).unwrap();
    db.mark_chunk_processing(&id, 0).unwrap();
    let (m, _, _dir) = setup(db, 0, false).await;
    sleep(Duration::from_millis(50)).await;
    assert_eq!(m.get(&id).unwrap().status, Paused);
    assert_eq!(
        m.db.chunk(&id, 0).unwrap().unwrap().status,
        ChunkStatus::Pending
    );
}

#[tokio::test]
async fn on_demand_engine_loads_once_per_document() {
    let dir = std::env::temp_dir().join(format!("sts-hold-{}", uuid::Uuid::new_v4()));
    let config = Config {
        data_dir: dir.join("data"),
        output_dir: dir.join("output"),
        auto_resume_jobs: false,
        ..Config::from_env()
    };
    let loads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = loads.clone();
    let load = Box::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(MockBackend::new(Duration::ZERO).0) as _)
    });
    let scheduler = crate::scheduler::Scheduler::spawn_with(
        Arc::new(mock_spec(VoiceKind::Styles)),
        mock_styles(),
        crate::engine_spec::ModelMode::OnDemand,
        Box::new(|_| Ok(())),
        load,
    );
    let engines = crate::engines::Engines::new(vec![scheduler]).unwrap();
    let m = JobManager::new(Db::open_in_memory().unwrap(), engines, Arc::new(config));
    m.start().unwrap();
    let _dir = TempDir(dir);
    let id = m.create(book(&[SIX]), opts()).unwrap().id;
    wait_for(&m, &id, |v| v.status == Completed).await;
    assert_eq!(
        loads.load(Ordering::SeqCst),
        1,
        "model reloaded between chunks"
    );
}
