//! Multilingual sentence chunker.
use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use crate::input::Book;
use crate::preprocess::{Abbreviations, active_rules, for_lang};

/// The language's `max_chunk_len` rule (for scripts that need shorter model input).
fn rule_max_len(lang: &str) -> Option<usize> {
    for_lang(&active_rules().rules, lang).find_map(|r| r.max_chunk_len)
}

/// /v1/tts chunk size when max_chunk_length is absent: the language's rule, else 300.
pub fn default_max_len(lang: &str) -> usize {
    rule_max_len(lang).unwrap_or(300)
}

impl Abbreviations {
    /// The language's and `"*"` abbreviations merged, lowercased, NFKD like the rules.
    fn of(lang: &str) -> Self {
        let rules = active_rules();
        let mut a = Self::default();
        for r in for_lang(&rules.rules, lang) {
            // Lowercase: the word before the "." is compared lowercased.
            let lower = |v: &[String]| v.iter().map(|s| s.to_lowercase()).collect::<Vec<_>>();
            a.never_end.extend(lower(&r.abbreviations.never_end));
            a.may_end.extend(lower(&r.abbreviations.may_end));
        }
        a
    }
}

/// Sentence terminator candidates; CJK full-width terminators need no trailing whitespace.
/// `“` is among the closers for German quotes („Ja.“). `؟` `۔`: Arabic-script question mark and
/// full stop; `।` `॥`: Devanagari danda and double danda.
static SENTENCE_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"[.!?…।॥؟۔]+["')\]»”’›“]*\s+|[。！？]+["')\]»”’」』]*\s*"#)
        .unwrap_or_else(|_| unreachable!())
});
static PARAGRAPH_BREAK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\n\s*\n+").unwrap_or_else(|_| unreachable!()));

/// Separators for oversize sentences, tried in order before word whitespace.
/// `، ` `؛ `: Arabic-script comma and semicolon.
const CLAUSE_SEPS: &[&str] = &[", ", "، ", "; ", "؛ ", "，", "；", "、", " — ", " – "];

/// Whether the terminator match `[start, end)` really ends a sentence.
fn is_boundary(text: &str, start: usize, end: usize, abbr: &Abbreviations) -> bool {
    let mark = text[start..end].trim_end();
    let next_lower = text[end..].chars().next().is_some_and(char::is_lowercase);
    if mark != "." {
        // `“Why?” she asked.`: a closing quote followed by lowercase continues the sentence.
        let quoted = !mark
            .trim_start_matches(['.', '!', '?', '…', '।', '॥', '؟', '۔'])
            .is_empty();
        return !(quoted && next_lower);
    }
    let word = text[..start]
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or("")
        .trim_start_matches(|c: char| !c.is_alphanumeric());
    // Before NFKD: "Š" decomposes into two chars but is still one initial. Uppercase only:
    // Spanish "y." or Korean "끝." are words that end a sentence.
    let mut chars = word.chars();
    let is_initial = chars.next().is_some_and(char::is_uppercase) && chars.next().is_none();
    let word: String = word.to_lowercase().nfkd().collect(); // the rules are NFKD
    if is_initial || abbr.never_end.contains(&word) {
        return false;
    }
    let is_ordinal = !word.is_empty() && word.chars().all(|c| c.is_ascii_digit());
    if is_ordinal || abbr.may_end.contains(&word) {
        return !next_lower;
    }
    true
}

/// Split text into whitespace-normalized sentences.
fn sentences(text: &str, abbr: &Abbreviations) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut push = |s: &str| {
        let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if !s.is_empty() {
            out.push(s);
        }
    };
    for m in SENTENCE_END.find_iter(text) {
        if is_boundary(text, m.start(), m.end(), abbr) {
            push(&text[start..m.end()]);
            start = m.end();
        }
    }
    push(&text[start..]);
    out
}

