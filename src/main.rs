use std::io::IsTerminal;
use std::time::Duration;

use tonic_studio::config::Config;

/// `--healthcheck`: GET /v1/health, exit 0 iff `"status":"ok"`. No curl/python needed in the image.
async fn healthcheck(cfg: &Config) -> bool {
    // A wildcard bind is reachable on loopback; a specific HOST only on that address.
    let host = match cfg.host.as_str() {
        "" | "0.0.0.0" | "::" => "127.0.0.1",
        h if h.contains(':') => &format!("[{h}]"),
        h => h,
    };
    let url = format!("http://{host}:{}/v1/health", cfg.port);
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return false;
    };
    let Ok(body) = async { client.get(url).send().await?.text().await }.await else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(&body).is_ok_and(|v| v["status"] == "ok")
}

/// `--drop-root` (the Docker entrypoint; the image has no shell): started as root, hand the volume
/// folders to PUID:PGID (default 1000:1000) and re-exec as that user. Started as a user already
/// (compose `user:`): just run.
fn drop_root(cfg: &Config) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    if unsafe { libc::geteuid() } != 0 {
        return Ok(());
    }
    let id = |key| match std::env::var(key).ok().filter(|v| !v.is_empty()) {
        None => Ok(1000),
        Some(v) => v
            .parse::<u32>()
            .ok()
            .filter(|&n| n > 0 && !v.starts_with('+'))
            .ok_or_else(|| {
                anyhow::anyhow!("PUID and PGID must be non-zero numbers (got {key}={v})")
            }),
    };
    let (uid, gid) = (id("PUID")?, id("PGID")?);
    for dir in [&cfg.models_dir, &cfg.data_dir, &cfg.output_dir] {
        std::fs::create_dir_all(dir)?;
        // Not fatal: a read-only mount (e.g. `/models:ro`) or a share that refuses chown is fine.
        if !chown_tree(dir, uid, gid) {
            tracing::warn!("could not hand all of {} to {uid}:{gid}", dir.display());
        }
    }
    let args = std::env::args_os().skip(1).filter(|a| a != "--drop-root");
    // std clears supplementary groups when root sets a uid.
    let err = std::process::Command::new(std::env::current_exe()?)
        .args(args)
        .uid(uid)
        .gid(gid)
        .exec();
    Err(err.into())
}

/// Chown what isn't `uid:gid` yet (restarts stay fast), never following symlinks; keeps going on errors.
fn chown_tree(path: &std::path::Path, uid: u32, gid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    let mut ok = (meta.uid() == uid && meta.gid() == gid)
        || std::os::unix::fs::lchown(path, Some(uid), Some(gid)).is_ok();
    if meta.is_dir() {
        match std::fs::read_dir(path) {
            Ok(entries) => {
                for e in entries {
                    ok &= e.is_ok_and(|e| chown_tree(&e.path(), uid, gid));
                }
            }
            Err(_) => ok = false,
        }
    }
    ok
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,ort=warn".into()),
        )
        // No color codes when piped (VS Code Debug Console, `docker logs`), where they show as garbage.
        .with_ansi(std::io::stdout().is_terminal())
        .init();
    let config = Config::from_env(); // after tracing: invalid env values are logged
    if std::env::args().any(|a| a == "--healthcheck") {
        std::process::exit(if healthcheck(&config).await { 0 } else { 1 });
    }
    if std::env::args().any(|a| a == "--drop-root") {
        drop_root(&config)?;
    }
    tonic_studio::api::serve(config).await
}
