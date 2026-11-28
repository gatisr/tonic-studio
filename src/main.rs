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
    tonic_studio::api::serve(config).await
}
