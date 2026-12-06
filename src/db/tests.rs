use super::*;
use crate::chunker::BookChunk;

fn new_job() -> NewJob {
    NewJob {
        title: "Book".into(),
        author: Some("A".into()),
        voice: "M3".into(),
        lang: "lv".into(),
        steps: 8,
        speed: 1.0,
        bitrate_kbps: 96,
        throttle_ms: 1500,
    }
}

fn bc(chapter_idx: usize, text: &str) -> BookChunk {
    BookChunk {
        chapter_idx,
        text: text.into(),
        pause_after_ms: 300,
    }
}

/// 3 book chapters, the middle one empty: chunks 0,1 in ch0; 2,3,4 in ch2.
fn setup(db: &Db) -> Job {
    let titles = vec!["One".to_string(), "Empty".to_string(), "Three".to_string()];
    let chunks = [bc(0, "a"), bc(0, "b"), bc(2, "c"), bc(2, "d"), bc(2, "e")];
    db.create_job(&new_job(), &titles, &chunks).unwrap()
}

#[test]
fn create_job_chapters_and_ranges() {
    let db = Db::open_in_memory().unwrap();
    let job = setup(&db);
    assert_eq!(job.status, JobStatus::Queued);
    assert_eq!(
        (job.total_chunks, job.done_chunks, job.total_duration_ms),
        (5, 0, 0)
    );
    assert_eq!(job.author.as_deref(), Some("A"));
    let ch = db.chapters(&job.id).unwrap();
    let got: Vec<_> = ch
        .iter()
        .map(|c| {
            (
                c.chapter_idx,
                c.title.as_str(),
                c.start_chunk_idx,
                c.end_chunk_idx,
            )
        })
        .collect();
    assert_eq!(got, vec![(0, "One", 0, 1), (1, "Three", 2, 4)]);
    let chunks = db.chunks(&job.id).unwrap();
    assert_eq!(
        chunks.iter().map(|c| c.chapter_idx).collect::<Vec<_>>(),
        [0, 0, 1, 1, 1]
    );
    assert!(chunks.iter().all(|c| c.status == ChunkStatus::Pending));
    assert_eq!(db.get_job(&job.id).unwrap(), Some(job));
    assert!(db.get_job("nope").unwrap().is_none());
}

#[test]
fn chunk_lifecycle_counters_and_next_unfinished() {
    let db = Db::open_in_memory().unwrap();
    let id = setup(&db).id;
    db.mark_chunk_processing(&id, 0).unwrap();
    assert_eq!(
        db.chunk(&id, 0).unwrap().unwrap().status,
        ChunkStatus::Processing
    );
    assert_eq!(db.next_unfinished_chunk(&id).unwrap().unwrap().chunk_idx, 0);
    assert!(db.mark_chunk_done(&id, 0, 1000, 10, 100).unwrap());
    db.mark_chunk_skipped(&id, 1).unwrap();
    // Only a `processing` chunk can become done (an edit may have reset it meanwhile).
    assert!(!db.mark_chunk_done(&id, 3, 500, 10, 100).unwrap());
    db.mark_chunk_processing(&id, 3).unwrap();
    assert!(db.mark_chunk_done(&id, 3, 500, 25, 100).unwrap());
    let job = db.get_job(&id).unwrap().unwrap();
    assert_eq!(
        (
            job.done_chunks,
            job.total_duration_ms,
            job.total_synth_ms,
            job.total_wall_ms
        ),
        (2, 1500, 35, 200)
    );
    assert_eq!(db.next_unfinished_chunk(&id).unwrap().unwrap().chunk_idx, 2);
    db.mark_chunk_failed(&id, 2, "boom").unwrap();
    let c = db.chunk(&id, 2).unwrap().unwrap();
    assert_eq!(
        (c.status, c.error.as_deref()),
        (ChunkStatus::Failed, Some("boom"))
    );
    assert_eq!(db.next_unfinished_chunk(&id).unwrap().unwrap().chunk_idx, 2);
    assert_eq!(
        db.done_chunk_files_order(&id).unwrap(),
        vec![(0, 0), (1, 3)]
    );

    db.edit_chunk_text(&id, 2, "edited").unwrap();
    let c = db.chunk(&id, 2).unwrap().unwrap();
    assert_eq!(
        (c.status, c.error, c.text.as_str()),
        (ChunkStatus::Pending, None, "edited")
    );
    // Editing a done chunk drops it from the counters.
    db.edit_chunk_text(&id, 0, "again").unwrap();
    let job = db.get_job(&id).unwrap().unwrap();
    assert_eq!((job.done_chunks, job.total_duration_ms), (1, 500));

    for i in [0, 2, 4] {
        db.mark_chunk_processing(&id, i).unwrap();
        db.mark_chunk_done(&id, i, 100, 10, 100).unwrap();
    }
    assert!(db.next_unfinished_chunk(&id).unwrap().is_none());
    assert!(!db.mark_chunk_done(&id, 99, 1, 10, 100).unwrap());
}

