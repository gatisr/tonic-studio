//! .docx parsing (streamed XML, no tree).
use std::collections::HashSet;
use std::io::{Cursor, Read};

use anyhow::Context;
use unicode_normalization::UnicodeNormalization;

use super::epub::MAX_MARKUP_MB;
use super::{Book, Chapter, chapter_heading, collapse};

/// One XML part of a .docx (a ZIP), capped like EPUB markup; `None` when the part is missing.
fn docx_part(
    zip: &mut zip::ZipArchive<Cursor<&[u8]>>,
    name: &str,
) -> anyhow::Result<Option<Vec<u8>>> {
    let Ok(f) = zip.by_name(name) else {
        return Ok(None);
    };
    let mut buf = Vec::new();
    f.take((MAX_MARKUP_MB << 20) + 1)
        .read_to_end(&mut buf)
        .context("invalid DOCX file")?;
    anyhow::ensure!(
        buf.len() as u64 <= MAX_MARKUP_MB << 20,
        "DOCX is too large when unpacked (limit {MAX_MARKUP_MB} MB of text)"
    );
    Ok(Some(buf))
}

enum Xml<'a> {
    /// Element local name, and an attribute lookup by local name.
    Start(&'a str, &'a dyn Fn(&str) -> Option<String>),
    End(&'a str),
    Text(&'a str),
}

pub(super) const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

/// Streams `xml` to `f` (no tree, so no recursion on hostile nesting). Skips `mc:Fallback`, which
/// repeats its `mc:Choice` for older readers (e.g. every text box again as VML).
fn xml_events(xml: &[u8], mut f: impl FnMut(Xml)) -> anyhow::Result<()> {
    use xml::reader::{EventReader, XmlEvent};
    let is_fallback = |n: &xml::name::OwnedName| {
        n.local_name == "Fallback" && n.namespace.as_deref() == Some(MC_NS)
    };
    let mut fallback = 0usize;
    for ev in EventReader::new(xml) {
        match ev.context("invalid DOCX file")? {
            XmlEvent::StartElement { name, .. } if is_fallback(&name) => fallback += 1,
            XmlEvent::EndElement { name } if is_fallback(&name) => fallback -= 1,
            _ if fallback > 0 => {}
            XmlEvent::StartElement {
                name, attributes, ..
            } => {
                let attr = |key: &str| {
                    attributes
                        .iter()
                        .find(|a| a.name.local_name == key)
                        .map(|a| a.value.clone())
                };
                f(Xml::Start(&name.local_name, &attr));
            }
            XmlEvent::EndElement { name } => f(Xml::End(&name.local_name)),
            XmlEvent::Characters(t) | XmlEvent::Whitespace(t) | XmlEvent::CData(t) => {
                f(Xml::Text(&t))
            }
            _ => {}
        }
    }
    Ok(())
}

/// .docx: the paragraphs of `word/document.xml`. Paragraphs styled Title / Heading 1 / Heading 2
/// (or outline level 1-2) and `Chapter X` lines start chapters; title and author come from
/// `docProps/core.xml`.
pub fn parse_docx(bytes: &[u8], fallback_title: &str) -> anyhow::Result<Book> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).context("invalid DOCX file")?;
    let doc = docx_part(&mut zip, "word/document.xml")?
        .context("invalid DOCX file: no word/document.xml")?;

    // Style ids are localized ("Virsraksts1"), the built-in style names are not ("heading 1").
    let mut heading_styles = HashSet::new();
    if let Some(styles) = docx_part(&mut zip, "word/styles.xml")? {
        let (mut id, mut is_heading) = (None, false);
        xml_events(&styles, |ev| match ev {
            Xml::Start("style", attr) => (id, is_heading) = (attr("styleId"), false),
            Xml::Start("name", attr) => {
                let n = attr("val").unwrap_or_default().to_ascii_lowercase();
                is_heading |= matches!(n.as_str(), "title" | "heading 1" | "heading 2");
            }
            Xml::Start("outlineLvl", attr) => {
                is_heading |= matches!(attr("val").as_deref(), Some("0" | "1"))
            }
            Xml::End("style") => {
                if let Some(id) = id.take().filter(|_| is_heading) {
                    heading_styles.insert(id);
                }
            }
            _ => {}
        })?;
    }

    let (mut title, mut author) = (None, None);
    if let Some(core) = docx_part(&mut zip, "docProps/core.xml")? {
        let mut field = None;
        xml_events(&core, |ev| match ev {
            Xml::Start(name, _) => field = Some(name.to_string()),
            Xml::End(_) => field = None,
            Xml::Text(t) => match field.as_deref() {
                Some("title") => title = Some(collapse(t)).filter(|t| !t.is_empty()),
                Some("creator") => author = Some(collapse(t)).filter(|t| !t.is_empty()),
                _ => {}
            },
        })?;
    }
    let title = title.unwrap_or_else(|| fallback_title.to_string());

    // (is a heading, text) per paragraph. Text boxes nest paragraphs: they join the outer one.
    let mut paras: Vec<(bool, String)> = Vec::new();
    let (mut depth, mut in_text, mut heading, mut cur) = (0usize, false, false, String::new());
    xml_events(&doc, |ev| match ev {
        Xml::Start("p", _) => {
            if depth == 0 {
                (heading, cur) = (false, String::new());
            } else {
                cur.push(' ');
            }
            depth += 1;
        }
        Xml::Start("pStyle", attr) => {
            heading |= attr("val").is_some_and(|v| heading_styles.contains(&v))
        }
        Xml::Start("outlineLvl", attr) => {
            heading |= matches!(attr("val").as_deref(), Some("0" | "1"))
        }
        Xml::Start("t", _) => in_text = true,
        Xml::Start("tab" | "br" | "cr", _) => cur.push(' '),
        Xml::End("t") => in_text = false,
        Xml::End("p") => {
            depth = depth.saturating_sub(1);
            let t = collapse(&cur);
            if depth == 0 && !t.is_empty() {
                paras.push((heading, t.nfc().collect()));
            }
        }
        Xml::Text(t) if in_text => cur.push_str(t),
        _ => {}
    })?;

    let chapter = chapter_heading();
    let mut chapters = Vec::new();
    let (mut cur_title, mut body) = (title.clone(), Vec::new());
    for (is_heading, p) in paras {
        if is_heading || chapter.as_ref().is_some_and(|re| re.is_match(&p)) {
            if !body.is_empty() {
                let text = std::mem::take(&mut body).join("\n\n");
                chapters.push(Chapter {
                    title: cur_title,
                    text,
                });
            }
            cur_title = p;
        } else {
            body.push(p);
        }
    }
    if !body.is_empty() {
        chapters.push(Chapter {
            title: cur_title,
            text: body.join("\n\n"),
        });
    }
    Ok(Book {
        title,
        author,
        chapters,
        lang: None,
    })
}
