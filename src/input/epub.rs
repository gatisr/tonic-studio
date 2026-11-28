//! .epub parsing (with zip-bomb and XML-nesting guards).
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use epub::doc::{EpubDoc, NavPoint};
use scraper::{ElementRef, Html, Node};
use unicode_normalization::UnicodeNormalization;

use super::{Book, Chapter, collapse};
use crate::preprocess::is_supported_lang;

/// Paragraphs and first h1-h3 text of an (X)HTML document.
pub(super) fn html_paragraphs(html: &str) -> (Vec<String>, Option<String>) {
    fn walk(
        el: ElementRef,
        depth: usize,
        paras: &mut Vec<String>,
        cur: &mut String,
        h: &mut Option<String>,
    ) {
        let name = el.value().name();
        // Depth cap: hostile nesting would overflow the (small) blocking-thread stack.
        // `rt`/`rp`: ruby readings (furigana) would be spoken twice.
        if depth > 256
            || matches!(
                name,
                "script" | "style" | "head" | "nav" | "sup" | "rt" | "rp"
            )
        {
            return;
        }
        // Soft breaks: a line break or a table cell is a space, not a paragraph.
        if matches!(name, "br" | "td" | "th") {
            cur.push(' ');
        }
        if h.is_none() && matches!(name, "h1" | "h2" | "h3") {
            *h = Some(collapse(&el.text().collect::<String>())).filter(|t| !t.is_empty());
        }
        let block = matches!(
            name,
            "p" | "div"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "li"
                | "ul"
                | "ol"
                | "dt"
                | "dd"
                | "blockquote"
                | "pre"
                | "figcaption"
                | "table"
                | "tr"
                | "section"
                | "article"
                | "aside"
                | "header"
                | "footer"
        );
        if block {
            flush(paras, cur);
        }
        for child in el.children() {
            match child.value() {
                Node::Text(t) => cur.push_str(t),
                Node::Element(_) => {
                    if let Some(c) = ElementRef::wrap(child) {
                        walk(c, depth + 1, paras, cur, h);
                    }
                }
                _ => {}
            }
        }
        if block {
            flush(paras, cur);
        }
    }
    fn flush(paras: &mut Vec<String>, cur: &mut String) {
        let p = collapse(cur);
        if !p.is_empty() {
            paras.push(p);
        }
        cur.clear();
    }
    let doc = Html::parse_document(html);
    let (mut paras, mut cur, mut h) = (Vec::new(), String::new(), None);
    walk(doc.root_element(), 0, &mut paras, &mut cur, &mut h);
    flush(&mut paras, &mut cur);
    (paras, h)
}

fn toc_labels(points: &[NavPoint], out: &mut HashMap<PathBuf, String>) {
    for p in points {
        // Strip "#fragment"; the first (outermost) label for a document wins.
        let path = p.content.to_string_lossy();
        let path = path.split('#').next().unwrap_or_default();
        out.entry(PathBuf::from(path))
            .or_insert_with(|| collapse(&p.label));
        toc_labels(&p.children, out);
    }
}

/// Unpacked size caps: markup becomes a string plus a DOM (many times its size), so it gets the
/// lower per-file cap; images and fonts are only counted in the total.
pub(super) const MAX_MARKUP_MB: u64 = 16;
const MAX_ENTRY_MB: u64 = 64;
const MAX_UNPACKED_MB: u64 = 256;
/// The epub crate parses container.xml / .opf / .ncx into a tree and recurses over it without a
/// limit, so a deeply nested file would overflow the stack and kill the whole process.
const MAX_XML_DEPTH: usize = 256;

/// Deepest tag nesting in XML (a rough scan; quoted attribute values may hold `>` or `/>`).
pub(super) fn xml_depth(b: &[u8]) -> usize {
    let (mut depth, mut max, mut i) = (0usize, 0usize, 0);
    while let Some(off) = b[i..].iter().position(|&c| c == b'<') {
        let start = i + off + 1;
        let kind = b.get(start).copied();
        let (mut end, mut quote) = (start, None);
        while let Some(&c) = b.get(end) {
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => {}
                // comments and `<?..?>` may hold lone quotes; only element tags have attributes
                None if (c == b'"' || c == b'\'') && !matches!(kind, Some(b'!' | b'?')) => {
                    quote = Some(c)
                }
                None if c == b'>' => break,
                None => {}
            }
            end += 1;
        }
        match kind {
            Some(b'/') => depth = depth.saturating_sub(1),
            Some(b'?' | b'!') => {}
            _ if b[start..end].ends_with(b"/") => {}
            _ => {
                depth += 1;
                max = max.max(depth);
            }
        }
        i = end.min(b.len());
    }
    max
}

