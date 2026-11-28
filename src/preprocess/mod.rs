//! Text preprocessing ported from supertonic-py v1.3.1 `core.py`, plus per-language
//! rules (`normalizers.json`: replacements, regexes, number words) added by tonic-studio.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use crate::letters::Letters;
use crate::numbers::Numbers;

pub const LANGS: &[&str] = &[
    "ar", "bg", "cs", "da", "de", "el", "en", "es", "et", "fi", "fr", "hi", "hr", "hu", "id", "it",
    "ja", "ko", "lt", "lv", "nl", "pl", "pt", "ro", "ru", "sk", "sl", "sv", "tr", "uk", "vi", "na",
];

pub fn is_supported_lang(lang: &str) -> bool {
    LANGS.contains(&lang)
}

/// `unicode_indexer.json`: index = codepoint, value = token id (or -1 when unsupported).
#[derive(Debug, Clone)]
pub struct UnicodeIndexer(pub Vec<i64>);

impl UnicodeIndexer {
    pub fn from_json(json: &str) -> anyhow::Result<Self> {
        let v: Vec<i64> = serde_json::from_str(json)?;
        anyhow::ensure!(!v.is_empty(), "unicode indexer is empty");
        Ok(Self(v))
    }

    /// Token id of `ch`, or `None` if the model doesn't support it.
    pub fn id(&self, ch: char) -> Option<i64> {
        self.0.get(ch as usize).copied().filter(|&i| i >= 0)
    }

    /// True if `ch` maps to a valid (>= 0) id.
    pub fn supports(&self, ch: char) -> bool {
        self.id(ch).is_some()
    }
}

fn is_emoji(c: char) -> bool {
    matches!(c,
        '\u{1F600}'..='\u{1F64F}' | '\u{1F300}'..='\u{1F5FF}' | '\u{1F680}'..='\u{1F6FF}'
        | '\u{1F700}'..='\u{1F77F}' | '\u{1F780}'..='\u{1F7FF}' | '\u{1F800}'..='\u{1F8FF}'
        | '\u{1F900}'..='\u{1F9FF}' | '\u{1FA00}'..='\u{1FA6F}' | '\u{1FA70}'..='\u{1FAFF}'
        | '\u{2600}'..='\u{26FF}' | '\u{2700}'..='\u{27BF}' | '\u{1F1E6}'..='\u{1F1FF}')
}

/// Per-language text rules from `src/normalizers.json` (or its runtime override
/// `{DATA_DIR}/normalizers.json`):
/// `{"<lang>" | "*": {"replace": [[from, to]], "regex": [[pattern, replacement]], "numbers": {..},
/// "letters": {..}, "abbreviations": {..}, "chapter_words": [..], "max_chunk_len": n, "sample": ".."}}`.
/// Order: the language's `replace`, its `regex` (abbreviations, dates, units →
/// words and digits), its `numbers` (digits → words, see `numbers.rs`), its `letters` (acronyms
/// and lone letters → letter names, see `letters.rs`; last so units and digits are already words
/// and number agreement never sees a letter name), then the shared `"*"` rules (symbols, quotes,
/// space before punctuation). The rest steers the chunker and the Studio: `abbreviations` that
/// do not end a sentence, `chapter_words` that start a heading in plain text ("Chapter 3"),
/// `max_chunk_len` (chars per model call, for scripts that need shorter input) and the preview
/// `sample` sentence. `abbreviations` merge the language's and `"*"`; `max_chunk_len` and
/// `sample` take the language's, else `"*"`; `chapter_words` of every language apply to all
/// texts (a plain-text heading's language is unknown). A rule listed twice is intentional: it
/// catches matches that overlapped the first pass (e.g. adjacent decimals "3.5 4.5"). Every string is
/// NFKD-normalized after parsing so every rule matches the decomposed text and emits what the
/// indexer expects; therefore regex character classes must not contain precomposed letters
/// (`[āē]` would decompose into a different class).
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LangRules {
    #[serde(default)]
    replace: Vec<(String, String)>,
    #[serde(default, deserialize_with = "regexes")]
    regex: Vec<(Regex, String)>,
    numbers: Option<Numbers>,
    letters: Option<Letters>,
    #[serde(default)]
    pub abbreviations: Abbreviations,
    #[serde(default)]
    pub chapter_words: Vec<String>,
    pub max_chunk_len: Option<usize>,
    pub sample: Option<String>,
}

