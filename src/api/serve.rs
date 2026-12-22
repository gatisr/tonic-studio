use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Context;

use super::{AppState, router};
use crate::config::Config;
use crate::db::Db;
use crate::documents::JobManager;
use crate::engine_spec::{EngineSpec, ModelMode, VoiceKind, supertonic_spec};
use crate::engines::Engines;
use crate::scheduler::Scheduler;
use crate::styles::StyleStore;
use crate::voices::store::ClonedStore;
use crate::voices::{FixedAndCloned, FixedVoices, VoiceLookup};

/// [`serve_with`] the Supertonic ONNX engine.
pub async fn serve(config: Config) -> anyhow::Result<()> {
    serve_with(config, vec![supertonic_spec()]).await
}

/// Wire everything: data dirs, DB, voices, one scheduler per engine (the first is the default),
/// job manager, then serve.
pub async fn serve_with(config: Config, specs: Vec<EngineSpec>) -> anyhow::Result<()> {
    crate::engines::check_specs(&specs)?;
    let config = Arc::new(config);
    let custom_dir = config.custom_styles_dir();
    for dir in [&config.data_dir, &config.output_dir, &custom_dir] {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    crate::preprocess::load_rules(&config.data_dir);
    let db = Db::open(config.data_dir.join("studio.db"))?;
    // Builtins may not exist yet (first-run download); the loader reloads them.
    let styles = Arc::new(
        StyleStore::load(&config.models_dir, &custom_dir).unwrap_or_else(|e| {
            tracing::warn!("styles not loaded yet: {e:#}");
            StyleStore::default()
        }),
    );
    for s in specs.iter().flat_map(|s| &s.fixed_voices) {
        if styles.get(s).is_some() {
            tracing::warn!("custom style '{s}' hides the built-in voice of the same name");
        }
    }
    let (list, cloned) = spawn_engines(&config, &db, &styles, specs);
    let engines = Engines::new(list)?;
    let jobs = JobManager::new(db, engines.clone(), config.clone());
    let state = AppState {
        config: config.clone(),
        styles,
        cloned,
        engines,
        jobs,
        shutdown: Default::default(),
        activity: Default::default(),
        started: std::time::Instant::now(),
    };
    super::model_enable::ensure_one_on(&state);
    state.jobs.start()?;
    listen(state).await
}

/// Storage folder of an engine's cloned voices: OmniVoice-style engines keep the original
/// `voices/` (existing data), others get `voices-<engine>/`.
fn store_dir(config: &Config, spec: &EngineSpec) -> std::path::PathBuf {
    match spec.voices {
        VoiceKind::Cloned => config.data_dir.join("voices"),
        _ => config.data_dir.join(format!("voices-{}", spec.name)),
    }
}

/// Every voice that is not a style: the cloned voices and the fixed voices of all engines.
#[derive(Default)]
struct Known {
    stores: Vec<Arc<ClonedStore>>,
    fixed: Vec<String>,
}

impl Known {
    fn has(&self, name: &str) -> bool {
        self.fixed.iter().any(|f| f == name) || self.stores.iter().any(|s| s.voice(name).is_some())
    }
}

/// One scheduler per spec; every cloning engine gets its [`ClonedStore`].
fn spawn_engines(
    config: &Arc<Config>,
    db: &Db,
    styles: &Arc<StyleStore>,
    specs: Vec<EngineSpec>,
) -> (Vec<Scheduler>, Vec<Arc<ClonedStore>>) {
    let specs: Vec<_> = specs.into_iter().map(Arc::new).collect();
    let stores: Vec<_> = (specs.iter())
        .map(|s| {
            s.clones
                .then(|| ClonedStore::load(store_dir(config, s), s.name))
        })
        .collect();
    let known = Arc::new(Known {
        stores: stores.iter().flatten().cloned().collect(),
        fixed: specs.iter().flat_map(|s| s.fixed_voices.clone()).collect(),
    });
    let mut list = Vec::new();
    for (i, (spec, store)) in specs.into_iter().zip(&stores).enumerate() {
        let fixed = || FixedVoices(spec.fixed_voices.clone());
        let voices: Arc<dyn VoiceLookup> = match (store, spec.voices) {
            (Some(c), VoiceKind::Builtin) => Arc::new(FixedAndCloned(fixed(), c.clone())),
            (Some(c), _) => Arc::new(c.clone()),
            (_, VoiceKind::Builtin) => Arc::new(fixed()),
            _ => styles.clone(),
        };
        let scheduler = spawn_scheduler(config, db, spec, voices, styles.clone(), &known, i == 0);
        if let Some(c) = store {
            c.attach(scheduler.clone());
        }
        list.push(scheduler);
    }
    (list, known.stores.clone())
}

async fn listen(state: AppState) -> anyhow::Result<()> {
    let config = state.config.clone();
    let shutdown = state.shutdown.clone();
    let listener = tokio::net::TcpListener::bind((config.host.as_str(), config.port))
        .await
        .with_context(|| format!("bind {}:{}", config.host, config.port))?;
    tracing::info!("listening on http://{}", listener.local_addr()?);
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            tracing::info!("shutting down");
            shutdown.cancel();
        })
        .await?;
    Ok(())
}

