use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::spawn_scheduler;
use crate::config::Config;
use crate::db::Db;
use crate::engine_spec::{ModelMode, VoiceKind};
use crate::mock::mock_spec;
use crate::scheduler::EngineStatus;
use crate::styles::StyleStore;
use crate::voices::store::ClonedStore;

/// Waits at most this long for an engine state change, so a regression fails instead of hanging.
const STATE_TIMEOUT: Duration = Duration::from_secs(10);

/// A unique temp dir removed on drop, so a failing test leaves nothing in $TMPDIR.
struct TmpDir(std::path::PathBuf);

impl TmpDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("st-serve-{}", uuid::Uuid::new_v4())))
    }
}

impl std::ops::Deref for TmpDir {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

const STYLE: &str = r#"{"style_ttl":{"dims":[1,1,1],"data":[[[0.5]]]},"style_dp":{"dims":[1,1,1],"data":[[[0.5]]]}}"#;

/// Not pinned and nothing downloaded yet: the startup prepare must load the built-in styles,
/// because a request checks its voice before it triggers a model load.
#[tokio::test]
async fn startup_prepare_loads_builtin_styles_when_not_pinned() {
    let dir = TmpDir::new();
    let config = Arc::new(Config {
        models_dir: dir.join("models"),
        data_dir: dir.join("data"),
        ..Config::from_env()
    });
    let mut spec = mock_spec(VoiceKind::Styles);
    spec.default_mode = ModelMode::Idle(1);
    spec.prepare = Box::new(|cfg, _| {
        let styles = cfg.models_dir.join("voice_styles");
        std::fs::create_dir_all(&styles)?;
        Ok(std::fs::write(styles.join("M1.json"), STYLE)?)
    });
    let st = Arc::new(StyleStore::default());
    let db = Db::open_in_memory().unwrap();
    let s = spawn_scheduler(
        &config,
        &db,
        Arc::new(spec),
        st.clone(),
        st.clone(),
        &Default::default(),
        true,
    );
    while s.status() == EngineStatus::Loading {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(s.model_info().state, "unloaded");
    assert!(
        st.get("M1").is_some(),
        "built-in styles loaded without a model load"
    );
}

/// Spawns a non-default engine (`is_default` false) in `mode` and counts its prepare calls.
async fn prepares_after_startup(
    mode: ModelMode,
) -> (Arc<AtomicUsize>, crate::scheduler::Scheduler, TmpDir) {
    let dir = TmpDir::new();
    let config = Arc::new(Config {
        models_dir: dir.join("models"),
        data_dir: dir.join("data"),
        ..Config::from_env()
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let mut spec = mock_spec(VoiceKind::Cloned);
    spec.default_mode = mode;
    spec.prepare = Box::new(move |_, _| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let voices = crate::mock::mock_cloned(&[]);
    let db = Db::open_in_memory().unwrap();
    let s = spawn_scheduler(
        &config,
        &db,
        Arc::new(spec),
        voices,
        Default::default(),
        &Default::default(),
        false,
    );
    while s.status() == EngineStatus::Loading {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    (calls, s, dir)
}

#[tokio::test]
async fn second_engine_downloads_on_its_first_load() {
    let (calls, s, _dir) = prepares_after_startup(ModelMode::OnDemand).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0, "no download at startup");
    s.load();
    let ready = async {
        while s.model_info().state != "ready" {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::time::timeout(STATE_TIMEOUT, ready)
        .await
        .expect("engine became ready");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "prepared before the first load"
    );
}

#[tokio::test]
async fn pinned_second_engine_downloads_at_startup() {
    let (calls, _s, _dir) = prepares_after_startup(ModelMode::Pinned).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// The persisted mode, idle minutes and text-rules switch are applied when the server starts.
#[tokio::test]
async fn startup_restores_saved_model_settings() {
    let dir = TmpDir::new();
    let config = Arc::new(Config {
        models_dir: dir.join("models"),
        data_dir: dir.join("data"),
        ..Config::from_env()
    });
    let mut spec = mock_spec(VoiceKind::Cloned);
    spec.name = "mock-restore";
    spec.rules_optional = true;
    let db = Db::open_in_memory().unwrap();
    for (k, v) in [
        ("model_mode", "idle"),
        ("idle_minutes", "7"),
        ("text_rules", "false"),
    ] {
        db.set_setting(&format!("{k}.mock-restore"), v).unwrap();
    }
    let s = spawn_scheduler(
        &config,
        &db,
        Arc::new(spec),
        crate::mock::mock_cloned(&[]),
        Default::default(),
        &Default::default(),
        true,
    );
    let info = s.model_info();
    assert_eq!((info.mode, info.idle_minutes), ("idle", 7));
    assert_eq!(s.text_rules(), Some(false));
}

/// The cloned engine's store is attached to that engine's scheduler: a voice coded by another
/// engine is re-coded in the background on first use.
#[tokio::test]
async fn spawn_engines_attaches_the_cloned_store() {
    let dir = TmpDir::new();
    let config = Arc::new(Config {
        models_dir: dir.join("models"),
        data_dir: dir.join("data"),
        ..Config::from_env()
    });
    let mut cloned = mock_spec(VoiceKind::Cloned);
    cloned.name = "mock-attach";
    let specs = vec![mock_spec(VoiceKind::Styles), cloned];
    let db = Db::open_in_memory().unwrap();
    let (list, store) = super::spawn_engines(&config, &db, &Default::default(), specs);
    let store = store.first().expect("a cloned store");
    let meta = crate::voices::meta::Voice {
        id: "v-1".into(),
        name: "V".into(),
        language: "en".into(),
        ref_text: "hi".into(),
        notes: String::new(),
        created: String::new(),
        engine: "mock-attach".into(),
    };
    store.create(meta, b"RIFF", vec![0.1; 100], vec![]).unwrap();
    while list[1].status() == EngineStatus::Loading {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(list[1].voices().get("v-1").is_some());
    let recoded = || {
        let v = list[1].voices().get("v-1");
        v.and_then(|v| v.downcast::<crate::voices::ClonedVoice>().ok())
            .is_some_and(|v| !v.codes.is_empty())
    };
    for _ in 0..500 {
        if recoded() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(recoded(), "re-coded through the attached scheduler");
}

fn wav() -> Vec<u8> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 24_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut out = std::io::Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(&mut out, spec).unwrap();
    (0..48_000).for_each(|i| w.write_sample((i % 100) as i16).unwrap());
    w.finalize().unwrap();
    out.into_inner()
}

fn voice_meta(id: &str, engine: &str) -> crate::voices::meta::Voice {
    crate::voices::meta::Voice {
        id: id.into(),
        name: id.into(),
        language: "en".into(),
        ref_text: "hi".into(),
        notes: String::new(),
        created: String::new(),
        engine: engine.into(),
    }
}

/// The wiring of two cloning engines: the Cloned one keeps the original `voices/` (existing
/// data is found), the Builtin one gets `voices-<engine>/` and serves its fixed voices next to
/// its cloned ones; `Known` also knows both kinds (the default-voice warning).
#[tokio::test]
async fn spawn_engines_wires_both_kinds_of_cloning_engines() {
    let dir = TmpDir::new();
    let config = Arc::new(Config {
        models_dir: dir.join("models"),
        data_dir: dir.join("data"),
        ..Config::from_env()
    });
    let (mut cloned, mut fixed) = (mock_spec(VoiceKind::Cloned), mock_spec(VoiceKind::Builtin));
    (cloned.name, fixed.name, fixed.clones) = ("mock-cloned", "mock-fixed", true);
    let old = ClonedStore::load(dir.join("data/voices"), "mock-cloned");
    old.create(
        voice_meta("old-1", "mock-cloned"),
        &wav(),
        vec![0.1; 9],
        vec![1],
    )
    .unwrap();
    let db = Db::open_in_memory().unwrap();
    let styles = Default::default();
    let (list, stores) = super::spawn_engines(&config, &db, &styles, vec![cloned, fixed]);
    assert!(stores[0].voice("old-1").is_some(), "found in voices/");
    stores[1]
        .create(
            voice_meta("new-1", "mock-fixed"),
            &wav(),
            vec![0.1; 9],
            vec![1],
        )
        .unwrap();
    assert!(dir.join("data/voices-mock-fixed/new-1/voice.json").exists());
    assert!(list[1].voices().get("xx-male").is_some(), "fixed voice");
    assert!(list[1].voices().get("new-1").is_some(), "its cloned voice");
    assert!(
        list[1].voices().get("old-1").is_none(),
        "not the other engine's"
    );
    let known = super::Known {
        stores,
        fixed: vec!["xx-male".into()],
    };
    assert!(known.has("xx-male") && known.has("old-1") && known.has("new-1"));
    assert!(!known.has("nope"));
}

/// Spawns a non-default Cloned engine whose installed hook answers `installed`, over `db`.
async fn spawn_off_default(
    db: &Db,
    installed: bool,
    prepares: Arc<AtomicUsize>,
) -> (crate::scheduler::Scheduler, TmpDir) {
    let dir = TmpDir::new();
    let config = Arc::new(Config {
        models_dir: dir.join("models"),
        data_dir: dir.join("data"),
        ..Config::from_env()
    });
    let mut spec = mock_spec(VoiceKind::Cloned);
    spec.installed = Some(Box::new(move |_| installed));
    spec.prepare = Box::new(move |_, _| {
        prepares.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let voices = crate::mock::mock_cloned(&[]);
    let s = spawn_scheduler(
        &config,
        db,
        Arc::new(spec),
        voices,
        Default::default(),
        &Default::default(),
        false,
    );
    while s.status() == EngineStatus::Loading {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    (s, dir)
}

#[tokio::test]
async fn a_fresh_second_engine_is_off_and_never_prepares_or_loads() {
    let (db, prepares) = (Db::open_in_memory().unwrap(), Arc::new(AtomicUsize::new(0)));
    let (s, _dir) = spawn_off_default(&db, false, prepares.clone()).await;
    assert!(!s.enabled());
    assert_eq!(s.model_info().state, "unloaded");
    assert_eq!(prepares.load(Ordering::SeqCst), 0);
    assert_eq!(
        db.setting("enabled.mock").unwrap().as_deref(),
        Some("false")
    );
}

#[tokio::test]
async fn an_engine_with_its_files_is_enabled_by_the_migration() {
    let db = Db::open_in_memory().unwrap();
    let (s, _dir) = spawn_off_default(&db, true, Default::default()).await;
    assert!(s.enabled());
}

#[tokio::test]
async fn a_stored_switch_wins_over_the_migration() {
    let db = Db::open_in_memory().unwrap();
    db.set_setting("enabled.mock", "false").unwrap();
    let (s, _dir) = spawn_off_default(&db, true, Default::default()).await;
    assert!(!s.enabled());
}

#[tokio::test]
async fn an_engine_with_cloned_voices_is_enabled_by_the_migration() {
    let dir = TmpDir::new();
    let config = Arc::new(Config {
        models_dir: dir.join("m"),
        ..Config::from_env()
    });
    let mut spec = mock_spec(VoiceKind::Cloned);
    spec.installed = Some(Box::new(|_| false));
    let db = Db::open_in_memory().unwrap();
    let voices = crate::mock::mock_cloned(&["anna"]);
    let s = spawn_scheduler(
        &config,
        &db,
        Arc::new(spec),
        voices,
        Default::default(),
        &Default::default(),
        false,
    );
    assert!(s.enabled());
}

#[tokio::test]
async fn the_default_engine_is_enabled_on_a_fresh_start() {
    let dir = TmpDir::new();
    let config = Arc::new(Config {
        models_dir: dir.join("m"),
        ..Config::from_env()
    });
    let mut spec = mock_spec(VoiceKind::Styles);
    spec.installed = Some(Box::new(|_| false));
    let st = Arc::new(StyleStore::default());
    let db = Db::open_in_memory().unwrap();
    let s = spawn_scheduler(
        &config,
        &db,
        Arc::new(spec),
        st.clone(),
        st,
        &Default::default(),
        true,
    );
    assert!(s.enabled());
}

/// s4: stored switches that leave every engine off are repaired at startup (default engine on).
#[tokio::test]
async fn startup_with_every_engine_off_turns_the_default_on() {
    let dir = TmpDir::new();
    let config = Arc::new(Config {
        models_dir: dir.join("m"),
        data_dir: dir.join("data"),
        ..Config::from_env()
    });
    let db = Db::open_in_memory().unwrap();
    db.set_setting("enabled.mock", "false").unwrap();
    let styles = Arc::new(StyleStore::default());
    let spec = Arc::new(mock_spec(VoiceKind::Styles));
    let s = spawn_scheduler(
        &config,
        &db,
        spec,
        styles.clone(),
        styles.clone(),
        &Default::default(),
        true,
    );
    assert!(!s.enabled());
    let engines = crate::engines::Engines::new(vec![s]).unwrap();
    let jobs = crate::documents::JobManager::new(db.clone(), engines.clone(), config.clone());
    let st = crate::api::AppState {
        config,
        styles,
        cloned: vec![],
        engines,
        jobs,
        shutdown: Default::default(),
        activity: Default::default(),
        started: std::time::Instant::now(),
    };
    crate::api::model_enable::ensure_one_on(&st);
    assert!(st.engines.default().enabled());
    assert_eq!(db.setting("enabled.mock").unwrap().as_deref(), Some("true"));
}
