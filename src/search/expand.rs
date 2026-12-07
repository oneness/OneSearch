//! The declaration a hit belongs to, and the purpose its file states.
//!
//! The chunker usually puts a declaration and the documentation above it in one
//! chunk, so a hit answers a question on its own. A block longer than the chunk
//! size is cut by the line splitter instead, and the pieces in the middle
//! declare nothing: a hit there is a few lines out of a function body, which no
//! reader can use and which a whole-file read has to resolve. Every piece is in
//! the index, so the declaration can be put back together without touching the
//! disk and without re-parsing it.
//!
//! Both lookups are reads over the chunk list. Nothing here changes a rank: the
//! caller has already chosen the order.

use crate::search::chunking;
use crate::search::index::same_path;
use crate::search::types::{Chunk, SourceType};

/// A block larger than this is left as the chunk that matched. Past a few
/// thousand characters a reader wants the range and `related`, not more context.
const MAX_SPAN_CHARS: usize = 4_000;

/// The longest purpose line shown beside a file, in characters.
const PURPOSE_CHARS: usize = 96;

/// The declaration a hit belongs to.
pub(crate) struct Span {
    pub start_line: u32,
    pub end_line: u32,
    pub content: String,
}

/// The chunks of every file a result set names, in line order.
///
/// Built in one pass, because a view that widens three hits off ten results
/// would otherwise walk the whole index once per hit.
pub(crate) struct Files<'a> {
    files: Vec<(&'a str, Vec<&'a Chunk>)>,
}

impl<'a> Files<'a> {
    /// Collect the chunks of the files `hits` name, and of no others.
    pub(crate) fn new(chunks: &'a [Chunk], hits: &[&str]) -> Self {
        let mut files: Vec<(&'a str, Vec<&'a Chunk>)> = Vec::new();
        for chunk in chunks {
            if !hits.iter().any(|hit| same_path(hit, &chunk.file_path)) {
                continue;
            }
            match files
                .iter_mut()
                .find(|(path, _)| same_path(path, &chunk.file_path))
            {
                Some((_, parts)) => parts.push(chunk),
                None => files.push((&chunk.file_path, vec![chunk])),
            }
        }
        for (_, parts) in files.iter_mut() {
            parts.sort_by_key(|chunk| (chunk.start_line, chunk.end_line));
        }
        Self { files }
    }

    /// The chunks this view collected for a file, in line order.
    pub(crate) fn parts(&self, file_path: &str) -> Option<&[&'a Chunk]> {
        self.files
            .iter()
            .find(|(path, _)| same_path(path, file_path))
            .map(|(_, parts)| parts.as_slice())
    }

