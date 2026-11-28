//! Frame-level MP3 concatenation + ID3v2 CHAP/CTOC + chapter ZIP.
use anyhow::Context;
use id3::frame::{Chapter, TableOfContents};
use id3::{Frame, TagLike, Version};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

#[derive(Debug, Clone)]
pub struct BookMeta {
    pub title: String,
    pub author: Option<String>,
    pub voice: String,
}

#[derive(Debug, Clone)]
pub struct ChapterInput {
    pub title: String,
    /// Ordered raw-MP3 chunk files for this chapter (missing/skipped chunks already omitted).
    pub chunk_files: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChapterMark {
    pub title: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone)]
pub struct MergeResult {
    pub total_ms: u64,
    pub chapters: Vec<ChapterMark>,
}

/// MPEG audio Layer III header → (frame length in bytes, samples per frame, sample rate).
fn parse_header(h: &[u8]) -> Option<(usize, u32, u32)> {
    if h.len() < 4 || h[0] != 0xFF || h[1] & 0xE0 != 0xE0 {
        return None;
    }
    let version = (h[1] >> 3) & 3; // 0 = MPEG2.5, 1 = reserved, 2 = MPEG2, 3 = MPEG1
    let layer = (h[1] >> 1) & 3; // 1 = Layer III
    let br_idx = usize::from(h[2] >> 4);
    let sr_idx = usize::from((h[2] >> 2) & 3);
    if version == 1 || layer != 1 || br_idx == 0 || br_idx == 15 || sr_idx == 3 {
        return None;
    }
    const BR_V1: [u32; 15] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const BR_V2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    const SR: [u32; 3] = [44100, 48000, 32000];
    let (kbps, rate, samples) = match version {
        3 => (BR_V1[br_idx], SR[sr_idx], 1152),
        2 => (BR_V2[br_idx], SR[sr_idx] / 2, 576),
        _ => (BR_V2[br_idx], SR[sr_idx] / 4, 576),
    };
    let padding = u32::from((h[2] >> 1) & 1);
    let len = samples / 8 * kbps * 1000 / rate + padding;
    Some((len as usize, samples, rate))
}

/// Byte length of a leading ID3v2 tag (0 if none), from its 10-byte header.
fn id3_len(h: &[u8]) -> usize {
    if h.len() < 10 || !h.starts_with(b"ID3") {
        return 0;
    }
    let size = h[6..10]
        .iter()
        .fold(0usize, |acc, b| (acc << 7) | usize::from(b & 0x7F));
    let footer = if h[5] & 0x10 != 0 { 10 } else { 0 };
    10 + size + footer
}

/// Unrounded duration in ms; summed per file so chapter marks don't accumulate rounding drift.
fn duration_ms_f64(bytes: &[u8]) -> f64 {
    let mut i = id3_len(bytes);
    let mut ms = 0.0;
    let mut first = true;
    while i + 4 <= bytes.len() {
        let Some((len, samples, rate)) = parse_header(&bytes[i..]) else {
            i += 1; // resync on garbage
            continue;
        };
        if i + len > bytes.len() {
            break; // truncated trailing frame
        }
        let frame = &bytes[i..i + len];
        let is_tag_frame = first
            && frame[4..]
                .windows(4)
                .take(40)
                .any(|w| w == b"Xing" || w == b"Info");
        if !is_tag_frame {
            ms += f64::from(samples) * 1000.0 / f64::from(rate);
        }
        first = false;
        i += len;
    }
    ms
}

/// Exact duration from counting MPEG frames (skips ID3/Xing).
pub fn mp3_duration_ms(bytes: &[u8]) -> u64 {
    duration_ms_f64(bytes).round() as u64
}