/// Zip-bomb guard: the epub crate inflates entries fully into memory, so measure the real
/// (not the declared) unpacked sizes first.
fn check_unpacked_size(bytes: &[u8]) -> anyhow::Result<()> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).context("invalid EPUB file")?;
    let mut total = 0;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).context("invalid EPUB file")?;
        let name = entry.name().unwrap_or_default().to_ascii_lowercase();
        let xml = [".xml", ".opf", ".ncx"]
            .iter()
            .any(|ext| name.ends_with(ext));
        let markup = xml
            || [".xhtml", ".html", ".htm"]
                .iter()
                .any(|ext| name.ends_with(ext));
        let limit = if markup { MAX_MARKUP_MB } else { MAX_ENTRY_MB } << 20;
        let mut entry = entry.take(limit + 1);
        let mut buf = Vec::new();
        let n = if xml {
            entry.read_to_end(&mut buf).context("invalid EPUB file")? as u64
        } else {
            std::io::copy(&mut entry, &mut std::io::sink()).context("invalid EPUB file")?
        };
        total += n;
        if n > limit || total > MAX_UNPACKED_MB << 20 {
            bail!(
                "EPUB is too large when unpacked (limit {MAX_MARKUP_MB} MB per text file, \
                 {MAX_ENTRY_MB} MB per image, {MAX_UNPACKED_MB} MB in total)"
            );
        }
        if xml && xml_depth(&buf) > MAX_XML_DEPTH {
            bail!("invalid EPUB file: {name} is nested too deeply");
        }
    }
    Ok(())
}

/// .epub: metadata title/author + ordered spine docs as chapters, HTML stripped into paragraphs,
/// plus `dc:language` as a supported code (`en-US` → `en`, `pt_BR` → `pt`) when there is one.
pub fn parse_epub(bytes: &[u8]) -> anyhow::Result<Book> {
    check_unpacked_size(bytes)?;
    let mut doc = EpubDoc::from_reader(Cursor::new(bytes)).context("invalid EPUB file")?;
    let meta = |key: &str| {
        doc.mdata(key)
            .map(|m| collapse(&m.value).nfc().collect::<String>())
            .filter(|v| !v.is_empty())
    };
    let title = meta("title").unwrap_or_else(|| "Untitled".to_string());
    let author = meta("creator");
    let lang = meta("language")
        .map(|l| {
            l.split(['-', '_'])
                .next()
                .unwrap_or_default()
                .to_lowercase()
        })
        .filter(|l| is_supported_lang(l));
    let mut labels = HashMap::new();
    toc_labels(&doc.toc, &mut labels);

    // A spine listing one document many times would multiply it in memory.
    let mut seen = HashSet::new();
    let idrefs: Vec<String> = doc
        .spine
        .iter()
        // Non-linear items (cover, footnote pages) are not part of the reading order.
        .filter(|s| s.linear && seen.insert(s.idref.clone()))
        .map(|s| s.idref.clone())
        .collect();
    let mut chapters = Vec::new();
    for id in idrefs {
        let Some(res) = doc.resources.get(&id) else {
            continue;
        };
        if !matches!(res.mime.as_str(), "application/xhtml+xml" | "text/html") {
            continue;
        }
        let path = res.path.clone();
        let Some((html, _)) = doc.get_resource_str(&id) else {
            continue;
        };
        let (paras, first_heading) = html_paragraphs(&html);
        // NFC like the other formats (and the chapter-heading regex).
        let text: String = paras.join("\n\n").nfc().collect();
        // Skip near-empty pages (a cover or half-title with one word); Chinese, Japanese and
        // Korean text has no spaces, so count its characters instead.
        let cjk = text
            .chars()
            .filter(|c| matches!(c, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7AF}'))
            .count();
        if text.split_whitespace().count() < 2 && cjk < 10 {
            continue;
        }
        let title: String = labels
            .get(Path::new(&path))
            .filter(|l| !l.is_empty())
            .cloned()
            .or(first_heading)
            .unwrap_or_else(|| format!("Chapter {}", chapters.len() + 1))
            .nfc()
            .collect();
        chapters.push(Chapter { title, text });
    }
    Ok(Book {
        title,
        author,
        chapters,
        lang,
    })
}