/// Once per process: every load reloads the styles, the warning would repeat each time.
fn warn_default_voice(st: &StyleStore, known: &Known, voice: &str) {
    static WARNED: std::sync::Once = std::sync::Once::new();
    if st.get(voice).is_none() && !known.has(voice) {
        WARNED.call_once(|| {
            tracing::warn!(
                "DEFAULT_VOICE={voice:?} is not a loaded voice (names are case-sensitive)"
            );
        });
    }
}

/// Scheduler: prepare = `spec.prepare` (download, before every load) + style reload, load =
/// `spec.load`, all on the inference thread. Only the default engine downloads at startup (its
/// first prepare); another engine does so on its first load, unless its mode is pinned.
fn spawn_scheduler(
    config: &Arc<Config>,
    db: &Db,
    spec: Arc<EngineSpec>,
    voices: Arc<dyn VoiceLookup>,
    st: Arc<StyleStore>,
    known: &Arc<Known>,
    is_default: bool,
) -> Scheduler {
    let (mode, minutes, rules) = super::model::restore_settings(db, &spec);
    let enabled = super::model_enable::initial_enabled((db, config), &spec, &*voices, is_default);
    // A turned-off engine starts unpinned and skips its first prepare (no download, no load).
    let skip_startup = AtomicBool::new(!enabled || (!is_default && mode != ModelMode::Pinned));
    let (cfg, sp) = (config.clone(), spec.clone());
    let (cfg2, sp2, known) = (config.clone(), spec.clone(), known.clone());
    // Checks every file; the built-in styles exist only after it, so they are (re)loaded here:
    // a request checks its voice before it triggers a load.
    let prepare = Box::new(move |p: &crate::engine_spec::Progress| {
        if skip_startup.swap(false, Ordering::Relaxed) {
            return Ok(());
        }
        (sp2.prepare)(&cfg2, p)?;
        if sp2.voices == VoiceKind::Styles {
            st.reload(&cfg2.models_dir, &cfg2.custom_styles_dir())?;
            warn_default_voice(&st, &known, &cfg2.default_voice);
        }
        Ok(())
    });
    let load = Box::new(move || {
        let backend = (sp.load)(&cfg)?;
        tracing::info!("engine ready");
        Ok(backend)
    });
    let start_mode = if enabled { mode } else { ModelMode::OnDemand };
    let scheduler = Scheduler::spawn_with(spec, voices, start_mode, prepare, load);
    scheduler.set_enabled(enabled);
    scheduler.set_idle_minutes(minutes);
    scheduler.set_text_rules(rules);
    scheduler
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = term => {},
    }
}

#[cfg(test)]
mod tests;
