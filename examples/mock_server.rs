//! Studio server on the mock backend, for the browser e2e tests (see `e2e/`).
//! `cargo run --example mock_server -- --cloned|--styles|--both [--fresh] [--port N]`
//! `--both` engines `mock-cloned` and `mock-fixed` own a files directory under the models dir
//! (their "installed" marker, removable in Settings); `--fresh` leaves them out, so both start
//! turned off like a first start.
use std::path::Path;

use tonic_studio::config::Config;
use tonic_studio::engine_spec::{EngineSpec, StepRange, VoiceKind};
use tonic_studio::mock::mock_spec;

const DEFAULT_PORT: u16 = 17890;
const FILLER_LANGS: usize = 120;
const WEIGHTS_BYTES: usize = 2048;
const DOWNLOAD_STEPS: [u8; 3] = [0, 50, 100];
const DOWNLOAD_STEP_MS: u64 = 400;
const STYLE_NAMES: [&str; 2] = ["M1", "F1"];

/// Tiny style tensors, the same shape the `styles.rs` tests use.
fn write_styles(models: &Path) -> std::io::Result<()> {
    let style = r#"{"style_ttl":{"dims":[1,2,3],"data":[[[0.5,0.5,0.5],[0.5,0.5,0.5]]]},
        "style_dp":{"dims":[1,1,2],"data":[0.1,0.2]}}"#;
    let dir = models.join("voice_styles");
    std::fs::create_dir_all(&dir)?;
    for n in STYLE_NAMES {
        std::fs::write(dir.join(format!("{n}.json")), style)?;
    }
    Ok(())
}

/// Weights dir of an engine that offers "remove files".
fn weights(cfg: &Config, engine: &str) -> std::path::PathBuf {
    cfg.models_dir.join(format!("{engine}-weights"))
}

fn write_weights(models: &Path, engines: &[&str]) -> std::io::Result<()> {
    for e in engines {
        let dir = models.join(format!("{e}-weights"));
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("model.bin"), vec![0u8; WEIGHTS_BYTES])?;
    }
    Ok(())
}

/// The model-files hooks of `spec`, shaped like the real engines'. Loading an engine whose files
/// are missing "downloads" them (progress steps, then the files appear), like a first start.
fn with_weights(mut spec: EngineSpec) -> EngineSpec {
    let name = spec.name;
    spec.prepare = Box::new(move |c, progress| {
        if weights(c, name).exists() {
            return Ok(());
        }
        for pct in DOWNLOAD_STEPS {
            progress(pct);
            std::thread::sleep(std::time::Duration::from_millis(DOWNLOAD_STEP_MS));
        }
        Ok(write_weights(&c.models_dir, &[name])?)
    });
    spec.installed = Some(Box::new(move |c| weights(c, name).exists()));
    spec.files = Some(Box::new(move |c| vec![weights(c, name)]));
    spec
}

/// The Styles mock, switchable like real Supertonic (the library `mock_spec` keeps its rules fixed).
fn styles() -> EngineSpec {
    let mut spec = mock_spec(VoiceKind::Styles);
    spec.rules_optional = true;
    spec
}

/// `--both`: Styles engine first (the default), then a Cloned one shaped like OmniVoice, then a Builtin one with fixed voices.
fn specs(args: &[String]) -> Vec<EngineSpec> {
    let has = |f: &str| args.iter().any(|a| a == f);
    let cloned = || {
        let mut spec = mock_spec(VoiceKind::Cloned);
        cloned_spec(&mut spec);
        spec
    };
    if has("--both") {
        let mut second = cloned();
        (second.name, second.display) = ("mock-cloned", "Mock-cloned");
        let second = with_weights(second);
        let mut third = mock_spec(VoiceKind::Builtin);
        (third.name, third.display) = ("mock-fixed", "Mock-fixed");
        third.fixed_voice_label = Some(Box::new(|v| v.replacen('-', " \u{b7} ", 1)));
        let mut third = with_weights(third);
        third.clones = true;
        third.supports_speed = false;
        third.rules_optional = true;
        third.steps = StepRange {
            default: 1,
            min: 1,
            max: 1,
        };
        vec![styles(), second, third]
    } else if has("--styles") {
        vec![styles()]
    } else {
        vec![cloned()]
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let port = args
        .iter()
        .position(|a| a == "--port")
        .and_then(|i| args.get(i + 1)?.parse().ok())
        .unwrap_or(DEFAULT_PORT);
    // A busy port must fail before anything is wiped: the server on it owns that directory.
    // (Probe, then release: serve_with binds itself.)
    drop(std::net::TcpListener::bind(("127.0.0.1", port))?);
    // One fixed directory per port, emptied at start: runs never pile up in the temp dir.
    let root = std::env::temp_dir().join(format!("tonic-e2e-{port}"));
    let _ = std::fs::remove_dir_all(&root);
    write_styles(&root.join("models"))?;
    if !args.iter().any(|a| a == "--fresh") {
        write_weights(&root.join("models"), &["mock-cloned", "mock-fixed"])?;
    }
    tonic_studio::api::serve_with(config(&root, port), specs(&args)).await
}

fn config(root: &Path, port: u16) -> Config {
    Config {
        host: "127.0.0.1".into(),
        port,
        models_dir: root.join("models"),
        model_url: None,
        data_dir: root.join("data"),
        output_dir: root.join("output"),
        default_lang: "en".into(),
        default_voice: "M1".into(),
        default_steps: 2,
        default_speed: 1.0,
        ort_threads: 1,
        default_throttle_ms: 0,
        chunk_timeout_secs: 5,
        keep_chunk_files: false,
        auto_resume_jobs: false,
        allowed_hosts: vec![],
    }
}

/// Like OmniVoice: no speed control, optional built-in rules, other step bounds, many languages.
fn cloned_spec(spec: &mut EngineSpec) {
    spec.supports_speed = false;
    spec.builtin_rules = true;
    spec.rules_optional = true;
    spec.steps = StepRange {
        default: 16,
        min: 4,
        max: 32,
    };
    spec.languages = (0..FILLER_LANGS)
        .map(|i| (format!("x{i:03}"), format!("Testish {i}")))
        .chain(
            [("en", "English"), ("lv", "Latvian"), ("de", "German")]
                .map(|(c, n)| (c.into(), n.into())),
        )
        .collect();
}