/// Greedily join pieces with spaces: grow up to `target`, or up to `max` while still below `min`.
fn pack(pieces: Vec<String>, min: usize, target: usize, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0;
    for p in pieces {
        let len = p.chars().count();
        let combined = cur_len + 1 + len;
        if cur.is_empty() {
            (cur, cur_len) = (p, len);
        } else if combined <= target || (cur_len < min && combined <= max) {
            cur.push(' ');
            cur.push_str(&p);
            cur_len = combined;
        } else {
            out.push(std::mem::replace(&mut cur, p));
            cur_len = len;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Split one sentence into pieces of at most `max` chars: clauses, then words, then hard cuts.
fn split_long(s: &str, max: usize, level: usize) -> Vec<String> {
    if s.chars().count() <= max {
        return vec![s.to_string()];
    }
    let pieces: Vec<String> = match CLAUSE_SEPS.get(level) {
        Some(sep) if s.contains(sep) => s
            .split_inclusive(sep)
            .flat_map(|part| split_long(part.trim(), max, level + 1))
            .collect(),
        Some(_) => return split_long(s, max, level + 1),
        None if s.contains(char::is_whitespace) => s
            .split_whitespace()
            .flat_map(|w| split_long(w, max, level))
            .collect(),
        None => {
            let chars: Vec<char> = s.chars().collect();
            return chars.chunks(max).map(String::from_iter).collect();
        }
    };
    pack(pieces, max, max, max)
}

/// Sentences of `text`, each at most `max` chars.
fn pieces(text: &str, max: usize, abbr: &Abbreviations) -> Vec<String> {
    sentences(text, abbr)
        .iter()
        .flat_map(|s| split_long(s, max, 0))
        .collect()
}

/// Split arbitrary text into sentence-aware chunks of at most `max_len` chars (for /v1/tts).
pub fn split_for_tts(text: &str, lang: &str, max_len: usize) -> Vec<String> {
    let max = max_len.max(1);
    pack(pieces(text, max, &Abbreviations::of(lang)), max, max, max)
}

#[derive(Debug, Clone, PartialEq)]
pub struct BookChunk {
    pub chapter_idx: usize,
    pub text: String,
    /// 300 inside paragraph, 700 at paragraph end, 1400 at chapter end.
    pub pause_after_ms: u32,
}

/// Chunk a whole book: target 250–360 chars, max 420 (or the language's `max_chunk_len`).
/// Chapters with no text produce no chunks (but chapter_idx keeps the book's chapter index).
pub fn chunk_book(book: &Book, lang: &str) -> Vec<BookChunk> {
    let (min, target, max) = rule_max_len(lang).map_or((250, 360, 420), |n| (n, n, n));
    let abbr = Abbreviations::of(lang);
    let mut out = Vec::new();
    for (chapter_idx, chapter) in book.chapters.iter().enumerate() {
        let chapter_start = out.len();
        for para in PARAGRAPH_BREAK.split(&chapter.text) {
            let chunks = pack(pieces(para, max, &abbr), min, target, max);
            let last = chunks.len().saturating_sub(1);
            out.extend(chunks.into_iter().enumerate().map(|(i, text)| BookChunk {
                chapter_idx,
                text,
                pause_after_ms: if i == last { 700 } else { 300 },
            }));
        }
        if out.len() > chapter_start
            && let Some(c) = out.last_mut()
        {
            c.pause_after_ms = 1400;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Chapter;

    fn book(chapters: &[&str]) -> Book {
        Book {
            title: "T".into(),
            author: None,
            lang: None,
            chapters: chapters
                .iter()
                .map(|t| Chapter {
                    title: "C".into(),
                    text: t.to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn latvian_abbreviations() {
        let s = sentences(
            "Piem., plkst. 14.00 1. nodaļā apskatīsim 20. gs. notikumus 5 tūkst. dalībnieku utt. Tas ir svarīgi.",
            &Abbreviations::of("lv"),
        );
        assert_eq!(s.len(), 2, "{s:?}");
        assert!(s[0].ends_with("utt."));
        assert_eq!(s[1], "Tas ir svarīgi.");
    }

    #[test]
    fn english_abbreviations() {
        let s = sentences(
            "Mr. Smith met Dr. Jones at 5 St. James Ave. yesterday. Then he left.",
            &Abbreviations::of("en"),
        );
        assert_eq!(
            s,
            [
                "Mr. Smith met Dr. Jones at 5 St. James Ave. yesterday.",
                "Then he left."
            ]
        );
    }

    #[test]
    fn initials_and_terminators() {
        let s = sentences(
            "Rakstnieks J. Š. Bērziņš ieradās! Vai? Jā… \"Labi.\" Beigas",
            &Abbreviations::of("lv"),
        );
        assert_eq!(
            s,
            [
                "Rakstnieks J. Š. Bērziņš ieradās!",
                "Vai?",
                "Jā…",
                "\"Labi.\"",
                "Beigas"
            ]
        );
    }

    #[test]
    fn lowercase_and_caseless_single_letters_end_sentences() {
        assert_eq!(
            sentences(
                "Vino él y. Luego J. Pérez. 끝. 네",
                &Abbreviations::of("es")
            ),
            ["Vino él y.", "Luego J. Pérez.", "끝.", "네"]
        );
    }

    #[test]
    fn arabic_and_devanagari_terminators() {
        assert_eq!(
            sentences("كيف حالك؟ أنا بخير۔ ठीक है॥ हाँ", &Abbreviations::of("ar")),
            ["كيف حالك؟", "أنا بخير۔", "ठीक है॥", "हाँ"]
        );
        let ar = split_for_tts("كلمة أولى، كلمة ثانية؛ كلمة ثالثة", "ar", 20);
        assert_eq!(ar, ["كلمة أولى،", "كلمة ثانية؛", "كلمة ثالثة"]);
    }

    #[test]
    fn cjk_terminators() {
        assert_eq!(
            sentences("今日は。明日は？はい", &Abbreviations::of("ja")),
            ["今日は。", "明日は？", "はい"]
        );
    }

    #[test]
    fn typographic_quotes_and_cjk_commas() {
        let en = Abbreviations::of("en");
        assert_eq!(
            sentences(
                "He said “Stop.” Then left. “Why?” she asked. „Ja.“ Gut.",
                &en
            ),
            [
                "He said “Stop.”",
                "Then left.",
                "“Why?” she asked.",
                "„Ja.“",
                "Gut."
            ]
        );
        let ja = split_for_tts(&"長い文の部分、".repeat(30), "ja", 20);
        assert!(ja.iter().all(|c| c.ends_with('、')));
    }

    #[test]
    fn long_sentence_splits_on_commas() {
        let text =
            "Pirmais teikuma gabals ir šeit, otrais gabals seko tam, trešais gabals noslēdz.";
        let chunks = split_for_tts(text, "lv", 40);
        assert_eq!(
            chunks,
            [
                "Pirmais teikuma gabals ir šeit,",
                "otrais gabals seko tam,",
                "trešais gabals noslēdz."
            ]
        );
    }

    #[test]
    fn no_chunk_exceeds_max() {
        let mut text = String::new();
        for i in 0..400 {
            text.push_str(&format!("Vārds{i} ūdens šķērsoja ceļu"));
            text.push_str(match i % 7 {
                0 => ". ",
                1 => ", ",
                2 => "; ",
                3 => " — ",
                4 => "\n\n",
                5 => "ŽžŽžŽžŽžŽžŽžŽžŽžŽžŽžŽžŽžŽžŽžŽžŽž ",
                _ => " ",
            });
        }
        text.push_str(&"漢".repeat(500));
        for max in [10, 25, 120, 300] {
            let chunks = split_for_tts(&text, "lv", max);
            assert!(chunks.iter().all(|c| {
                let n = c.chars().count();
                n > 0 && n <= max && c.trim() == c
            }));
        }
        for lang in ["lv", "ja"] {
            let limit = if lang == "ja" { 120 } else { 420 };
            let chunks = chunk_book(&book(&[&text]), lang);
            assert!(
                chunks
                    .iter()
                    .all(|c| !c.text.is_empty() && c.text.chars().count() <= limit)
            );
        }
    }

    #[test]
    fn pauses_and_chapter_indices() {
        let chunks = chunk_book(
            &book(&["Viens. Divi.\n\n  \nTrīs.", "", "  \n\n ", "Četri."]),
            "lv",
        );
        let got: Vec<_> = chunks
            .iter()
            .map(|c| (c.chapter_idx, c.text.as_str(), c.pause_after_ms))
            .collect();
        assert_eq!(
            got,
            [
                (0, "Viens. Divi.", 700),
                (0, "Trīs.", 1400),
                (3, "Četri.", 1400)
            ]
        );
    }

    #[test]
    fn packing_targets_and_within_paragraph_pause() {
        let para = "Šis ir diezgan garš teikums ar vairākiem vārdiem iekšā. ".repeat(20);
        let chunks = chunk_book(&book(&[&para]), "lv");
        assert!(chunks.len() > 1);
        assert!(
            chunks[..chunks.len() - 1]
                .iter()
                .all(|c| c.pause_after_ms == 300 && (250..=420).contains(&c.text.chars().count()))
        );
        assert_eq!(chunks.last().map(|c| c.pause_after_ms), Some(1400));
    }

    #[test]
    fn ko_ja_limit_120() {
        let text = "これは長い日本語の文です。".repeat(30);
        for lang in ["ja", "ko"] {
            let chunks = chunk_book(&book(&[&text]), lang);
            assert!(chunks.len() > 1);
            assert!(chunks.iter().all(|c| c.text.chars().count() <= 120));
        }
        assert_eq!(default_max_len("ko"), 120);
    }
}
