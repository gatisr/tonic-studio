use std::io::Cursor;

use super::docx::MC_NS;
use super::epub::{MAX_MARKUP_MB, html_paragraphs, xml_depth};
use super::*;

#[test]
fn xml_depth_counts_open_tags_only() {
    let x = br#"<?xml version="1.0"?><!-- <x> --><a><b/><c><d>t</d></c></a><e></e>"#;
    assert_eq!(xml_depth(x), 3);
    assert_eq!(xml_depth(b"no tags"), 0);
    assert_eq!(xml_depth("<n>".repeat(1000).as_bytes()), 1000);
    assert_eq!(xml_depth(r#"<a b="/>">"#.repeat(1000).as_bytes()), 1000);
    assert_eq!(xml_depth(b"<!-- don't --><a x='1'><b/></a>"), 1);
}

#[test]
fn docx_paragraphs_headings_and_metadata() {
    let w = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    let p = |style: &str, runs: &str| {
        let ppr = if style.is_empty() {
            String::new()
        } else {
            format!(r#"<w:pPr><w:pStyle w:val="{style}"/></w:pPr>"#)
        };
        format!("<w:p>{ppr}{runs}</w:p>")
    };
    let r = |t: &str| format!(r#"<w:r><w:t xml:space="preserve">{t}</w:t></w:r>"#);
    let body = [
        p("Virsraksts1", &r("The Start")),
        p(
            "",
            &(r("Split ") + &r("run") + "<w:r><w:tab/></w:r>" + &r("after tab.")),
        ),
        p(
            "",
            &(r("Kept.") + "<w:r><w:delText>Deleted.</w:delText></w:r>"),
        ),
        p(
            "",
            &(r("Outer")
                // Word stores a text box twice: as DrawingML and as a VML fallback.
                + &format!(
                    r#"<w:r><mc:AlternateContent xmlns:mc="{MC_NS}"><mc:Choice><w:txbxContent>{0}</w:txbxContent></mc:Choice><mc:Fallback><w:txbxContent>{0}</w:txbxContent></mc:Fallback></mc:AlternateContent></w:r>"#,
                    p("", &r("boxed"))
                )),
        ),
        p("", &r("Chapter 2")),
        p("", &r("Second part text.")),
    ]
    .concat();
    let files = [
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document {w}><w:body>{body}</w:body></w:document>"#)),
        ("word/styles.xml", format!(r#"<?xml version="1.0"?><w:styles {w}><w:style w:styleId="Virsraksts1"><w:name w:val="heading 1"/></w:style><w:style w:styleId="Normal"><w:name w:val="Normal"/></w:style></w:styles>"#)),
        ("docProps/core.xml", r#"<?xml version="1.0"?><cp:coreProperties xmlns:cp="x" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>My Report</dc:title><dc:creator>Jane Doe</dc:creator></cp:coreProperties>"#.to_string()),
    ];
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, xml) in files {
        z.start_file(name, SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut z, xml.as_bytes()).unwrap();
    }
    let bytes = z.finish().unwrap().into_inner();
    let b = parse_upload("report.docx", &bytes, None, None).unwrap();
    assert_eq!(
        (b.title.as_str(), b.author.as_deref()),
        ("My Report", Some("Jane Doe"))
    );
    let got: Vec<(&str, &str)> = b
        .chapters
        .iter()
        .map(|c| (c.title.as_str(), c.text.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("The Start", "Split run after tab.\n\nKept.\n\nOuter boxed"),
            ("Chapter 2", "Second part text."),
        ]
    );
    // No metadata: the file name is the title.
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    z.start_file("word/document.xml", SimpleFileOptions::default())
        .unwrap();
    std::io::Write::write_all(
        &mut z,
        format!(
            r#"<w:document {w}><w:body>{}</w:body></w:document>"#,
            p("", &r("Just text."))
        )
        .as_bytes(),
    )
    .unwrap();
    let b = parse_upload("notes.docx", &z.finish().unwrap().into_inner(), None, None).unwrap();
    assert_eq!(
        (b.title.as_str(), b.chapters[0].title.as_str()),
        ("notes", "notes")
    );
    assert!(parse_upload("x.docx", b"not a zip", None, None).is_err());
}

#[test]
fn image_only_heading_is_not_a_chapter() {
    assert_eq!(heading("# ![](cover.png)", None), None);
    assert_eq!(heading("# Intro", None).as_deref(), Some("Intro"));
}
use std::io::Write;
use zip::write::SimpleFileOptions;

#[test]
fn deeply_nested_html_does_not_overflow() {
    // Run on a 2 MiB stack like tokio's blocking threads.
    let deep = format!(
        "{}<p>Deep.</p>{}",
        "<div>".repeat(10_000),
        "</div>".repeat(10_000)
    );
    let h = std::thread::Builder::new().stack_size(2 << 20);
    let (paras, _) = h
        .spawn(move || html_paragraphs(&deep))
        .unwrap()
        .join()
        .unwrap();
    assert!(paras.is_empty(), "content below the depth cap is skipped");
}

#[test]
fn plain_without_headings_is_one_chapter() {
    let b = parse_plain("My Book", Some("Me"), "Hello world.\r\n\r\nSecond para.");
    assert_eq!(b.author.as_deref(), Some("Me"));
    assert_eq!(
        b.chapters,
        vec![Chapter {
            title: "My Book".into(),
            text: "Hello world.\n\nSecond para.".into()
        }]
    );
}

#[test]
fn hard_wrapped_lines_are_joined() {
    let b = parse_plain(
        "T",
        None,
        "This is a long\nhard wrapped\nparagraph.\n\n\n  Next one\n here.",
    );
    assert_eq!(
        b.chapters[0].text,
        "This is a long hard wrapped paragraph.\n\nNext one here."
    );
}

#[test]
fn markdown_headings_and_inline_stripping() {
    let md = "Intro **text**.\n\n# One\n\nSome *em* and _em2_ with `code`, a [link](http://x) ![img](a.png)here.\n\n---\n\n> quoted\n> line\n\n- item a\n- item b\n\n### Sub\nbody snake_case_word\n\n## Two ##\nEnd.\n\n# Empty\n";
    let b = parse_plain("Book", None, md);
    let titles: Vec<_> = b.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(titles, ["Book", "One", "Two"]);
    assert_eq!(b.chapters[0].text, "Intro text.");
    assert_eq!(
        b.chapters[1].text,
        "Some em and em2 with code, a link here.\n\nquoted line\n\nitem a\n\nitem b\n\nSub\n\nbody snake_case_word"
    );
    assert_eq!(b.chapters[2].text, "End.");
}

#[test]
fn chapter_and_latvian_headings() {
    let txt = "I NODAĻA\nPirmā.\n\n2. nodaļa\nOtrā.\n\nNodaļa 3\nTrešā.\n\nIV nodaļa\nCeturtā.\n\nChapter 5: The End\nFifth.\n\nCHAPTER XII - Last\nTwelfth.\nChapter one of many lines stays text.\n1914. A year, not a list.\nChapter 6. He walked in, sat down by the window and waited for the long autumn rain outside to finally stop.";
    let b = parse_plain("Grāmata", None, txt);
    let titles: Vec<_> = b.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "I NODAĻA",
            "2. nodaļa",
            "Nodaļa 3",
            "IV nodaļa",
            "Chapter 5: The End",
            "CHAPTER XII - Last"
        ]
    );
    assert_eq!(b.chapters[0].text, "Pirmā.");
    assert_eq!(
        b.chapters[5].text,
        "Twelfth. Chapter one of many lines stays text. 1914. A year, not a list. Chapter 6. He walked in, sat down by the window and waited for the long autumn rain outside to finally stop."
    );
}

#[test]
fn other_language_chapter_words() {
    let txt = "KAPITEL 1\nEins.\n\n2. Kapitel\nZwei.\n\nГЛАВА 3\nТри.\n\nChapitre IV : La fin\nQuatre.\n\nΚΕΦΑΛΑΙΟ 5\nΠέντε.";
    let b = parse_plain("Buch", None, txt);
    let titles: Vec<_> = b.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "KAPITEL 1",
            "2. Kapitel",
            "ГЛАВА 3",
            "Chapitre IV : La fin",
            "ΚΕΦΑΛΑΙΟ 5"
        ]
    );
}

fn xhtml(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>ignored head</title><style>p{{}}</style></head><body>{body}</body></html>"#
    )
}

fn build_epub() -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let files = [
        ("mimetype", "application/epub+zip".to_string()),
        (
            "META-INF/container.xml",
            r#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#.to_string(),
        ),
        (
            "OEBPS/content.opf",
            r#"<?xml version="1.0" encoding="UTF-8"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Test &amp; Book</dc:title><dc:creator>Jane Doe</dc:creator><dc:identifier id="id">x1</dc:identifier><dc:language>en-US</dc:language></metadata><manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/><item id="cover" href="cover.xhtml" media-type="application/xhtml+xml"/><item id="c1" href="text/c1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="text/c2.xhtml" media-type="application/xhtml+xml"/><item id="c3" href="text/c3.xhtml" media-type="application/xhtml+xml"/><item id="notes" href="text/notes.xhtml" media-type="application/xhtml+xml"/></manifest><spine toc="ncx"><itemref idref="cover"/><itemref idref="c1"/><itemref idref="c2"/><itemref idref="c3"/><itemref idref="notes" linear="no"/></spine></package>"#.to_string(),
        ),
        (
            "OEBPS/toc.ncx",
            r#"<?xml version="1.0" encoding="UTF-8"?><ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><head></head><docTitle><text>Test</text></docTitle><navMap><navPoint id="n1" playOrder="1"><navLabel><text>The Beginning</text></navLabel><content src="text/c1.xhtml#start"/></navPoint></navMap></ncx>"#.to_string(),
        ),
        ("OEBPS/cover.xhtml", xhtml(r#"<div><img src="c.jpg"/>Cover</div>"#)),
        (
            "OEBPS/text/c1.xhtml",
            xhtml("<h1>Chapter One</h1><p>Tom &amp; Jerry<sup>1</sup> ran\n   fast.</p><p>Line<br/>break <em>here</em>. <ruby>漢字<rp>(</rp><rt>かんじ</rt><rp>)</rp></ruby></p><table><tr><td>Name</td><td>Age</td></tr></table><script>var x;</script>"),
        ),
        ("OEBPS/text/c2.xhtml", xhtml("<section><h2>Second Part</h2><ul><li>One thing</li><li>Two cafe\u{301}s</li></ul></section>")),
        ("OEBPS/text/c3.xhtml", xhtml("<p>吾輩は猫である。名前はまだ無い。</p>")),
        ("OEBPS/text/notes.xhtml", xhtml("<p>1. A footnote nobody wants read aloud.</p>")),
    ];
    for (name, content) in files {
        z.start_file(name, stored).unwrap();
        z.write_all(content.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

#[test]
fn epub_metadata_chapters_and_text() {
    let b = parse_epub(&build_epub()).unwrap();
    assert_eq!(b.title, "Test & Book");
    assert_eq!(b.author.as_deref(), Some("Jane Doe"));
    assert_eq!(b.lang.as_deref(), Some("en"));
    // Cover: one word; notes: linear="no"; c3: spaceless CJK text is still a chapter.
    let titles: Vec<_> = b.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(titles, ["The Beginning", "Second Part", "Chapter 3"]);
    assert_eq!(
        b.chapters[0].text,
        "Chapter One\n\nTom & Jerry ran fast.\n\nLine break here. 漢字\n\nName Age"
    );
    assert_eq!(b.chapters[1].text, "Second Part\n\nOne thing\n\nTwo cafés");
    assert_eq!(b.chapters[2].text, "吾輩は猫である。名前はまだ無い。");
}

#[test]
fn upload_dispatch_and_overrides() {
    let b = parse_upload(
        "My Story.TXT",
        "\u{feff}Just text.".as_bytes(),
        Some(" "),
        None,
    )
    .unwrap();
    assert_eq!(
        (b.title.as_str(), b.chapters[0].title.as_str()),
        ("My Story", "My Story")
    );
    assert_eq!(b.chapters[0].text, "Just text.");

    let b = parse_upload("a.md", b"Text.", Some("New"), Some("Ann")).unwrap();
    assert_eq!(
        (b.title.as_str(), b.author.as_deref()),
        ("New", Some("Ann"))
    );
    assert_eq!(b.chapters[0].title, "New");

    let b = parse_upload("book.epub", &build_epub(), None, Some("Other")).unwrap();
    assert_eq!(
        (b.title.as_str(), b.author.as_deref()),
        ("Test & Book", Some("Other"))
    );

    assert!(parse_upload("x.pdf", b"x", None, None).is_err());
    assert!(parse_upload("x.txt", &[0xff, 0xfe, 0x00], None, None).is_err());
    assert!(parse_upload("x.epub", b"not a zip", None, None).is_err());
}

#[test]
fn epub_unpacked_size_is_capped() {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    z.start_file("big.xhtml", SimpleFileOptions::default())
        .unwrap();
    let mb = vec![b' '; 1 << 20];
    for _ in 0..=MAX_MARKUP_MB {
        z.write_all(&mb).unwrap();
    }
    let bytes = z.finish().unwrap().into_inner();
    assert!(bytes.len() < 1 << 20, "deflated: a small upload");
    let err = parse_epub(&bytes).unwrap_err().to_string();
    assert!(err.contains("too large"), "{err}");
}
