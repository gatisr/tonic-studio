//! Studio API for several engines: `/api/engines`, `/api/models*`, `/api/stats`, the
//! `default_lang` setting. A Styles engine `mock` (default) and a Cloned one `mock-cloned`.
use std::sync::Arc;
use std::time::{Duration, Instant};

mod common;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt;

use tonic_studio::api::model::{saved_mode, saved_text_rules};
use tonic_studio::api::{AppState, router};
use tonic_studio::config::Config;
use tonic_studio::db::Db;
use tonic_studio::documents::JobManager;
use tonic_studio::engine_spec::{EngineSpec, ModelMode, VoiceKind};
use tonic_studio::engines::Engines;
use tonic_studio::mock::{mock_engine, mock_spec, mock_styles};
use tonic_studio::scheduler::EngineStatus;
use tonic_studio::voices::store::ClonedStore;

const RATE_B: u32 = 24_000;

fn config(dir: &std::path::Path) -> Config {
    Config {
        host: "127.0.0.1".into(),
        port: 0,
        models_dir: dir.join("models"),
        model_url: None,
        data_dir: dir.join("data"),
        output_dir: dir.join("output"),
        default_lang: "en".into(),
        default_voice: "M3".into(),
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

fn spec_b() -> EngineSpec {
    let mut s = mock_spec(VoiceKind::Cloned);
    s.name = "mock-cloned";
    s.sample_rate = RATE_B;
    s.rules_optional = true;
    s.languages = [("en", "English"), ("lv", "Latvian")]
        .map(|(c, n)| (c.into(), n.into()))
        .to_vec();
    s
}

async fn rig(two: bool) -> (AppState, Router, common::TempDir) {
    let dir = common::TempDir::new("st-studio-api");
    let config = Arc::new(config(dir.path()));
    let styles = mock_styles();
    let store = ClonedStore::load(config.data_dir.join("voices"), "mock-cloned");
    let (sa, _) = mock_engine(mock_spec(VoiceKind::Styles), styles.clone(), Duration::ZERO);
    let mut list = vec![sa];
    if two {
        let (sb, _) = mock_engine(spec_b(), Arc::new(store.clone()), Duration::ZERO);
        store.attach(sb.clone());
        list.push(sb);
    }
    let engines = Engines::new(list).unwrap();
    let jobs = JobManager::new(
        Db::open_in_memory().unwrap(),
        engines.clone(),
        config.clone(),
    );
    jobs.start().unwrap();
    let st = AppState {
        config,
        styles,
        cloned: if two { vec![store] } else { vec![] },
        engines,
        jobs,
        shutdown: Default::default(),
        activity: Default::default(),
        started: Instant::now(),
    };
    while st
        .engines
        .iter()
        .any(|s| s.status() == EngineStatus::Loading)
    {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let app = router(st.clone());
    (st, app, dir)
}

async fn call(app: &Router, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn get(app: &Router, uri: &str) -> Value {
    call(app, "GET", uri, json!(null)).await.1
}

#[tokio::test]
async fn engines_list_in_order_with_fields() {
    let (_, app, _dir) = rig(true).await;
    let v = get(&app, "/api/engines").await;
    let names: Vec<_> = v.as_array().unwrap().iter().map(|e| &e["name"]).collect();
    assert_eq!(names, ["mock", "mock-cloned"]);
    assert_eq!(v[0]["cloning"], false);
    assert_eq!(v[1]["cloning"], true);
    assert_eq!(v[1]["sample_rate"], RATE_B);
    assert_ne!(v[0]["sample_rate"], RATE_B);
    assert_eq!(
        (&v[0]["rules_optional"], &v[1]["rules_optional"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(
        v[1]["languages"],
        json!([{"code": "en", "name": "English"}, {"code": "lv", "name": "Latvian"}])
    );
    for k in [
        "steps",
        "supports_speed",
        "builtin_rules",
        "chunk_chars",
        "rules_optional",
    ] {
        assert!(!v[1][k].is_null(), "{k}");
    }
    let one = get(&rig(false).await.1, "/api/engines").await;
    assert_eq!(one.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn models_list_and_per_engine_load_unload() {
    let (_, app, _dir) = rig(true).await;
    let v = get(&app, "/api/models").await;
    assert_eq!(v.as_array().unwrap().len(), 2);
    assert_eq!(
        (&v[1]["engine"], &v[1]["mode"]),
        (&json!("mock-cloned"), &json!("pinned"))
    );
    assert_eq!(
        get(&rig(false).await.1, "/api/models")
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let (status, m) = call(&app, "POST", "/api/models/mock-cloned/unload", json!({})).await;
    assert_eq!(
        (status, &m["engine"]),
        (StatusCode::OK, &json!("mock-cloned"))
    );
    let v = get(&app, "/api/models").await;
    assert_eq!(
        (&v[0]["state"], &v[1]["state"]),
        (&json!("ready"), &json!("unloaded"))
    );
    let (status, m) = call(&app, "POST", "/api/models/mock-cloned/load", json!({})).await;
    assert_eq!(
        (status, &m["engine"]),
        (StatusCode::OK, &json!("mock-cloned"))
    );
    for act in ["load", "unload"] {
        let (status, v) = call(&app, "POST", &format!("/api/models/nope/{act}"), json!({})).await;
        assert_eq!(
            (status, &v["error"]["code"]),
            (StatusCode::NOT_FOUND, &json!("not_found"))
        );
    }
    let (status, _) = call(&app, "PATCH", "/api/models/nope", json!({"mode": "idle"})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn patch_model_validates_persists_and_applies() {
    let (st, app, _dir) = rig(true).await;
    let (status, m) = call(
        &app,
        "PATCH",
        "/api/models/mock-cloned",
        json!({"mode": "idle", "idle_minutes": 7}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&m["mode"], &m["idle_minutes"]),
        (&json!("idle"), &json!(7))
    );
    let v = get(&app, "/api/models").await;
    assert_eq!(v[0]["mode"], "pinned"); // the other engine is untouched
    assert_eq!(v[1]["mode"], "idle");
    let db = &st.jobs.db;
    assert_eq!(
        db.setting("model_mode.mock-cloned").unwrap().as_deref(),
        Some("idle")
    );
    assert_eq!(
        db.setting("idle_minutes.mock-cloned").unwrap().as_deref(),
        Some("7")
    );
    assert_eq!(
        saved_mode(db, "mock-cloned", ModelMode::Pinned),
        (ModelMode::Idle(7), 7)
    );
    assert_eq!(
        saved_mode(db, "mock", ModelMode::Pinned),
        (ModelMode::Pinned, 10)
    );

    for bad in [
        json!({"idle_minutes": 0}),
        json!({"idle_minutes": 1441}),
        json!({"mode": "x"}),
        json!({"mode": "on_demand", "idle_minutes": 0}),
    ] {
        let (status, v) = call(&app, "PATCH", "/api/models/mock-cloned", bad).await;
        assert_eq!(
            (status, &v["error"]["code"]),
            (StatusCode::BAD_REQUEST, &json!("invalid_request"))
        );
    }
    // A rejected patch writes nothing.
    assert_eq!(
        db.setting("model_mode.mock-cloned").unwrap().as_deref(),
        Some("idle")
    );
    assert_eq!(get(&app, "/api/models").await[1]["mode"], "idle");
}

#[tokio::test]
async fn stats_has_one_entry_per_engine() {
    let (_, app, _dir) = rig(true).await;
    let v = get(&app, "/api/stats").await;
    assert!(
        v["uptime_s"].is_u64() && v["server"]["cpu_pct"].is_f64(),
        "{v}"
    );
    let e = v["engines"].as_array().unwrap();
    assert_eq!(e.len(), 2);
    assert_eq!(
        (&e[0]["name"], &e[1]["name"]),
        (&json!("mock"), &json!("mock-cloned"))
    );
    assert!(e[0]["child"].is_null() && e[0]["last"].is_null(), "{v}");
    assert!(v.get("child").is_none());
}

#[tokio::test]
async fn default_lang_setting_and_config() {
    let (_, app, _dir) = rig(true).await;
    assert!(
        get(&app, "/api/settings")
            .await
            .get("default_lang")
            .is_none()
    );
    assert_eq!(get(&app, "/api/config").await["default_lang"], "en");
    let (status, s) = call(
        &app,
        "PATCH",
        "/api/settings",
        json!({"default_lang": "lv"}),
    )
    .await;
    assert_eq!((status, &s["default_lang"]), (StatusCode::OK, &json!("lv"))); // only the 2nd engine has lv
    assert_eq!(get(&app, "/api/config").await["default_lang"], "lv");
    let (status, v) = call(
        &app,
        "PATCH",
        "/api/settings",
        json!({"default_lang": "xx"}),
    )
    .await;
    assert_eq!(
        (status, &v["error"]["code"]),
        (StatusCode::BAD_REQUEST, &json!("invalid_request"))
    );
    assert_eq!(get(&app, "/api/config").await["default_lang"], "lv");
    let (status, s) = call(&app, "PATCH", "/api/settings", json!({"default_lang": ""})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(s.get("default_lang").is_none());
    assert_eq!(get(&app, "/api/config").await["default_lang"], "en");
}

#[tokio::test]
async fn settings_no_longer_carry_model_fields() {
    let (_, app, _dir) = rig(false).await;
    let s = get(&app, "/api/settings").await;
    assert!(
        s.get("model_mode").is_none() && s.get("idle_minutes").is_none(),
        "{s}"
    );
    // Unknown fields are ignored (serde default), so the old ones change nothing.
    let (status, _) = call(
        &app,
        "PATCH",
        "/api/settings",
        json!({"model_mode": "on_demand", "idle_minutes": 5}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let m = get(&app, "/api/models").await;
    assert_eq!(
        (&m[0]["mode"], &m[0]["idle_minutes"]),
        (&json!("pinned"), &json!(10))
    );
}

#[tokio::test]
async fn text_rules_switch_persists_applies_and_is_optional_only() {
    let (st, app, _dir) = rig(true).await;
    let v = get(&app, "/api/models").await;
    assert_eq!(
        (&v[0]["text_rules"], &v[1]["text_rules"]),
        (&json!(true), &json!(true))
    );
    let (status, m) = call(
        &app,
        "PATCH",
        "/api/models/mock-cloned",
        json!({"text_rules": false}),
    )
    .await;
    assert_eq!((status, &m["text_rules"]), (StatusCode::OK, &json!(false)));
    assert_eq!(
        st.engines.by_name("mock-cloned").unwrap().text_rules(),
        Some(false)
    );
    let db = &st.jobs.db;
    assert_eq!(
        db.setting("text_rules.mock-cloned").unwrap().as_deref(),
        Some("false")
    );
    assert!(!saved_text_rules(db, "mock-cloned") && saved_text_rules(db, "mock"));
    assert_eq!(get(&app, "/api/models").await[1]["text_rules"], false);
    let (status, v) = call(
        &app,
        "PATCH",
        "/api/models/mock",
        json!({"text_rules": false}),
    )
    .await;
    assert_eq!(
        (status, &v["error"]["code"]),
        (StatusCode::BAD_REQUEST, &json!("invalid_request"))
    );
    assert_eq!(get(&app, "/api/models").await[0]["text_rules"], true);
    let (status, m) = call(
        &app,
        "PATCH",
        "/api/models/mock-cloned",
        json!({"text_rules": true}),
    )
    .await;
    assert_eq!((status, &m["text_rules"]), (StatusCode::OK, &json!(true)));
    assert_eq!(
        st.engines.by_name("mock-cloned").unwrap().text_rules(),
        Some(true)
    );
}

/// Polls `cond` for up to `ms`; true when it held at some point.
async fn within(ms: u64, cond: impl Fn() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(ms) {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    false
}

#[tokio::test]
async fn patch_without_a_mode_change_does_not_reload_an_unloaded_model() {
    let (st, app, _dir) = rig(true).await;
    let ready = || {
        st.engines
            .by_name("mock-cloned")
            .unwrap()
            .model_info()
            .state
            == "ready"
    };
    let patch = |b| call(&app, "PATCH", "/api/models/mock-cloned", b);
    call(&app, "POST", "/api/models/mock-cloned/unload", json!({})).await;
    // The same mode and a text-rules change both leave it unloaded.
    for body in [json!({"mode": "pinned"}), json!({"text_rules": false})] {
        assert_eq!(patch(body).await.0, StatusCode::OK);
        assert!(!within(300, ready).await, "model was reloaded");
    }
    // A real change to pinned loads it.
    patch(json!({"mode": "on_demand"})).await;
    patch(json!({"mode": "pinned"})).await;
    let loaded = within(2000, ready).await;
    assert!(
        loaded,
        "pinning did not load: {}",
        get(&app, "/api/models").await
    );
}
