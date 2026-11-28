//! Book input parsing: pasted text, .txt, .md, .epub.
mod docx;
mod epub;
#[cfg(test)]
mod tests;

pub use docx::parse_docx;
pub use epub::parse_epub;

use std::path::Path;
use std::sync::LazyLock;

use anyhow::{Context, bail};
use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use crate::preprocess::active_rules;

#[derive(Debug, Clone, PartialEq)]
pub struct Chapter {
    pub title: String,
    /// Plain text; paragraphs separated by a blank line ("\n\n").
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Book {
    pub title: String,
    pub author: Option<String>,
    pub chapters: Vec<Chapter>,
    /// Supported language code from the document's metadata (EPUB `dc:language`), if any.
    pub lang: Option<String>,
}

fn re(pattern: &str) -> Regex {
    // Patterns are compile-time constants covered by the unit tests.
    Regex::new(pattern).unwrap_or_else(|e| panic!("invalid built-in regex {pattern}: {e}"))
}

static MD_HEADING: LazyLock<Regex> = LazyLock::new(|| re(r"^#{1,2}\s+(.+?)(?:\s+#+)?\s*$"));
/// Bullet (group 1) or numbered list item; numbers stay in the text, they are read. At most 3
/// digits: a hard-wrapped line starting with a year ("1914. In that year") is not a list.
static LIST_ITEM: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:([-*+])|\d{1,3}[.)])\s"));
static IMAGE: LazyLock<Regex> = LazyLock::new(|| re(r"!\[[^\]]*\]\([^)]*\)"));
static LINK: LazyLock<Regex> = LazyLock::new(|| re(r"\[([^\]]*)\]\([^)]*\)"));
static BOLD: LazyLock<Regex> = LazyLock::new(|| re(r"\*\*(.+?)\*\*|__(.+?)__"));
static EM_STAR: LazyLock<Regex> = LazyLock::new(|| re(r"\*([^*\s][^*]*?)\*"));
static EM_UNDERSCORE: LazyLock<Regex> = LazyLock::new(|| re(r"(^|\W)_([^_\s][^_]*?)_(\W|$)"));
static CODE: LazyLock<Regex> = LazyLock::new(|| re(r"`([^`]*)`"));

/// `Chapter 3`, `CHAPTER IV - Title` (or `3. <word>: Title`, number first), for the
/// `chapter_words` of every language (the text's language is not known here). NFC, like the
/// text it is matched against.
fn chapter_heading() -> Option<Regex> {
    let rules = active_rules();
    let words: Vec<String> = rules
        .rules
        .values()
        .flat_map(|r| &r.chapter_words)
        .map(|w| regex::escape(&w.nfc().collect::<String>()))
        .collect();
    if words.is_empty() {
        return None;
    }
    let (w, n) = (words.join("|"), r"(?:\d+|[IVXLCDM]+)");
    Regex::new(&format!(
        // A short title at most: "Chapter 3. He walked in and sat down…" is body text.
        r"^(?:(?i:{w})\s+{n}|{n}\.?\s+(?i:{w}))(?:\s*[:.\-–—]\s*.{{0,80}})?$"
    ))
    .ok()
}

