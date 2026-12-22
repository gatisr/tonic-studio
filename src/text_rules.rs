//! Text rules for engines with a switch (`EngineSpec::rules_optional`): the scheduler passes the
//! switch to the backend (`SynthBackend::set_text_rules`), which applies them (or not).
mod raw;
pub use raw::{encode_raw, encode_with};

use unicode_normalization::UnicodeNormalization;

use crate::preprocess::{active_rules, apply_rules};

/// The active rules (when `on`), then NFC: the model reads text natively and does not normalize
/// Unicode itself.
pub fn apply(on: bool, text: &str, lang: &str) -> String {
    if on {
        apply_rules(text, lang, &active_rules().rules)
            .nfc()
            .collect()
    } else {
        text.nfc().collect()
    }
}

#[cfg(test)]
mod tests;
