use super::*;
use serde_json::json;

fn style_json(d: usize) -> Value {
    json!({"style_ttl": {"dims": [1, 2, d], "data": vec![vec![vec![0.5; d]; 2]]},
           "style_dp": {"dims": [1, 1, 2], "data": [0.1, 0.2]}})
}

#[test]
fn load_import_and_validate() {
    let dir = std::env::temp_dir().join(format!("st-styles-{}", uuid::Uuid::new_v4()));
    let custom = dir.join("custom");
    std::fs::create_dir_all(dir.join("voice_styles")).unwrap();
    std::fs::write(dir.join("voice_styles/M1.json"), style_json(3).to_string()).unwrap();
    let store = StyleStore::load(&dir, &custom).unwrap();
    assert_eq!(store.list(), vec![("M1".into(), StyleKind::Builtin, None)]);
    assert_eq!(store.get("M1").unwrap().ttl.dim(), (1, 2, 3));

    assert!(
        store.import(&custom, "M1", &style_json(3), true).is_err(),
        "builtin protected"
    );
    assert!(
        store
            .import(&custom, "bad name", &style_json(3), false)
            .is_err()
    );
    assert!(
        store
            .import(&custom, "Mine", &style_json(4), false)
            .is_err(),
        "dims mismatch"
    );
    let huge = json!({"style_ttl": {"dims": [1, 1, u64::MAX], "data": []},
                      "style_dp": {"dims": [4096, 4096, 4096], "data": []}});
    assert!(
        store.import(&custom, "Huge", &huge, false).is_err(),
        "untrusted dims must not allocate"
    );
    let p = store
        .import(&custom, "Mine", &style_json(3), false)
        .unwrap();
    assert!(
        store
            .import(&custom, "Mine", &style_json(3), false)
            .is_err(),
        "exists"
    );
    assert!(store.import(&custom, "Mine", &style_json(3), true).is_ok());
    for other_case in ["mine", "m1"] {
        assert!(
            store
                .import(&custom, other_case, &style_json(3), true)
                .is_err(),
            "{other_case}: same file on case-insensitive filesystems"
        );
    }

    std::fs::write(custom.join("Odd.json"), style_json(4).to_string()).unwrap();
    let reloaded = StyleStore::load(&dir, &custom).unwrap();
    assert_eq!(reloaded.len(), 2, "Odd skipped: dims differ from M1");
    assert_eq!(
        reloaded.list()[1],
        ("Mine".into(), StyleKind::Custom, Some(p.clone()))
    );

    assert!(reloaded.remove("M1").is_err(), "builtin protected");
    assert!(reloaded.remove("Nope").is_err());
    reloaded.remove("Mine").unwrap();
    assert!(!p.exists() && reloaded.get("Mine").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reload_does_not_lose_concurrent_imports() {
    const N: usize = 20;
    const FILLER: usize = 30;
    const RELOAD_PAUSE: std::time::Duration = std::time::Duration::from_millis(1);
    let dir = std::env::temp_dir().join(format!("st-reload-{}", uuid::Uuid::new_v4()));
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(dir.clone());
    let custom = dir.join("custom");
    std::fs::create_dir_all(dir.join("voice_styles")).unwrap();
    std::fs::write(dir.join("voice_styles/M1.json"), style_json(3).to_string()).unwrap();
    // Many existing files make each reload's disk read slow, widening the race window.
    std::fs::create_dir_all(&custom).unwrap();
    for i in 0..FILLER {
        std::fs::write(custom.join(format!("f{i}.json")), style_json(3).to_string()).unwrap();
    }
    let store = StyleStore::load(&dir, &custom).unwrap();
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            struct Done<'a>(&'a std::sync::atomic::AtomicBool);
            impl Drop for Done<'_> {
                fn drop(&mut self) {
                    self.0.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
            let _done = Done(&done);
            for i in 0..N {
                let name = format!("v{i}");
                store.import(&custom, &name, &style_json(3), false).unwrap();
                // A stale reload replacing the map right after the import loses it here.
                for _ in 0..N {
                    assert!(store.get(&name).is_some(), "{name} lost");
                    std::thread::yield_now();
                }
            }
        });
        s.spawn(|| {
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                store.reload(&dir, &custom).unwrap();
                // A real pause: without it this thread re-takes the (unfair) lock at once and can starve the importer for minutes.
                std::thread::sleep(RELOAD_PAUSE);
            }
        });
    });
    for i in 0..N {
        assert!(store.get(&format!("v{i}")).is_some(), "v{i} lost");
    }
}
