//! Validation of everything a client sends about a cloned voice (the trust boundary).
use std::io::Cursor;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::api::error::ApiError;

pub const MAX_UPLOAD_BYTES: usize = 10 * 1024 * 1024;
pub const REF_SAMPLE_RATE: u32 = 24_000;
pub const MIN_REF_SECS: usize = 2;
pub const MAX_REF_SECS: usize = 30;
const MAX_NAME_CHARS: usize = 80;
const MAX_REF_TEXT_CHARS: usize = 500;
pub const MAX_NOTES_CHARS: usize = 1000;
const MAX_ID_LEN: usize = 40;
const SLUG_MAX_LEN: usize = 30;
const SUFFIX_LEN: usize = 6;
const SECS_PER_DAY: u64 = 86_400;
const MAX_INT_BITS: u16 = 32;
const SECS_PER_HOUR: u64 = 3600;
const SECS_PER_MIN: u64 = 60;
// Civil-from-days (Hinnant): the Gregorian calendar repeats every 400 years (146 097 days).
const UNIX_EPOCH_SHIFT_DAYS: i64 = 719_468;
const DAYS_PER_ERA: i64 = 146_097;
const DAYS_PER_YEAR: i64 = 365;
const DAYS_PER_4Y: i64 = 1460;
const DAYS_PER_100Y: i64 = 36_524;
const YEARS_PER_ERA: i64 = 400;
const MARCH_BASED_MONTH_SHIFT: i64 = 9;
const MARCH_BASED_JAN: i64 = 10;
const LEAP_YEARS_PER_100Y: i64 = 4;
const CENTURY: i64 = 100;
const MONTH_CYCLE_DAYS: i64 = 153; // 5 months of the March-based year (31+30+31+30+31)
const MONTH_CYCLE_STEP: i64 = 5;
const MONTH_CYCLE_OFFSET: i64 = 2;
const MARCH: i64 = 3;
const FEBRUARY: i64 = 2;

/// `^[a-z0-9-]{1,40}$`: checked before an id touches the filesystem (no path traversal).
pub fn valid_id(id: &str) -> bool {
    (1..=MAX_ID_LEN).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// `multiline`: line breaks and tabs are allowed; other control characters never are
/// (a NUL would break the C string an engine builds from it).
fn trimmed(
    label: &str,
    s: &str,
    max: usize,
    required: bool,
    multiline: bool,
) -> Result<String, ApiError> {
    let s = s.trim();
    if s.chars()
        .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\r' | '\t')))
    {
        return Err(ApiError::bad_request(format!(
            "{label} must not contain control characters"
        )));
    }
    if required && s.is_empty() {
        return Err(ApiError::bad_request(format!("{label} must not be empty")));
    }
    if s.chars().count() > max {
        return Err(ApiError::bad_request(format!(
            "{label} must be at most {max} characters"
        )));
    }
    Ok(s.to_string())
}

pub fn name(s: &str) -> Result<String, ApiError> {
    trimmed("name", s, MAX_NAME_CHARS, true, false)
}

/// `required`: the engine reads the transcript (`EngineSpec::clone_needs_text`).
pub fn ref_text(s: &str, required: bool) -> Result<String, ApiError> {
    trimmed("ref_text", s, MAX_REF_TEXT_CHARS, required, true)
}

pub fn notes(s: &str) -> Result<String, ApiError> {
    trimmed("notes", s, MAX_NOTES_CHARS, false, true)
}

/// `slug-xxxxxx`: lowercase ASCII slug of the name plus a short random suffix.
pub fn new_id(name: &str) -> String {
    let mut slug = String::new();
    for c in name.to_lowercase().chars() {
        let c = if c.is_ascii_alphanumeric() { c } else { '-' };
        if c != '-' || !(slug.is_empty() || slug.ends_with('-')) {
            slug.push(c);
        }
    }
    slug.truncate(SLUG_MAX_LEN);
    let slug = slug.trim_end_matches('-');
    let slug = if slug.is_empty() { "voice" } else { slug };
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    format!("{slug}-{}", &suffix[..SUFFIX_LEN])
}

/// 24 kHz mono WAV of 2-30 s (any PCM/float sample format hound reads) as f32 samples.
pub fn parse_wav(bytes: &[u8]) -> Result<Vec<f32>, ApiError> {
    if bytes.len() > MAX_UPLOAD_BYTES {
        return Err(ApiError::bad_request("audio is larger than 10 MB"));
    }
    let bad = |e: hound::Error| ApiError::bad_request(format!("not a readable WAV file: {e}"));
    let mut r = hound::WavReader::new(Cursor::new(bytes)).map_err(bad)?;
    let spec = r.spec();
    if spec.sample_rate != REF_SAMPLE_RATE || spec.channels != 1 {
        return Err(ApiError::bad_request(format!(
            "audio must be {REF_SAMPLE_RATE} Hz mono (got {} Hz, {} channels)",
            spec.sample_rate, spec.channels
        )));
    }
    let pcm: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            if !(1..=MAX_INT_BITS).contains(&spec.bits_per_sample) {
                return Err(ApiError::bad_request("unsupported bits per sample"));
            }
            let scale = (1u64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>()
                .map(|s| s.map(|v| v as f32 / scale))
                .collect()
        }
    }
    .map_err(bad)?;
    if pcm.iter().any(|v| !v.is_finite()) {
        return Err(ApiError::bad_request("audio contains non-finite samples"));
    }
    let secs = pcm.len() / REF_SAMPLE_RATE as usize;
    if secs < MIN_REF_SECS || pcm.len() > MAX_REF_SECS * REF_SAMPLE_RATE as usize {
        return Err(ApiError::bad_request(format!(
            "audio must be {MIN_REF_SECS}-{MAX_REF_SECS} seconds long"
        )));
    }
    Ok(pcm)
}