#[test]
fn job_updates() {
    let db = Db::open_in_memory().unwrap();
    let id = setup(&db).id;
    db.update_job_settings(&id, Some(0), None, Some(1.25))
        .unwrap();
    let j = db.get_job(&id).unwrap().unwrap();
    assert_eq!((j.throttle_ms, j.steps, j.speed), (0, 8, 1.25));
    db.set_job_status(&id, JobStatus::PausedError, Some("bad"), Some(2))
        .unwrap();
    let j = db.get_job(&id).unwrap().unwrap();
    assert_eq!(
        (j.status, j.error_message.as_deref(), j.error_chunk_idx),
        (JobStatus::PausedError, Some("bad"), Some(2))
    );
    db.set_job_output(&id, Some("/x.mp3")).unwrap();
    db.set_chapter_marks(&id, &[(0, 0, 1000), (1, 1000, 5000)])
        .unwrap();
    let ch = db.chapters(&id).unwrap();
    assert_eq!((ch[1].start_ms, ch[1].end_ms), (Some(1000), Some(5000)));
    assert_eq!(
        db.get_job(&id).unwrap().unwrap().output_mp3_path.as_deref(),
        Some("/x.mp3")
    );
    assert!(
        db.set_job_status("nope", JobStatus::Paused, None, None)
            .is_err()
    );
    assert_eq!(
        "paused_error".parse::<JobStatus>().unwrap(),
        JobStatus::PausedError
    );
    assert!("bogus".parse::<ChunkStatus>().is_err());
    assert_eq!(
        serde_json::to_string(&JobStatus::PausedError).unwrap(),
        "\"paused_error\""
    );
}

#[test]
fn recovery_modes() {
    for auto in [false, true] {
        let db = Db::open_in_memory().unwrap();
        let queued = setup(&db).id;
        let running = setup(&db).id;
        let merging = setup(&db).id; // final merge: every chunk done
        let partial = setup(&db).id; // "save partial" merge: chunks left
        let done = setup(&db).id;
        for i in 0..5 {
            db.mark_chunk_processing(&merging, i).unwrap();
            db.mark_chunk_done(&merging, i, 100, 10, 100).unwrap();
        }
        db.set_job_status(&running, JobStatus::Running, None, None)
            .unwrap();
        db.mark_chunk_processing(&running, 0).unwrap();
        for id in [&merging, &partial] {
            db.set_job_status(id, JobStatus::Merging, None, None)
                .unwrap();
        }
        db.set_job_status(&done, JobStatus::Completed, None, None)
            .unwrap();

        db.recover_on_startup(auto).unwrap();
        assert_eq!(
            db.chunk(&running, 0).unwrap().unwrap().status,
            ChunkStatus::Pending
        );
        let want = if auto {
            JobStatus::Queued
        } else {
            JobStatus::Paused
        };
        assert_eq!(db.get_job(&running).unwrap().unwrap().status, want);
        assert_eq!(db.get_job(&merging).unwrap().unwrap().status, want);
        assert_eq!(
            db.get_job(&partial).unwrap().unwrap().status,
            JobStatus::Paused
        );
        assert_eq!(
            db.get_job(&done).unwrap().unwrap().status,
            JobStatus::Completed
        );
        let expect = if auto {
            vec![queued, running, merging]
        } else {
            vec![queued]
        };
        assert_eq!(db.queue().unwrap(), expect);
    }
}