/// Lowercase abbreviations (without the final dot) for sentence splitting.
#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Abbreviations {
    /// Introduce something (a name, number, example): never end a sentence ("dr", "piem").
    #[serde(default)]
    pub never_end: Vec<String>,
    /// May end a sentence: split only when the next word is not lowercase ("etc", "utt").
    #[serde(default)]
    pub may_end: Vec<String>,
}

/// Rules by language code (or `"*"`).
pub type Rules = HashMap<String, LangRules>;

/// The language's rules, then the shared `"*"` ones.
pub fn for_lang<'a>(rules: &'a Rules, lang: &'a str) -> impl Iterator<Item = &'a LangRules> {
    [lang, "*"].into_iter().filter_map(|l| rules.get(l))
}

/// NFKD every string, keys included (after parsing, so `\u` escapes are normalized too).
fn nfkd_json(v: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::String(s) => Value::String(s.nfkd().collect()),
        Value::Array(a) => Value::Array(a.into_iter().map(nfkd_json).collect()),
        Value::Object(o) => Value::Object(
            o.into_iter()
                .map(|(k, v)| (k.nfkd().collect(), nfkd_json(v)))
                .collect(),
        ),
        v => v,
    }
}

fn regexes<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<(Regex, String)>, D::Error> {
    let raw: Vec<(String, String)> = serde::Deserialize::deserialize(d)?;
    raw.into_iter()
        .map(|(p, to)| {
            Regex::new(&p)
                .map(|r| (r, to))
                .map_err(serde::de::Error::custom)
        })
        .collect()
}

/// Parse and validate rules JSON (NFKD-normalized, see [`LangRules`]). Top-level keys must be
/// `"*"` or a supported language.
pub fn parse_rules(json: &str) -> Result<Rules, String> {
    let json = nfkd_json(serde_json::from_str(json).map_err(|e| e.to_string())?);
    let rules: Rules = serde_json::from_value(json).map_err(|e| e.to_string())?;
    for (k, r) in &rules {
        if k != "*" && !is_supported_lang(k) {
            return Err(format!(
                "unknown language '{k}' (use \"*\" or one of: {})",
                LANGS.join(", ")
            ));
        }
        if r.replace.iter().any(|(from, _)| from.is_empty()) {
            return Err(format!("{k}.replace: empty search string"));
        }
        if r.chapter_words.iter().any(|w| w.trim().is_empty()) {
            return Err(format!("{k}.chapter_words: empty word"));
        }
        let range = crate::config::CHUNK_LEN_RANGE;
        if r.max_chunk_len.is_some_and(|n| !range.contains(&n)) {
            return Err(format!(
                "{k}.max_chunk_len must be between {} and {}",
                range.start(),
                range.end()
            ));
        }
    }
    Ok(rules)
}

/// The rules in effect and the JSON they came from (as written, not NFKD).
pub struct ActiveRules {
    pub rules: Rules,
    pub json: serde_json::Value,
    /// From the override file (else built-in).
    pub custom: bool,
}

impl ActiveRules {
    pub fn new(json: serde_json::Value, custom: bool) -> Result<Self, String> {
        Ok(Self {
            rules: parse_rules(&json.to_string())?,
            json,
            custom,
        })
    }

    /// The rules embedded at build time (`src/normalizers.json`).
    pub fn builtin() -> Self {
        serde_json::from_str(include_str!("../normalizers.json"))
            .map_err(|e| e.to_string())
            .and_then(|json| Self::new(json, false))
            .unwrap_or_else(|e| panic!("invalid built-in normalizers.json: {e}"))
    }
}

static ACTIVE: LazyLock<RwLock<Arc<ActiveRules>>> =
    LazyLock::new(|| RwLock::new(Arc::new(ActiveRules::builtin())));

