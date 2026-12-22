//! Process footprint + CPU % for any pid (macOS: `proc_pid_rusage`; Linux: `/proc`).
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

const BYTES_PER_MB: f64 = 1024.0 * 1024.0;
#[cfg(target_os = "linux")]
const NS_PER_SEC: u64 = 1_000_000_000;
/// Positions of utime/stime among the `/proc/<pid>/stat` fields after the command name.
#[cfg(target_os = "linux")]
const UTIME_IDX: usize = 11;
#[cfg(target_os = "linux")]
const STIME_IDX: usize = 12;

#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub footprint_mb: f64,
    /// % of one core since the previous call for this pid; 0 on the first call.
    pub cpu_pct: f64,
}

const PERCENT: f64 = 100.0;

/// Previous (cpu_ns, time) per pid. shortcut: never pruned, a few entries per run.
static PREV: Mutex<Option<HashMap<u32, (u64, Instant)>>> = Mutex::new(None);

/// `None` when the process does not exist (or cannot be read).
pub fn sample(pid: u32) -> Option<Sample> {
    let (bytes, cpu_ns) = raw(pid)?;
    let now = Instant::now();
    let mut guard = PREV.lock().ok()?;
    let prev = guard
        .get_or_insert_with(HashMap::new)
        .insert(pid, (cpu_ns, now));
    let cpu_pct = prev.map_or(0.0, |(c0, t0)| {
        let wall = now.duration_since(t0).as_nanos().max(1) as f64;
        PERCENT * cpu_ns.saturating_sub(c0) as f64 / wall
    });
    Some(Sample {
        footprint_mb: bytes as f64 / BYTES_PER_MB,
        cpu_pct,
    })
}

/// (footprint bytes, cumulative cpu ns).
#[cfg(target_os = "macos")]
#[allow(deprecated)] // libc nudges to mach2; not worth a dependency
fn raw(pid: u32) -> Option<(u64, u64)> {
    let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    let mut tb = libc::mach_timebase_info { numer: 0, denom: 0 };
    // SAFETY: both out-pointers are valid for the duration of the calls.
    let ok = unsafe {
        libc::proc_pid_rusage(
            pid as i32,
            libc::RUSAGE_INFO_V4,
            &mut info as *mut _ as *mut libc::rusage_info_t,
        ) == 0
            && libc::mach_timebase_info(&mut tb) == 0
    };
    if !ok || tb.denom == 0 {
        return None;
    }
    let ticks = info.ri_user_time.saturating_add(info.ri_system_time);
    let ns = (ticks as u128 * tb.numer as u128 / tb.denom as u128) as u64;
    Some((info.ri_phys_footprint, ns))
}

#[cfg(target_os = "linux")]
fn raw(pid: u32) -> Option<(u64, u64)> {
    // SAFETY: sysconf has no preconditions.
    let (page, hz) = unsafe {
        (
            libc::sysconf(libc::_SC_PAGESIZE),
            libc::sysconf(libc::_SC_CLK_TCK),
        )
    };
    let (page, hz) = (u64::try_from(page).ok()?, u64::try_from(hz).ok()?.max(1));
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let resident: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Fields after the last ')' (comm may contain spaces): state is 1st, utime 12th, stime 13th.
    let rest: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let ticks =
        rest.get(UTIME_IDX)?.parse::<u64>().ok()? + rest.get(STIME_IDX)?.parse::<u64>().ok()?;
    Some((resident * page, ticks * NS_PER_SEC / hz))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn raw(_pid: u32) -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests;
