//! Supertonic text encoding without the rules: what `tonic_text::preprocess::encode` does minus
//! the rules (those stay the only thing the switch turns off).
use unicode_normalization::UnicodeNormalization;

use crate::preprocess::{UnicodeIndexer, encode};

/// Characters after which no final "." is added (same set as tonic-text's `normalize_text`).
const ENDINGS: [char; 25] = [
    '.', '!', '?', ';', ':', ',', '\'', '"', ')', ']', '}', '。', '」', '』', '】', '〉', '》',
    '›', '»', '।', '॥', '؟', '۔', '،', '؛',
];

/// [`encode`] when `rules`, else [`encode_raw`].
pub fn encode_with(rules: bool, text: &str, lang: &str, ix: &UnicodeIndexer) -> Option<Vec<i64>> {
    if rules {
        encode(text, lang, ix)
    } else {
        encode_raw(text, lang, ix)
    }
}

/// tonic-text's pre-NFKD steps (digit/fraction fixes, emoji), NFKD, quote dedup, unsupported chars to spaces, whitespace collapse, a final "." when needed,
/// `<lang>` wrap, ids. `None`: nothing pronounceable.
pub fn encode_raw(text: &str, lang: &str, ix: &UnicodeIndexer) -> Option<Vec<i64>> {
    let text = crate::preprocess::apply_rules(text, lang, &Default::default());
    let mut t = String::with_capacity(text.len());
    for c in text.nfkd() {
        if matches!(c, '"' | '\'' | '`') && t.ends_with(c) {
            continue;
        }
        t.push(if ix.supports(c) { c } else { ' ' });
    }
    let mut t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if !t.chars().any(char::is_alphanumeric) {
        return None;
    }
    if !t.ends_with(ENDINGS) && ix.supports('.') {
        t.push('.');
    }
    Some(
        format!("<{lang}>{t}</{lang}>")
            .chars()
            .filter_map(|c| ix.id(c))
            .collect(),
    )
}
