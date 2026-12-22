//! `GET /api/stats`: uptime, CPU and memory of the server and each engine's worker process.
use axum::Json;
use axum::extract::State;
use serde::Serialize;
use utoipa::ToSchema;

use super::AppState;
use super::studio::TAG;
use crate::scheduler::Scheduler;
use crate::stats::sample;

#[derive(Serialize, ToSchema, Clone, Copy)]
pub struct Proc {
    /// Percent of one core since the previous request (0 on the first).
    cpu_pct: f64,
    footprint_mb: f64,
}

#[derive(Serialize, ToSchema)]
pub struct Child {
    pid: u32,
    #[serde(flatten)]
    proc: Proc,
}

#[derive(Serialize, ToSchema)]
pub struct EngineStats {
    name: &'static str,
    /// The engine's worker process; null for in-process backends.
    child: Option<Child>,
    /// Latest synth job: `{chars, audio_s, wall_s, rtf, steps}`.
    #[schema(value_type = Option<Object>)]
    last: Option<crate::scheduler::LastSynth>,
}

#[derive(Serialize, ToSchema)]
pub struct Stats {
    uptime_s: u64,
    server: Proc,
    /// One entry per engine, in engine order.
    engines: Vec<EngineStats>,
}

fn engine_stats(e: &Scheduler) -> EngineStats {
    let child = e.child_pid().and_then(|pid| {
        sample(pid).map(|s| Child {
            pid,
            proc: Proc {
                cpu_pct: s.cpu_pct,
                footprint_mb: s.footprint_mb,
            },
        })
    });
    EngineStats {
        name: e.spec().name,
        child,
        last: e.last(),
    }
}

/// Server and worker resource usage
#[utoipa::path(get, path = "/api/stats", tag = TAG, responses((status = 200, body = Stats)))]
pub async fn stats(State(st): State<AppState>) -> Json<Stats> {
    let me = sample(std::process::id());
    Json(Stats {
        uptime_s: st.started.elapsed().as_secs(),
        server: Proc {
            cpu_pct: me.map_or(0.0, |s| s.cpu_pct),
            footprint_mb: me.map_or(0.0, |s| s.footprint_mb),
        },
        engines: st.engines.iter().map(engine_stats).collect(),
    })
}