    /// The declaration `hit` belongs to, put back together from its file.
    ///
    /// `None` when the hit already declares something — the chunker gave it its
    /// documentation, so there is nothing to widen — and when the pieces are not
    /// contiguous, are too large, or would widen to nothing. A span whose line
    /// numbers skip would send a reader to the wrong lines, which is worse than
    /// the fragment it replaces.
    pub(crate) fn span(&self, hit: &Chunk) -> Option<Span> {
        // A session record is one turn of a log and its own unit, so it is never
        // widened — the same rule output folding applies. Gluing consecutive
        // records together would print a day's conversation as one block.
        if !hit.declarations.is_empty() || hit.source_type == SourceType::Session {
            return None;
        }
        let parts = self.parts(&hit.file_path)?;
        let at = parts.iter().position(|chunk| {
            chunk.start_line == hit.start_line && chunk.end_line == hit.end_line
        })?;
        // Back to the chunk that heads the block, then forward to its last
        // piece: the middle of a split block declares nothing, and the head is
        // the first piece that does.
        let mut first = at;
        while first > 0
            && parts[first].declarations.is_empty()
            && touches(parts[first - 1], parts[first])
        {
            first -= 1;
        }
        // A run that reaches the top of the file is the file's opening block
        // whether or not it declares anything: a table of contents in `pub mod`
        // lines is as much an answer as a function is.
        if first > 0 && parts[first].declarations.is_empty() {
            return None;
        }
        let mut last = at;
        while last + 1 < parts.len()
            && parts[last + 1].declarations.is_empty()
            && touches(parts[last], parts[last + 1])
        {
            last += 1;
        }
        if (first, last) == (at, at) {
            return None;
        }
        let content = parts[first..=last]
            .iter()
            .map(|chunk| chunk.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if content.chars().count() > MAX_SPAN_CHARS {
            return None;
        }
        Some(Span {
            start_line: parts[first].start_line,
            end_line: parts[last].end_line,
            content,
        })
    }

    /// The module's own statement of purpose: its first comment line, without
    /// the markers.
    ///
    /// This is the one line that says what a file is for, and it is what a list
    /// of ten hits needs to be read as a list rather than opened one at a time.
    /// A file that opens with code states no purpose, and gets none.
    pub(crate) fn purpose(&self, file_path: &str) -> Option<String> {
        purpose_line(&self.parts(file_path)?.first()?.content)
    }
}

/// Whether `next` begins where `previous` ends, so the two can be shown as one
/// block.
fn touches(previous: &Chunk, next: &Chunk) -> bool {
    previous.end_line.saturating_add(1) >= next.start_line
}

fn purpose_line(content: &str) -> Option<String> {
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // A shebang and a Rust inner attribute open a file without describing
        // it, so the statement of purpose is whatever follows.
        if line.starts_with("#!") {
            continue;
        }
        if !chunking::is_comment_line(line) {
            return None;
        }
        let text = line
            .trim_start_matches("//!")
            .trim_start_matches("///")
            .trim_start_matches("//")
            .trim_start_matches("/*")
            .trim_start_matches('#')
            .trim_start_matches('*')
            .trim_end_matches("*/")
            .trim();
        // A licence header opens most files in a large repository and says the
        // same thing about every one of them, so it is not this file's purpose.
        // Measured on Medplum (5,212 files): without this skip, every hit in a
        // result carried "SPDX-FileCopyrightText: Copyright …" and sixty bytes.
        if is_licence(text) {
            continue;
        }
        if !text.is_empty() {
            return Some(clip(text));
        }
    }
    None
}

/// Whether a comment line is a licence or copyright marker rather than prose.
fn is_licence(text: &str) -> bool {
    [
        "SPDX-",
        "Copyright",
        "copyright",
        "Licensed under",
        "@license",
    ]
    .iter()
    .any(|marker| text.starts_with(marker))
}

