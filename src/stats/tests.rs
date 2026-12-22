use super::sample;

#[test]
fn own_process_has_footprint() {
    let s = sample(std::process::id()).unwrap();
    assert!(s.footprint_mb > 0.0);
    assert_eq!(s.cpu_pct, 0.0);
    let busy = std::time::Instant::now();
    while busy.elapsed().as_millis() < 50 {}
    assert!(sample(std::process::id()).unwrap().cpu_pct > 0.0);
}

#[test]
fn spawned_child_is_measured() {
    let mut c = std::process::Command::new("sleep")
        .arg("5")
        .spawn()
        .unwrap();
    let s = sample(c.id());
    c.kill().unwrap();
    c.wait().unwrap();
    assert!(s.unwrap().footprint_mb > 0.0);
    assert!(sample(c.id()).is_none());
}
