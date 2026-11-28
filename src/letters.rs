//! Letter-by-letter reading of acronyms and standalone letters ("FBI" → "eff bee eye", "x" →
//! "ex"), driven by `"letters"` in `src/normalizers.json`. Runs after the language's regex and
//! number rules, so units ("5 l") and digits ("A4" → "A four") are already words.
//!
//! A word is spelled when it is a single letter, or all caps with no vowel ("BBC", "HTML"), or
//! all caps with at most `max_len` letters ("FBI", "EU") — unless it matches `keep`, is glued to
//! a neighbour by a dot ("e.g.", "www.x.com"), or sits in shouted text: a run of adjacent all-caps
//! words that all have vowels ("ABOUT US"). A word with a letter missing from `names` is kept.
use std::collections::HashMap;
use std::sync::LazyLock;

use regex::{Match, Regex};
use serde::Deserialize;
use unicode_normalization::char::is_combining_mark;

/// A letter plus its combining marks (NFKD text: "Š" is "S" + U+030C).
static WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\p{L}[\p{L}\p{M}]*").unwrap_or_else(|_| unreachable!()));

#[derive(Deserialize)]
#[serde(deny_unknown_fields)] // a typo in a user-edited rule is an error, not silently ignored
pub struct Letters {
    /// Lowercase letter → spoken name.
    names: HashMap<String, String>,
    /// Base letters that make a word pronounceable; caps words without them are always spelled.
    vowels: String,
    /// Longest all-caps word with a vowel that is still spelled ("CSDD" yes, "IEVADS" no).
    max_len: usize,
    /// Words never spelled, matched whole and case-sensitively (regex alternatives).
    #[serde(deserialize_with = "whole_words")]
    keep: Regex,
}

fn whole_words<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Regex, D::Error> {
    let alternatives: Vec<String> = Deserialize::deserialize(d)?;
    Regex::new(&format!("^(?:{})$", alternatives.join("|"))).map_err(serde::de::Error::custom)
}

struct Word<'t> {
    m: Match<'t>,
    /// Lowercase letters, each with its combining marks.
    letters: Vec<String>,
    caps: bool,
    vowel: bool,
}

/// Part of a word: also combining marks (NFKD text: "ā" is "a" + U+0304).
pub fn wordy(c: char) -> bool {
    c.is_alphanumeric() || is_combining_mark(c)
}

/// Touches a digit, or another word through a dot: `near` is the adjacent char, `far` the next.
fn glued(mut side: impl Iterator<Item = char>) -> bool {
    let (near, far) = (side.next(), side.next());
    near.is_some_and(wordy) || (near == Some('.') && far.is_some_and(wordy))
}

impl Letters {
    pub fn spell(&self, text: &str) -> String {
        let words: Vec<Word> = WORD.find_iter(text).map(|m| self.word(m)).collect();
        let adjacent =
            |a: &Word, b: &Word| a.caps && b.caps && text[a.m.end()..b.m.start()].trim().is_empty();
        let (mut out, mut last) = (String::new(), 0);
        for run in words.chunk_by(adjacent) {
            let shouted = run.len() > 1 && run.iter().all(|w| w.vowel);
            for w in run {
                if let Some(spoken) = self.spoken(text, w, shouted) {
                    out.push_str(&text[last..w.m.start()]);
                    out.push_str(&spoken);
                    last = w.m.end();
                }
            }
        }
        out.push_str(&text[last..]);
        out
    }

    fn word<'t>(&self, m: Match<'t>) -> Word<'t> {
        let mut letters: Vec<String> = Vec::new();
        for c in m.as_str().chars() {
            match letters.last_mut() {
                Some(l) if is_combining_mark(c) => l.push(c),
                _ => letters.push(c.to_lowercase().collect()),
            }
        }
        let vowel = letters
            .iter()
            .any(|l| l.starts_with(|c| self.vowels.contains(c)));
        let caps = !m.as_str().chars().any(char::is_lowercase);
        Word {
            m,
            letters,
            caps,
            vowel,
        }
    }

    fn spoken(&self, text: &str, w: &Word, shouted: bool) -> Option<String> {
        let n = w.letters.len();
        let spell = (n == 1 || w.caps) && (!w.vowel || (n <= self.max_len && !shouted));
        if !spell
            || self.keep.is_match(w.m.as_str())
            || glued(text[..w.m.start()].chars().rev())
            || glued(text[w.m.end()..].chars())
        {
            return None;
        }
        let names: Option<Vec<&str>> = w
            .letters
            .iter()
            .map(|l| self.names.get(l).map(String::as_str))
            .collect();
        names.map(|n| n.join(" "))
    }
}
