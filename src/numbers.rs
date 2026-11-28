//! Number verbalization driven by per-language data (`"numbers"` in `src/normalizers.json`):
//! the words, endings and agreement, and the number format (separators, ordinal marks, word
//! order of tens and units, which counts take the singular). Every format field is required, so
//! no language silently inherits another's conventions; see [`Numbers`].
//!
//! Scope: two noun forms (singular/plural, picked by `count_one`) plus suffix agreement, i.e.
//! Latvian/English/German-style systems. Three-form plurals (Slavic, Lithuanian), gender agreement,
//! vigesimal French or the Arabic dual do not fit: use `replace`/`regex` rules for those.
//!
//! Word convention: a `|` marks a declinable ending (`"vien|s"`). Agreement with the next word
//! swaps that ending on the last word of a cardinal; otherwise the `|` is just removed.
use std::sync::OnceLock;

use regex::{Captures, Regex};
use serde::Deserialize;

use crate::letters::wordy;

/// Which counts take the singular noun / scale word.
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum CountOne {
    /// 1, 21, 101, ... but not 11 (Latvian, Lithuanian).
    EndsInOne,
    /// Only 1 (English, German, ...).
    ExactlyOne,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Numbers {
    /// Between integer and fraction (`","` in `3,5`; English `"."`).
    decimal_sep: String,
    /// Between thousands groups (`" "` in `10 000`; English `","`; `""` = no grouping).
    group_sep: String,
    /// Marks right after the digits that make an ordinal (`["."]` in `5. maijā`; English
    /// `["st", "nd", "rd", "th"]`).
    ordinal_marks: Vec<String>,
    /// The mark counts only before a lowercase word, so a number ending a sentence ("... 5.")
    /// stays a cardinal. `false` for marks that can't end a sentence ("5th").
    ordinal_needs_word: bool,
    /// How 21..99 are built (`"{tens} {units}"`; English `"{tens}-{units}"`, German
    /// `"{units}und{tens}"`).
    tens_units: String,
    /// Which counts take the singular (`ends_in_one` | `exactly_one`).
    count_one: CountOne,
    /// Read the fraction digit by digit ("three point one four") instead of as a number
    /// ("trīs komats četrpadsmit").
    #[serde(default)]
    fraction_digits: bool,
    /// 0..=9 (cardinal).
    units: [String; 10],
    /// 10..=19.
    teens: [String; 10],
    /// Indexed by tens digit; 0 and 1 unused.
    tens: [String; 10],
    /// Largest first; must include the hundreds (value 100).
    #[serde(deserialize_with = "scales")]
    scales: Vec<Scale>,
    /// Ordinal stems for 1..=9 (index 0 unused); teens/tens/scales use their own word as stem
    /// unless `ordinal_teens` / `ordinal_tens` give irregular ones ("twelfth", "twentieth").
    ordinal_units: [String; 10],
    ordinal_teens: Option<[String; 10]>,
    ordinal_tens: Option<[String; 10]>,
    /// Multiplier glued to a round ordinal scale stem ("div" + "tūkstoš" + ending), 2..=9.
    compound: [String; 10],
    /// Word between integer and fraction ("komats").
    decimal: String,
    /// Ordinal ending when the next word matches no agreement rule.
    ordinal_default: String,
    /// Endings chosen by the next word's suffix; the first matching row wins (longer suffixes
    /// first).
    #[serde(default)]
    agreement: Vec<Agreement>,
    /// Next words that never trigger agreement (conjunctions, verbs, ...).
    #[serde(default)]
    not_nouns: Vec<String>,
    #[serde(skip)]
    re: OnceLock<Regex>,
}

#[derive(Deserialize)]
struct Agreement {
    /// Suffix of the following word.
    suffix: String,
    /// Ordinal ending ("pirm" + "ajā").
    ordinal: String,
    /// Cardinal ending for counts ending in 1 (not 11) / for other counts.
    one: String,
    many: String,
}

#[derive(Deserialize)]
struct Scale {
    value: u64,
    /// Count of exactly 1, alone ("tūkstotis") / followed by more words ("tūkstoš").
    one: String,
    one_followed: String,
    /// After counts ending in 1 but not 11 ("divdesmit viens tūkstotis"); else `plural`.
    singular: String,
    plural: String,
    ordinal: String,
}

/// Values >= 100, largest first: smaller or unordered ones would divide by zero or recurse forever.
fn scales<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Scale>, D::Error> {
    let scales: Vec<Scale> = Deserialize::deserialize(d)?;
    let ok =
        scales.iter().all(|s| s.value >= 100) && scales.windows(2).all(|w| w[0].value > w[1].value);
    if !ok {
        return Err(serde::de::Error::custom(
            "numbers.scales: values must be >= 100, largest first",
        ));
    }
    Ok(scales)
}

fn plain(s: &str) -> String {
    s.replace('|', "")
}

impl Numbers {
    /// Integer (optionally grouped by thousands), optional fraction, optional ordinal mark, then
    /// optionally whitespace + a lowercase word (ordinal before a noun / cardinal agreeing with
    /// a noun).
    fn regex(&self) -> &Regex {
        self.re.get_or_init(|| {
            // `\b` keeps "1 2345" from reading as "1 234" + "5"; marks glued as letters
            // ("2,000th") have no boundary before them, so then the group can't require one.
            let glued = self
                .ordinal_marks
                .iter()
                .any(|m| m.starts_with(char::is_alphanumeric));
            let end = if glued { "" } else { r"\b" };
            let int = match self.group_sep.as_str() {
                "" => "[0-9]+".to_string(),
                g => format!(
                    r"[0-9]{{1,3}}(?:{}[0-9]{{3}}{end})+|[0-9]+",
                    regex::escape(g)
                ),
            };
            let marks: Vec<String> = self
                .ordinal_marks
                .iter()
                .map(|m| regex::escape(m))
                .collect();
            let re = format!(
                r"({int})(?:{}([0-9]+))?({})?(?:(\s+)(\p{{Ll}}\w*))?",
                regex::escape(&self.decimal_sep),
                marks.join("|"),
            );
            Regex::new(&re).unwrap_or_else(|e| panic!("numbers regex {re}: {e}"))
        })
    }

    fn is_one(&self, n: u64) -> bool {
        match self.count_one {
            CountOne::EndsInOne => n % 10 == 1 && n % 100 != 11,
            CountOne::ExactlyOne => n == 1,
        }
    }

    fn tens_and_units(&self, tens: &str, units: &str) -> String {
        self.tens_units
            .replace("{tens}", tens)
            .replace("{units}", units)
    }

    /// Replace every digit run in `text` with words.
    pub fn expand(&self, text: &str) -> String {
        self.regex()
            .replace_all(text, |c: &Captures| {
                let m = c.get(0).unwrap_or_else(|| unreachable!());
                let mut out = self.number(c);
                if text[..m.start()].chars().next_back().is_some_and(wordy) {
                    out.insert(0, ' ');
                }
                if text[m.end()..].chars().next().is_some_and(wordy) {
                    out.push(' ');
                }
                out
            })
            .into_owned()
    }

    fn number(&self, c: &Captures) -> String {
        let int: String = c[1].chars().filter(char::is_ascii_digit).collect();
        // `()?` of an empty mark list participates empty: only a real mark counts.
        let mark = c.get(3).map(|m| m.as_str()).filter(|m| !m.is_empty());
        let (frac, next) = (c.get(2), c.get(5).map(|m| m.as_str()));
        let max = self
            .scales
            .first()
            .map_or(100, |s| s.value.saturating_mul(1000));
        // Leading zeros and long unspaced runs (phones, ids) are read digit by digit.
        let n = int
            .parse::<u64>()
            .ok()
            .filter(|&n| n < max && !(int.starts_with('0') && int.len() > 1))
            .filter(|_| int.len() < c[1].len() || int.len() <= 7);
        let rule = next.and_then(|w| self.rule(w));
        let ordinal = n.filter(|&n| {
            mark.is_some()
                && frac.is_none()
                && (next.is_some() || !self.ordinal_needs_word)
                && n > 0
        });
        let mut out = match (n, ordinal) {
            (_, Some(n)) => self.ordinal(n, rule.map_or(&self.ordinal_default, |r| &r.ordinal)),
            (None, _) => self.digits(&int),
            (Some(n), _) if frac.is_some() => plain(&self.cardinal(n, false)),
            (Some(n), _) => {
                let words = self.cardinal(n, false);
                match (rule, words.rsplit_once('|')) {
                    (Some(r), Some((head, tail))) if !tail.contains(' ') => {
                        let ending = if self.is_one(n) { &r.one } else { &r.many };
                        plain(&format!("{head}{ending}"))
                    }
                    _ => plain(&words),
                }
            }
        };
        if let Some(f) = frac.map(|f| f.as_str()) {
            let f_words = match f.parse::<u64>() {
                Ok(v) if !self.fraction_digits && !f.starts_with('0') && f.len() <= 3 => {
                    plain(&self.cardinal(v, false))
                }
                _ => self.digits(f),
            };
            out = format!("{out} {} {f_words}", self.decimal);
        }
        if let Some(m) = mark.filter(|_| ordinal.is_none()) {
            out.push_str(m);
        }
        if let (Some(sp), Some(w)) = (c.get(4), next) {
            out.push_str(sp.as_str());
            out.push_str(w);
        }
        out
    }

    fn rule(&self, word: &str) -> Option<&Agreement> {
        let w = word.to_lowercase();
        if self.not_nouns.contains(&w) {
            return None;
        }
        self.agreement
            .iter()
            .find(|r| w.ends_with(r.suffix.as_str()))
    }

    fn digits(&self, s: &str) -> String {
        s.bytes()
            .map(|b| plain(&self.units[(b - b'0') as usize]))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Cardinal words with `|` markers kept. `followed`: more words follow this number
    /// (selects `one_followed`, e.g. "tūkstoš" in "tūkstoš deviņi simti").
    fn cardinal(&self, n: u64, followed: bool) -> String {
        let i = n as usize;
        match n {
            0..=9 => self.units[i].clone(),
            10..=19 => self.teens[i - 10].clone(),
            20..=99 if n.is_multiple_of(10) => self.tens[i / 10].clone(),
            20..=99 => self.tens_and_units(&self.tens[i / 10], &self.units[i % 10]),
            _ => {
                let Some(s) = self.scales.iter().find(|s| n >= s.value) else {
                    return self.digits(&n.to_string());
                };
                let (count, rest) = (n / s.value, n % s.value);
                let head = match count {
                    1 if rest > 0 || followed => s.one_followed.clone(),
                    1 => s.one.clone(),
                    _ => {
                        let scale = if self.is_one(count) {
                            &s.singular
                        } else {
                            &s.plural
                        };
                        format!("{} {scale}", plain(&self.cardinal(count, true)))
                    }
                };
                if rest == 0 {
                    head
                } else {
                    format!("{head} {}", self.cardinal(rest, followed))
                }
            }
        }
    }

    /// Ordinal: only the last component becomes ordinal ("divdesmit pirm" + ending).
    fn ordinal(&self, n: u64, ending: &str) -> String {
        let r = (n % 100) as usize;
        let (rest, stem) = if r > 0 {
            let stem = match r {
                1..=9 => self.ordinal_units[r].clone(),
                10..=19 => self.ordinal_teens.as_ref().unwrap_or(&self.teens)[r - 10].clone(),
                _ if r.is_multiple_of(10) => {
                    self.ordinal_tens.as_ref().unwrap_or(&self.tens)[r / 10].clone()
                }
                _ => self.tens_and_units(&self.tens[r / 10], &self.ordinal_units[r % 10]),
            };
            (n - r as u64, stem)
        } else {
            // Round number: the lowest non-zero scale group takes the ordinal form.
            let groups = self.scales.iter().enumerate().rev().map(|(i, s)| {
                let modulus = i
                    .checked_sub(1)
                    .map_or(u64::MAX, |j| self.scales[j].value / s.value);
                (s, n / s.value % modulus)
            });
            let Some((s, count)) = groups.into_iter().find(|&(_, c)| c > 0) else {
                return plain(&self.cardinal(n, false));
            };
            let stem = match count {
                1 => s.ordinal.clone(),
                2..=9 => format!("{}{}", self.compound[count as usize], s.ordinal),
                _ => format!("{} {}", plain(&self.cardinal(count, true)), s.ordinal),
            };
            (n - count * s.value, stem)
        };
        let head = if rest > 0 {
            plain(&self.cardinal(rest, true)) + " "
        } else {
            String::new()
        };
        format!("{head}{stem}{ending}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not shipped (the model reads English digits itself): proves the format is data, not
    /// Latvian-only code.
    fn english() -> Numbers {
        serde_json::from_value(serde_json::json!({
            "decimal_sep": ".", "group_sep": ",", "ordinal_marks": ["st", "nd", "rd", "th"],
            "ordinal_needs_word": false, "tens_units": "{tens}-{units}", "count_one": "exactly_one",
            "fraction_digits": true,
            "units": ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine"],
            "teens": ["ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen",
                "seventeen", "eighteen", "nineteen"],
            "tens": ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"],
            "scales": [
                {"value": 1000000, "one": "one million", "one_followed": "one million",
                 "singular": "million", "plural": "million", "ordinal": "millionth"},
                {"value": 1000, "one": "one thousand", "one_followed": "one thousand",
                 "singular": "thousand", "plural": "thousand", "ordinal": "thousandth"},
                {"value": 100, "one": "one hundred", "one_followed": "one hundred",
                 "singular": "hundred", "plural": "hundred", "ordinal": "hundredth"}
            ],
            "ordinal_units": ["", "first", "second", "third", "fourth", "fifth", "sixth", "seventh",
                "eighth", "ninth"],
            "ordinal_teens": ["tenth", "eleventh", "twelfth", "thirteenth", "fourteenth", "fifteenth",
                "sixteenth", "seventeenth", "eighteenth", "nineteenth"],
            "ordinal_tens": ["", "", "twentieth", "thirtieth", "fortieth", "fiftieth", "sixtieth",
                "seventieth", "eightieth", "ninetieth"],
            "compound": ["", "", "two ", "three ", "four ", "five ", "six ", "seven ", "eight ", "nine "],
            "decimal": "point",
            "ordinal_default": ""
        }))
        .unwrap()
    }

    #[test]
    fn format_is_data_driven() {
        let en = english();
        for (input, expected) in [
            (
                "1,234.5 kg",
                "one thousand two hundred thirty-four point five kg",
            ),
            ("3.14", "three point one four"),
            ("21 cats", "twenty-one cats"),
            ("21,000", "twenty-one thousand"),
            (
                "the 21st and 112th",
                "the twenty-first and one hundred twelfth",
            ),
            ("the 2,000th day", "the two thousandth day"),
            ("It was 5.", "It was five."),
        ] {
            assert_eq!(en.expand(input), expected, "input: {input:?}");
        }
    }
}