pub fn active_rules() -> Arc<ActiveRules> {
    ACTIVE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Swap the rules in effect (process-wide).
pub fn set_rules(rules: ActiveRules) {
    *ACTIVE.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(rules);
}

/// The override file: replaces the built-in rules while it exists.
pub fn rules_path(data_dir: &Path) -> PathBuf {
    data_dir.join("normalizers.json")
}

/// At startup: the override file if it exists and is valid, else the built-in rules.
pub fn load_rules(data_dir: &Path) {
    let path = rules_path(data_dir);
    let rules = match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ActiveRules::builtin(),
        read => read
            .map_err(|e| e.to_string())
            .and_then(|s| serde_json::from_str(&s).map_err(|e| e.to_string()))
            .and_then(|json| ActiveRules::new(json, true))
            .inspect(|_| tracing::info!("using custom text rules from {}", path.display()))
            .unwrap_or_else(|e| {
                tracing::warn!("ignoring {} (using built-in rules): {e}", path.display());
                ActiveRules::builtin()
            }),
    };
    set_rules(rules);
}

/// The preview sentence for `lang` (else the `"*"` one).
pub fn sample_text(lang: &str) -> Option<String> {
    for_lang(&active_rules().rules, lang).find_map(|r| r.sample.clone())
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// NFKD, emoji strip, then the language's and the shared `"*"` rules (no indexer cleanup).
pub fn apply_rules(text: &str, lang: &str, rules: &Rules) -> String {
    let mut t: String = text.nfkd().filter(|&c| !is_emoji(c)).collect();
    for r in for_lang(rules, lang) {
        for (from, to) in &r.replace {
            t = t.replace(from.as_str(), to);
        }
        for (re, to) in &r.regex {
            t = re.replace_all(&t, to.as_str()).into_owned();
        }
        if let Some(numbers) = &r.numbers {
            t = numbers.expand(&t);
        }
        if let Some(letters) = &r.letters {
            t = letters.spell(&t);
        }
    }
    t
}

/// NFKD, emoji strip, the language's replace/regex/numbers rules, the shared `"*"` rules, quote
/// dedup, unsupported chars → spaces, final "." when needed. Returns "" if nothing pronounceable
/// remains.
pub fn normalize_text(text: &str, lang: &str, indexer: &UnicodeIndexer) -> String {
    let t = apply_rules(text, lang, &active_rules().rules);
    // `(["'`])\1+` -> `\1` (Rust regex has no backreferences).
    let mut dedup = String::with_capacity(t.len());
    for c in t.chars() {
        if !(matches!(c, '"' | '\'' | '`') && dedup.ends_with(c)) {
            dedup.push(c);
        }
    }
    // Safety net: unsupported chars become spaces so -1 never reaches the model.
    let safe: String = dedup
        .chars()
        .map(|c| if indexer.supports(c) { c } else { ' ' })
        .collect();
    let mut t = collapse_ws(&safe);
    if !t.chars().any(char::is_alphanumeric) {
        return String::new();
    }
    let ends_ok = t.ends_with([
        '.', '!', '?', ';', ':', ',', '\'', '"', ')', ']', '}', '。', '」', '』', '】', '〉', '》',
        '›', '»', '।', '॥', '؟', '۔', '،', '؛',
    ]);
    if !ends_ok && indexer.supports('.') {
        t.push('.');
    }
    t
}

/// Step 9: normalize, wrap as `<lang>text</lang>`, map through indexer.
/// Returns `None` when nothing pronounceable remains (caller emits short silence).
/// Never returns a negative id.
pub fn encode(text: &str, lang: &str, indexer: &UnicodeIndexer) -> Option<Vec<i64>> {
    let t = normalize_text(text, lang, indexer);
    if t.is_empty() {
        return None;
    }
    let wrapped = format!("<{lang}>{t}</{lang}>");
    Some(wrapped.chars().filter_map(|c| indexer.id(c)).collect())
}

#[cfg(test)]
mod tests;