fn clip(text: &str) -> String {
    if text.chars().count() <= PURPOSE_CHARS {
        return text.to_owned();
    }
    text.chars()
        .take(PURPOSE_CHARS - 3)
        .chain("...".chars())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::chunking::declarations;
    use crate::search::types::SourceType;

    fn chunk(path: &str, start: u32, end: u32, content: &str) -> Chunk {
        Chunk {
            content: content.into(),
            file_path: path.into(),
            source_type: SourceType::Code,
            start_line: start,
            end_line: end,
            language: Some("rs".into()),
            is_test: false,
            declarations: declarations::from_text(content),
        }
    }

    fn files(chunks: &[Chunk]) -> Files<'_> {
        let hits: Vec<&str> = chunks.iter().map(|c| c.file_path.as_str()).collect();
        Files::new(chunks, &hits)
    }

    /// The splitter cuts a long block into pieces that declare nothing. Shown
    /// alone, a middle piece is lines out of a body; shown as its block, it is
    /// the answer.
    #[test]
    fn a_fragment_is_shown_as_the_declaration_it_came_out_of() {
        let chunks = vec![
            chunk("src/big.rs", 10, 20, "fn big() {"),
            chunk("src/big.rs", 21, 30, "    let x = 1;"),
            chunk("src/big.rs", 31, 40, "}"),
        ];
        let span = files(&chunks).span(&chunks[1]).unwrap();
        assert_eq!((span.start_line, span.end_line), (10, 40));
        assert_eq!(span.content, "fn big() {\n    let x = 1;\n}");
    }

    /// A chunk the chunker gave a declaration to is complete already; widening
    /// it would re-print the file a block at a time.
    #[test]
    fn a_chunk_that_declares_something_is_left_alone() {
        let chunks = vec![
            chunk("src/a.rs", 1, 9, "fn alpha() {}"),
            chunk("src/b.rs", 10, 20, "fn beta() {"),
        ];
        assert!(files(&chunks).span(&chunks[0]).is_none());
    }

    /// A gap means the pieces are not one block, and a span printed across it
    /// would send a reader to the wrong lines.
    #[test]
    fn a_gap_stops_the_widening() {
        let chunks = vec![
            chunk("src/a.rs", 10, 20, "fn alpha() {"),
            chunk("src/a.rs", 25, 30, "    let x = 1;"),
        ];
        assert!(files(&chunks).span(&chunks[1]).is_none());
    }

    /// A fragment at the top of a file is already everything there is to show.
    #[test]
    fn a_fragment_with_nothing_to_widen_to_stays_a_fragment() {
        let chunks = [chunk("src/a.rs", 1, 4, "    let x = 1;")];
        assert!(files(&chunks).span(&chunks[0]).is_none());
    }

    /// A session record is one turn of a log, not a fragment of a declaration:
    /// the record above it answers a different question, so widening one would
    /// print a day's conversation as a single block.
    #[test]
    fn a_session_record_is_never_widened() {
        let mut record = chunk("day.jsonl", 1, 1, "User: how does ranking work");
        record.source_type = SourceType::Session;
        let mut next = chunk("day.jsonl", 2, 2, "ToolCall: bash ls");
        next.source_type = SourceType::Session;
        let chunks = [record, next];
        assert!(files(&chunks).span(&chunks[1]).is_none());
    }

    /// A run of pieces that reaches the top of the file is the file's opening
    /// block, whether or not a declaration heads it: a table of contents in
    /// `pub mod` lines answers "what is in here" where a bare line cannot.
    #[test]
    fn a_run_that_reaches_the_top_of_the_file_is_the_opening_block() {
        let chunks = vec![
            chunk("src/ranking.rs", 1, 5, "//! The module list."),
            chunk("src/ranking.rs", 6, 17, "pub mod penalties;"),
        ];
        let span = files(&chunks).span(&chunks[1]).unwrap();
        assert_eq!((span.start_line, span.end_line), (1, 17));
        assert_eq!(span.content, "//! The module list.\npub mod penalties;");
    }

    /// Other files in the index are not this hit's neighbours.
    #[test]
    fn only_the_hits_own_file_is_reassembled() {
        let chunks = [
            chunk("src/a.rs", 1, 9, "fn alpha() {"),
            chunk("src/other.rs", 10, 20, "    let x = 1;"),
        ];
        let named = [chunks[0].clone()];
        let files = files(&named);
        assert!(files.span(&chunks[1]).is_none());
        assert!(files.purpose("src/other.rs").is_none());
    }

    /// The purpose is the file's own summary, and the markers are not part of it.
    #[test]
    fn the_purpose_is_the_first_comment_line_without_its_markers() {
        for (content, expected) in [
            ("//! The ranking core.\nuse x;", "The ranking core."),
            ("/// Documents the module.", "Documents the module."),
            ("# A Python module doc.", "A Python module doc."),
            ("/*\n * Block style.\n */", "Block style."),
            // A shebang and an inner attribute say how the file is packaged.
            ("#!/usr/bin/env python\n# Reads the log.", "Reads the log."),
            ("#![allow(dead_code)]\n//! Real purpose.", "Real purpose."),
        ] {
            assert_eq!(
                purpose_line(content).as_deref(),
                Some(expected),
                "{content}"
            );
        }
    }

    /// A licence header opens most files in a large repository and says nothing
    /// about any of them, so the purpose is what follows it — or nothing.
    #[test]
    fn a_licence_header_is_not_a_files_purpose() {
        // Medplum's header, then the real purpose.
        assert_eq!(
            purpose_line(
                "// SPDX-FileCopyrightText: Copyright Orangebot, Inc.\n\
                 // SPDX-License-Identifier: Apache-2.0\n\
                 //! Scores a practitioner for a slot."
            ),
            Some("Scores a practitioner for a slot.".to_owned())
        );
        // A header with nothing after it states no purpose at all.
        assert_eq!(purpose_line("// SPDX-License-Identifier: Apache-2.0"), None);
        assert_eq!(purpose_line("/* Copyright (c) 2026 Medplum */"), None);
    }

    #[test]
    fn a_file_that_opens_with_code_states_no_purpose() {
        assert!(purpose_line("use std::fmt;\n//! Too late.").is_none());
        assert!(purpose_line("").is_none());
        assert!(purpose_line("#![allow(dead_code)]").is_none());
    }

    /// A purpose is one line in a list, not a paragraph.
    #[test]
    fn a_long_purpose_is_clipped() {
        let long = format!("//! {}", "word ".repeat(40));
        let purpose = purpose_line(&long).unwrap();
        assert_eq!(purpose.chars().count(), PURPOSE_CHARS);
        assert!(purpose.ends_with("..."));
    }
}