/// Concatenate all chunk files into `out` (write to temp + rename), prepend ID3v2 with TIT2/TPE1/TLEN
/// and CHAP+CTOC frames computed from frame counts. Chapters with no files are omitted.
pub fn merge_book(
    chapters: &[ChapterInput],
    out: &Path,
    meta: &BookMeta,
) -> anyhow::Result<MergeResult> {
    let chapters: Vec<&ChapterInput> = chapters
        .iter()
        .filter(|c| !c.chunk_files.is_empty())
        .collect();
    let mut marks = Vec::with_capacity(chapters.len());
    let mut cum = 0.0_f64;
    for ch in &chapters {
        let start_ms = cum.round() as u64;
        for f in &ch.chunk_files {
            let bytes = fs::read(f).with_context(|| format!("reading {}", f.display()))?;
            cum += duration_ms_f64(&bytes);
        }
        marks.push(ChapterMark {
            title: ch.title.clone(),
            start_ms,
            end_ms: cum.round() as u64,
        });
    }
    let total_ms = cum.round() as u64;

    let mut tag = id3::Tag::new();
    tag.set_title(meta.title.as_str());
    tag.set_album(meta.title.as_str());
    tag.set_artist(meta.author.as_deref().unwrap_or(&meta.voice));
    tag.set_genre("Speech");
    tag.set_duration(u32::try_from(total_ms).unwrap_or(u32::MAX));
    let ids: Vec<String> = (0..marks.len()).map(|i| format!("chp{i}")).collect();
    for (id, m) in ids.iter().zip(&marks) {
        tag.add_frame(Chapter {
            element_id: id.clone(),
            start_time: u32::try_from(m.start_ms).unwrap_or(u32::MAX),
            end_time: u32::try_from(m.end_ms).unwrap_or(u32::MAX),
            start_offset: u32::MAX, // 0xFFFFFFFF = "use times, not byte offsets"
            end_offset: u32::MAX,
            frames: vec![Frame::text("TIT2", m.title.as_str())],
        });
    }
    tag.add_frame(TableOfContents {
        element_id: "toc".into(),
        top_level: true,
        ordered: true,
        elements: ids,
        frames: Vec::new(),
    });

    let mut tmp = out.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let write = || -> anyhow::Result<()> {
        let mut file = File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
        tag.write_to(&mut file, Version::Id3v23)?;
        for f in chapters.iter().flat_map(|c| &c.chunk_files) {
            let mut src = File::open(f).with_context(|| format!("opening {}", f.display()))?;
            io::copy(&mut src, &mut file)?;
        }
        file.sync_all()?;
        fs::rename(&tmp, out).with_context(|| format!("renaming to {}", out.display()))?;
        Ok(())
    };
    if let Err(e) = write() {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(MergeResult {
        total_ms,
        chapters: marks,
    })
}

/// Stream a ZIP (STORED) of `NN_<sanitized chapter title>.mp3` files to a non-seekable writer,
/// cutting the merged MP3 (ID3 tag skipped) at the frame boundary nearest each chapter's
/// `start_ms`. `chapters` must be in order (as stored after `merge_book`).
pub fn write_chapters_zip<W: Write>(
    w: W,
    merged: &Path,
    chapters: &[ChapterMark],
) -> anyhow::Result<()> {
    let file = File::open(merged).with_context(|| format!("opening {}", merged.display()))?;
    let len = file.metadata()?.len();
    let mut f = BufReader::new(file);
    let mut head = [0u8; 10];
    f.read_exact(&mut head)?;
    let mut pos = id3_len(&head) as u64;
    f.seek(SeekFrom::Start(pos))?;
    let mut cuts = vec![pos];
    let mut bounds = chapters
        .iter()
        .skip(1)
        .map(|c| c.start_ms as f64)
        .peekable();
    let (mut ms, mut hdr) = (0.0, [0u8; 4]);
    while bounds.peek().is_some() && f.read_exact(&mut hdr).is_ok() {
        let Some((flen, samples, rate)) = parse_header(&hdr) else {
            f.seek_relative(-3)?; // resync on garbage
            pos += 1;
            continue;
        };
        let frame_ms = f64::from(samples) * 1000.0 / f64::from(rate);
        while bounds.next_if(|&b| ms + frame_ms / 2.0 > b).is_some() {
            cuts.push(pos);
        }
        ms += frame_ms;
        f.seek_relative(flen as i64 - 4)?;
        pos += flen as u64;
    }
    cuts.resize(chapters.len().max(1), len); // marks past the end of the audio
    cuts.push(len);

    let mut zip = zip::ZipWriter::new_stream(w);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (i, (ch, r)) in chapters.iter().zip(cuts.windows(2)).enumerate() {
        zip.start_file(
            format!("{:02}_{}.mp3", i + 1, sanitize_filename(&ch.title)),
            opts,
        )?;
        f.seek(SeekFrom::Start(r[0]))?;
        io::copy(&mut f.by_ref().take(r[1] - r[0]), &mut zip)?;
    }
    zip.finish()?;
    Ok(())
}

/// Filesystem/URL-safe name: letters (any script), digits and `-`; whitespace/`_` runs → one `_`;
/// everything else (path separators, punctuation, control chars) dropped; max 60 chars.
pub fn sanitize_filename(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() || c == '-' {
            out.push(c);
        } else if (c.is_whitespace() || c == '_') && !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    let out: String = out.chars().take(60).collect();
    let out = out.trim_end_matches('_');
    if out.is_empty() {
        "chapter".into()
    } else {
        out.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::mp3_bytes;
    use std::io::{Cursor, Read};

    /// Write-only wrapper so the zip writer cannot seek.
    struct NoSeek<'a>(&'a mut Vec<u8>);
    impl Write for NoSeek<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn tone(ms: u32, hz: f32) -> Vec<u8> {
        let n = 44100 * ms as usize / 1000;
        let s: Vec<f32> = (0..n)
            .map(|i| (i as f32 * hz * std::f32::consts::TAU / 44100.0).sin() * 0.3)
            .collect();
        mp3_bytes(&s, 44100, 64).unwrap()
    }

    /// Chapters: "Intro" (2 chunks), "Empty" (empty), "Ending" (3 chunks).
    fn fixture(dir: &Path) -> Vec<ChapterInput> {
        let mut n = 0;
        let mut files = |count: usize| -> Vec<PathBuf> {
            (0..count)
                .map(|_| {
                    n += 1;
                    let p = dir.join(format!("{n:06}.mp3"));
                    fs::write(&p, tone(300 + 100 * n, 220.0 * n as f32)).unwrap();
                    p
                })
                .collect()
        };
        vec![
            ChapterInput {
                title: "Intro".into(),
                chunk_files: files(2),
            },
            ChapterInput {
                title: "Empty".into(),
                chunk_files: vec![],
            },
            ChapterInput {
                title: "Ending".into(),
                chunk_files: files(3),
            },
        ]
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sts-merge-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn duration_skips_id3_xing_and_garbage() {
        let raw = tone(1000, 440.0);
        let base = mp3_duration_ms(&raw);
        assert!((1000..1100).contains(&base), "{base}");
        // A leading ID3 tag + garbage between frames must not change the count.
        let (len, _, _) = parse_header(&raw).unwrap();
        let mut with_tag = b"ID3\x03\x00\x00\x00\x00\x00\x05hello".to_vec();
        with_tag.extend_from_slice(&raw[..len]);
        with_tag.extend_from_slice(b"\x00\xFFjunk");
        with_tag.extend_from_slice(&raw[len..]);
        assert_eq!(mp3_duration_ms(&with_tag), base);
        // A leading Xing frame is not audio.
        let mut xing = raw[..len].to_vec();
        xing[4..].fill(0);
        xing[4 + 17..4 + 21].copy_from_slice(b"Xing");
        xing.extend_from_slice(&raw);
        assert_eq!(mp3_duration_ms(&xing), base);
    }

    #[test]
    fn merge_writes_chapters() {
        let dir = temp_dir("book");
        let chapters = fixture(&dir);
        let out = dir.join("book.mp3");
        let meta = BookMeta {
            title: "Zaļā grāmata".into(),
            author: None,
            voice: "M1".into(),
        };
        let res = merge_book(&chapters, &out, &meta).unwrap();
        assert!(!dir.join("book.mp3.tmp").exists());

        let expected: f64 = chapters
            .iter()
            .flat_map(|c| &c.chunk_files)
            .map(|f| duration_ms_f64(&fs::read(f).unwrap()))
            .sum();
        assert_eq!(res.total_ms, expected.round() as u64);
        assert_eq!(res.chapters.len(), 2);
        assert_eq!(res.chapters[0].start_ms, 0);
        assert_eq!(res.chapters[0].end_ms, res.chapters[1].start_ms);
        assert_eq!(res.chapters[1].end_ms, res.total_ms);
        assert!(res.chapters.iter().all(|m| m.start_ms < m.end_ms));

        let tag = id3::Tag::read_from_path(&out).unwrap();
        assert_eq!(tag.title(), Some("Zaļā grāmata"));
        assert_eq!(tag.artist(), Some("M1"));
        assert_eq!(tag.album(), Some("Zaļā grāmata"));
        assert_eq!(tag.duration(), Some(res.total_ms as u32));
        let chaps: Vec<&Chapter> = tag.chapters().collect();
        assert_eq!(chaps.len(), 2);
        for (c, m) in chaps.iter().zip(&res.chapters) {
            assert_eq!(
                (u64::from(c.start_time), u64::from(c.end_time)),
                (m.start_ms, m.end_ms)
            );
            let title = c.frames.iter().find(|f| f.id() == "TIT2").unwrap();
            assert_eq!(title.content().text(), Some(m.title.as_str()));
        }
        assert_eq!(chaps[0].element_id, "chp0");
        let toc: Vec<&TableOfContents> = tag.tables_of_contents().collect();
        assert_eq!(toc.len(), 1);
        assert!(toc[0].top_level && toc[0].ordered);
        assert_eq!(toc[0].elements, ["chp0", "chp1"]);

        // Audio after the tag is exactly the concatenated chunks.
        let bytes = fs::read(&out).unwrap();
        let tag_len = 10
            + bytes[6..10]
                .iter()
                .fold(0usize, |a, b| (a << 7) | usize::from(*b));
        assert_eq!(bytes[tag_len], 0xFF);
        assert_eq!(mp3_duration_ms(&bytes[tag_len..]), res.total_ms);
        assert_eq!(mp3_duration_ms(&bytes), res.total_ms);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn zip_splits_merged_mp3_by_marks() {
        let dir = temp_dir("zip");
        let chapters = fixture(&dir);
        let out = dir.join("book.mp3");
        let meta = BookMeta {
            title: "B".into(),
            author: None,
            voice: "M1".into(),
        };
        let res = merge_book(&chapters, &out, &meta).unwrap();
        let expected: Vec<Vec<u8>> = [&chapters[0], &chapters[2]]
            .iter()
            .map(|ch| {
                ch.chunk_files
                    .iter()
                    .flat_map(|f| fs::read(f).unwrap())
                    .collect()
            })
            .collect();
        for f in chapters.iter().flat_map(|c| &c.chunk_files) {
            fs::remove_file(f).unwrap(); // must work after chunk cleanup
        }
        let mut buf = Vec::new();
        write_chapters_zip(NoSeek(&mut buf), &out, &res.chapters).unwrap();

        let mut zip = zip::ZipArchive::new(Cursor::new(buf)).unwrap();
        assert_eq!(zip.len(), 2);
        for (i, name) in ["01_Intro.mp3", "02_Ending.mp3"].into_iter().enumerate() {
            let mut entry = zip.by_index(i).unwrap();
            assert_eq!(entry.name().unwrap(), name);
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            assert_eq!(data, expected[i]);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_filename("Zaļā grāmata: 1/2"), "Zaļā_grāmata_12");
        assert_eq!(sanitize_filename("../\u{0}\t"), "chapter");
        assert_eq!(sanitize_filename("  a  b_ "), "a_b");
        assert_eq!(sanitize_filename(&"x".repeat(100)).len(), 60);
    }
}
