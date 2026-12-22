use super::*;
use crate::preprocess::UnicodeIndexer;

#[test]
fn off_only_normalizes_to_nfc_and_on_applies_rules() {
    assert_eq!(apply(false, "a@b e\u{301}", "en"), "a@b \u{e9}");
    let on = apply(true, "a@b e\u{301}", "en");
    assert!(on.contains(" at ") && on.contains('\u{e9}'), "{on}");
}

/// Id = codepoint for alphanumerics, space and `.!?'"<>/`; everything else unsupported.
fn ascii_ix() -> UnicodeIndexer {
    UnicodeIndexer(
        (0..128u8)
            .map(|c| match c as char {
                c if c.is_ascii_alphanumeric() || " .!?'\"<>/".contains(c) => c as i64,
                _ => -1,
            })
            .collect(),
    )
}

fn decode(ids: &[i64]) -> String {
    ids.iter().map(|&i| i as u8 as char).collect()
}

#[test]
fn encode_raw_keeps_digits_cleans_text_and_adds_final_dot() {
    let ix = ascii_ix();
    let raw = |t| encode_raw(t, "en", &ix).map(|v| decode(&v));
    assert_eq!(raw("pay 5 now").as_deref(), Some("<en>pay 5 now.</en>"));
    assert_eq!(raw("a\u{e9}  b!").as_deref(), Some("<en>ae b!</en>"));
    assert_eq!(raw("a ~ b").as_deref(), Some("<en>a b.</en>"));
    assert_eq!(raw("say ''hi''").as_deref(), Some("<en>say 'hi'</en>"));
    assert_eq!(raw("~ ! ?"), None);
    assert_eq!(raw(""), None);
    // The rules would spell "a@b" out; the raw path does not (nor does it expand 5).
    assert_ne!(
        encode_with(true, "5 a@b", "en", &ix),
        encode_with(false, "5 a@b", "en", &ix)
    );
}

#[test]
fn supertonic_rules_can_be_switched_off() {
    assert!(crate::engine_spec::supertonic_spec().rules_optional);
}

#[test]
fn encode_raw_keeps_digits_apart_in_fractions_and_superscripts() {
    let ix = ascii_ix();
    let raw = |t| encode_raw(t, "en", &ix).map(|v| decode(&v));
    assert_eq!(raw("1\u{bd} kg").as_deref(), Some("<en>1 1 2 kg.</en>"));
    assert_eq!(raw("2\u{b2}").as_deref(), Some("<en>2 2.</en>"));
}
