//! Keeps book chunks within the engine's chunk length.
use super::JobError;
use crate::audio;
use crate::chunker::{BookChunk, split_for_tts};
use crate::input::Book;

/// Longest document (characters to speak): ~5x a very long novel. Bounds memory and the
/// single DB transaction that stores its chunks, during which other requests wait.
const MAX_DOC_CHARS: usize = 20_000_000;

/// Pause after every piece of a re-split chunk but the last.
const INNER_PAUSE_MS: u32 = 300;

/// Bitrate and document size limits.
pub(super) fn check_size(book: &Book, bitrate_kbps: u32) -> Result<(), JobError> {
    let invalid = |m: String| Err(JobError::Invalid(m));
    if !audio::BITRATES.contains(&bitrate_kbps) {
        return invalid(format!("bitrate_kbps must be one of {:?}", audio::BITRATES));
    }
    let chars: usize = book.chapters.iter().map(|c| c.text.chars().count()).sum();
    if chars > MAX_DOC_CHARS {
        return invalid(format!(
            "the document has {chars} characters; the limit is {MAX_DOC_CHARS}"
        ));
    }
    Ok(())
}

/// `chunk_book`, then re-splits chunks longer than `max_chars`; the original pause goes after the last piece.
pub fn chunk_book(book: &Book, lang: &str, max_chars: usize) -> Vec<BookChunk> {
    fit(crate::chunker::chunk_book(book, lang), lang, max_chars)
}

fn fit(chunks: Vec<BookChunk>, lang: &str, max_chars: usize) -> Vec<BookChunk> {
    let mut out = Vec::with_capacity(chunks.len());
    for c in chunks {
        if c.text.chars().count() <= max_chars {
            out.push(c);
            continue;
        }
        let pieces = split_for_tts(&c.text, lang, max_chars);
        let last = pieces.len().saturating_sub(1);
        for (i, text) in pieces.into_iter().enumerate() {
            out.push(BookChunk {
                chapter_idx: c.chapter_idx,
                text,
                pause_after_ms: if i == last {
                    c.pause_after_ms
                } else {
                    INNER_PAUSE_MS
                },
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_chunk_is_split_and_pause_kept_on_last() {
        let long = "Word one here. ".repeat(20);
        let chunk = |text: &str| BookChunk {
            chapter_idx: 3,
            text: text.trim().into(),
            pause_after_ms: 700,
        };
        let out = fit(vec![chunk("short"), chunk(&long)], "en", 60);
        assert_eq!(out[0].text, "short");
        assert!(out.len() > 2);
        assert!(
            out.iter()
                .all(|c| c.chapter_idx == 3 && c.text.chars().count() <= 60)
        );
        assert_eq!(out.last().unwrap().pause_after_ms, 700);
        assert!(
            out[1..out.len() - 1]
                .iter()
                .all(|c| c.pause_after_ms == INNER_PAUSE_MS)
        );
        assert_eq!(out[0].pause_after_ms, 700);
    }
}