/// RFC 3339 UTC, second precision (civil-from-days, so no date crate).
pub fn now_rfc3339() -> String {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    rfc3339(t.as_secs())
}

/// `secs` since the Unix epoch as RFC 3339 UTC.
pub fn rfc3339(secs: u64) -> String {
    let (days, rem) = (secs / SECS_PER_DAY, secs % SECS_PER_DAY);
    let z = days as i64 + UNIX_EPOCH_SHIFT_DAYS;
    let era = z / DAYS_PER_ERA;
    let doe = z - era * DAYS_PER_ERA;
    let yoe =
        (doe - doe / DAYS_PER_4Y + doe / DAYS_PER_100Y - doe / (DAYS_PER_ERA - 1)) / DAYS_PER_YEAR;
    let doy = doe - (DAYS_PER_YEAR * yoe + yoe / LEAP_YEARS_PER_100Y - yoe / CENTURY);
    let mp = (MONTH_CYCLE_STEP * doy + MONTH_CYCLE_OFFSET) / MONTH_CYCLE_DAYS;
    let day = doy - (MONTH_CYCLE_DAYS * mp + MONTH_CYCLE_OFFSET) / MONTH_CYCLE_STEP + 1;
    let month = if mp < MARCH_BASED_JAN {
        mp + MARCH
    } else {
        mp - MARCH_BASED_MONTH_SHIFT
    };
    let year = yoe + era * YEARS_PER_ERA + i64::from(month <= FEBRUARY);
    let (h, m, s) = (
        rem / SECS_PER_HOUR,
        rem % SECS_PER_HOUR / SECS_PER_MIN,
        rem % SECS_PER_MIN,
    );
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_are_rejected_except_line_breaks_in_texts() {
        assert!(name("a\0b").is_err());
        assert!(name("a\nb").is_err());
        assert!(ref_text("a\0b", true).is_err());
        assert!(notes("a\u{7}b").is_err());
        assert_eq!(ref_text("a\r\n\tb", true).unwrap(), "a\r\n\tb");
        assert_eq!(notes("one\ntwo").unwrap(), "one\ntwo");
    }
}