/// Chapter title if `line` is a chapter heading.
fn heading(line: &str, chapter: Option<&Regex>) -> Option<String> {
    let line = line.trim();
    if let Some(c) = MD_HEADING.captures(line) {
        // e.g. `# ![](cover.png)`: nothing to call the chapter, so not a heading
        return Some(collapse(&strip_inline(&c[1]))).filter(|t| !t.is_empty());
    }
    chapter
        .is_some_and(|re| re.is_match(line))
        .then(|| collapse(line))
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_inline(s: &str) -> String {
    let s = IMAGE.replace_all(s, "");
    let s = LINK.replace_all(&s, "$1");
    let s = BOLD.replace_all(&s, "$1$2");
    let s = EM_STAR.replace_all(&s, "$1");
    let s = EM_UNDERSCORE.replace_all(&s, "$1$2$3");
    CODE.replace_all(&s, "$1").into_owned()
}

fn is_rule(t: &str) -> bool {
    let chars: Vec<char> = t.chars().filter(|c| !c.is_whitespace()).collect();
    chars.len() >= 3 && ['-', '*', '_'].iter().any(|r| chars.iter().all(|c| c == r))
}

/// Markdown/plain body lines -> paragraphs joined by "\n\n" (hard-wrapped lines are joined).
fn body_text(lines: &[&str]) -> String {
    let mut raw: Vec<String> = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, raw: &mut Vec<String>| {
        if !cur.is_empty() {
            raw.push(std::mem::take(cur));
        }
    };
    for line in lines {
        let mut t = line.trim().trim_start_matches('>').trim();
        if t.is_empty() || is_rule(t) {
            flush(&mut cur, &mut raw);
            continue;
        }
        if t.starts_with("###") {
            // Sub-headings are read as their own paragraph.
            flush(&mut cur, &mut raw);
            raw.push(t.trim_start_matches('#').to_string());
            continue;
        }
        if let Some(c) = LIST_ITEM.captures(t) {
            flush(&mut cur, &mut raw);
            if c.get(1).is_some() {
                t = t[1..].trim_start();
            }
        }
        cur.push(' ');
        cur.push_str(t);
    }
    flush(&mut cur, &mut raw);
    raw.iter()
        .map(|p| collapse(&strip_inline(p)))
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn push_chapter(chapters: &mut Vec<Chapter>, title: String, lines: &[&str]) {
    let text = body_text(lines);
    if !text.is_empty() {
        chapters.push(Chapter { title, text });
    }
}

/// Pasted text / .txt / .md: detect `#`/`##` headings and `Chapter X` / `IV. <word>` style lines
/// (`chapter_words` rules) as chapter breaks. Text with no headings becomes a single chapter titled
/// `title`.
pub fn parse_plain(title: &str, author: Option<&str>, text: &str) -> Book {
    let text: String = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .nfc()
        .collect();
    let chapter = chapter_heading();
    let mut chapters = Vec::new();
    let mut cur_title = title.to_string();
    let mut body: Vec<&str> = Vec::new();
    for line in text.lines() {
        if let Some(h) = heading(line, chapter.as_ref()) {
            push_chapter(&mut chapters, std::mem::replace(&mut cur_title, h), &body);
            body.clear();
        } else {
            body.push(line);
        }
    }
    push_chapter(&mut chapters, cur_title, &body);
    Book {
        title: title.to_string(),
        author: author.map(str::to_string),
        chapters,
        lang: None,
    }
}

/// Dispatch on file extension (.epub / .docx / .txt / .md / .markdown). Non-empty overrides
/// replace parsed metadata.
pub fn parse_upload(
    filename: &str,
    bytes: &[u8],
    title: Option<&str>,
    author: Option<&str>,
) -> anyhow::Result<Book> {
    let path = Path::new(filename);
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let nonempty = |s: Option<&str>| {
        s.map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    // The title also names the headingless first chapter of text and Word files.
    let fallback_title = || {
        nonempty(title)
            .or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Untitled".to_string())
    };
    let mut book = match ext.as_str() {
        "epub" => parse_epub(bytes)?,
        "docx" => parse_docx(bytes, &fallback_title())?,
        "txt" | "md" | "markdown" => {
            let text = std::str::from_utf8(bytes)
                .context("text file is not valid UTF-8: save it as UTF-8 and upload it again")?;
            parse_plain(&fallback_title(), None, text.trim_start_matches('\u{feff}'))
        }
        _ => bail!("unsupported file type '{filename}' (expected .epub, .docx, .txt, .md)"),
    };
    if let Some(t) = nonempty(title) {
        book.title = t;
    }
    if let Some(a) = nonempty(author) {
        book.author = Some(a);
    }
    Ok(book)
}
