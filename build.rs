//! Embeds the build date (UTC, `YYYY-MM-DD`) as `BUILD_DATE`, shown in the web UI next to the version.
//! `BUILD_DATE` from the environment wins (reproducible builds / CI).
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    println!("cargo:rerun-if-env-changed=BUILD_DATE");
    // Re-stamp whenever the sources change, not on every build.
    for p in ["src", "static", "Cargo.toml"] {
        println!("cargo:rerun-if-changed={p}");
    }
    let date = std::env::var("BUILD_DATE").unwrap_or_else(|_| {
        let days = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() / 86_400) as i64;
        civil_from_days(days)
    });
    println!("cargo:rustc-env=BUILD_DATE={date}");
}

/// Days since 1970-01-01 → `YYYY-MM-DD` (Howard Hinnant's algorithm; avoids a date crate).
fn civil_from_days(z: i64) -> String {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}