#[test]
fn settings_round_trip() {
    let db = Db::open_in_memory().unwrap();
    assert_eq!(db.setting("api_priority").unwrap(), None);
    db.set_setting("api_priority", "false").unwrap();
    db.set_setting("api_priority", "true").unwrap();
    assert_eq!(db.setting("api_priority").unwrap().as_deref(), Some("true"));
}

#[test]
fn queue_order_and_move_to_front() {
    let db = Db::open_in_memory().unwrap();
    let (a, b, c) = (setup(&db).id, setup(&db).id, setup(&db).id);
    assert_eq!(db.queue().unwrap(), vec![a.clone(), b.clone(), c.clone()]);
    db.move_to_front(&c).unwrap();
    assert_eq!(db.queue().unwrap(), vec![c.clone(), a.clone(), b.clone()]);
    db.move_to_front(&b).unwrap();
    assert_eq!(db.queue().unwrap(), vec![b.clone(), c.clone(), a.clone()]);
    db.set_job_status(&b, JobStatus::Paused, None, None)
        .unwrap();
    assert_eq!(db.queue().unwrap(), vec![c, a]);
    assert!(db.move_to_front("nope").is_err());
}

#[test]
fn cascade_delete_and_list_order() {
    let db = Db::open_in_memory().unwrap();
    let a = setup(&db).id;
    let b = setup(&db).id;
    let ids: Vec<_> = db.list_jobs().unwrap().into_iter().map(|j| j.id).collect();
    assert_eq!(ids, vec![b.clone(), a.clone()]);
    db.delete_job(&a).unwrap();
    assert!(db.get_job(&a).unwrap().is_none());
    assert!(db.chunks(&a).unwrap().is_empty());
    assert!(db.chapters(&a).unwrap().is_empty());
    assert_eq!(db.chunks(&b).unwrap().len(), 5);
}

#[test]
fn persists_across_reopen() {
    let dir = std::env::temp_dir().join(format!("sts-db-{}", uuid::Uuid::new_v4()));
    let path = dir.join("nested/studio.db");
    let id = {
        let db = Db::open(&path).unwrap();
        let id = setup(&db).id;
        db.mark_chunk_processing(&id, 0).unwrap();
        db.mark_chunk_done(&id, 0, 700, 10, 100).unwrap();
        id
    };
    let db = Db::open(&path).unwrap();
    let job = db.get_job(&id).unwrap().unwrap();
    assert_eq!((job.done_chunks, job.total_duration_ms), (1, 700));
    assert_eq!(db.chapters(&id).unwrap().len(), 2);
    // A database from another schema version is refused, not misread.
    db.conn()
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    drop(db);
    let err = Db::open(&path).err().unwrap().to_string();
    assert!(err.contains("schema v99"), "{err}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn migrates_v1_database() {
    let conn = Connection::open_in_memory().unwrap();
    let v1 = SCHEMA
        .replace(",\n    total_synth_ms    INTEGER NOT NULL DEFAULT 0", "")
        .replace(",\n    total_wall_ms     INTEGER NOT NULL DEFAULT 0", "")
        .replace("\n    synth_ms       INTEGER,", "")
        .replace("\n    wall_ms        INTEGER,", "");
    assert!(!v1.contains("synth_ms") && !v1.contains("wall_ms"));
    conn.execute_batch(&v1).unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    let db = Db::init(conn).unwrap();
    let id = setup(&db).id;
    db.mark_chunk_processing(&id, 0).unwrap();
    db.mark_chunk_done(&id, 0, 1000, 40, 100).unwrap();
    let job = db.get_job(&id).unwrap().unwrap();
    assert_eq!((job.total_synth_ms, job.total_wall_ms), (40, 100));
    // A chunk done before the upgrade has no timing: totals stay 0 rather than skew the speed.
    db.conn()
        .unwrap()
        .execute(
            "UPDATE chunks SET synth_ms = NULL, wall_ms = NULL WHERE job_id = ?1",
            [&id],
        )
        .unwrap();
    db.mark_chunk_processing(&id, 1).unwrap();
    db.mark_chunk_done(&id, 1, 1000, 40, 100).unwrap();
    let job = db.get_job(&id).unwrap().unwrap();
    assert_eq!((job.total_synth_ms, job.total_wall_ms), (0, 0));
}
