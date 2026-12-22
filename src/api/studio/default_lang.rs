//! The effective default language: the `default_lang` setting, else `DEFAULT_LANG`.
use super::super::AppState;

pub const KEY: &str = "default_lang";

/// The stored setting (empty means cleared).
pub fn setting(st: &AppState) -> Option<String> {
    st.jobs
        .db
        .setting(KEY)
        .ok()
        .flatten()
        .filter(|v| !v.is_empty())
}

/// `""` clears; else a language code of at least one engine (also a turned-off one).
pub fn check(st: &AppState, lang: &str) -> Result<(), String> {
    if lang.is_empty() || st.engines.iter().any(|e| e.spec().supports_lang(lang)) {
        return Ok(());
    }
    Err(format!("unsupported lang '{lang}'"))
}

impl AppState {
    /// The effective default language.
    pub fn default_lang(&self) -> String {
        let on = |l: &String| self.engines.enabled().any(|e| e.spec().supports_lang(l));
        setting(self).filter(on).unwrap_or_else(|| {
            let d = &self.config.default_lang;
            let mut on = self.engines.enabled();
            // No enabled engine speaks `DEFAULT_LANG`: the first enabled engine's own language.
            let first = on.find(|e| e.spec().supports_lang(d)).map_or_else(
                || {
                    self.engines
                        .enabled()
                        .next()?
                        .spec()
                        .languages
                        .first()
                        .map(|l| l.0.clone())
                },
                |_| Some(d.clone()),
            );
            first.unwrap_or_else(|| d.clone())
        })
    }
}
