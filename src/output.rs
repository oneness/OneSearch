//! How a result set is rendered, and what "one hit per file" means.
//!
//! Kept out of `main` so the policy — the fold, the names beside a hit, the score
//! scale, the one block and the next command — can be read and tested without a
//! command line around it. Nothing here decides what ranks; it decides what a
//! reader sees of what ranked.

use crate::search::{
    chunking, expand,
    filter::Filter,
    index::SearchIndex,
    types::{Chunk, ExplainedResult, PlanFile, PlanRange, SearchResult, SourceType},
};
use anyhow::Result;

/// How many candidates to fetch per wanted file when repeats are folded away.
///
/// Distinct files are what a reader spends a slot on, and a file's second chunk
/// is usually a sibling of its first. Three is enough headroom for the repeats
/// seen in practice without asking the index for a materially different query.
pub const PER_FILE_PREFETCH: usize = 3;

/// How many hit blocks a text render prints after the list.
///
/// The blocks are almost the whole cost of the view: measured over the relevance
/// suites, printing every hit's block is three times the bytes of printing one,
/// and a reader answering one question reads the first. The rest stay as
/// locations, which cost a line each and are what the reader asks about next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocks {
    /// The best hit only.
    One,
    /// Every hit, for `--all`.
    All,
    /// Locations only: a batch line past the soft cap. The reader is told how
    /// to get the block instead of paying for it on a query it may not need.
    List,
}

/// How many declaration names a hit's list line shows.
///
/// A name is the word the reader's next query is made of, so the line carries
/// the first few; a module's header declares several and the rest are one
/// command away.
const ANNOTATION_NAMES: usize = 3;

/// Search for `query`, folding repeats of a file away when `fold` is set.
///
/// One candidate pool for both modes: `--json` and `--all` take the
/// first `top_k` of it, while folding fetches the whole window so repeats of a
/// file do not leave the text output short of `top_k` files. Both the one-shot
/// and the batch path go through here.
pub fn ranked(
    index: &SearchIndex,
    query: &str,
    top_k: usize,
    filter: Filter,
    fold: bool,
) -> Result<Vec<ExplainedResult>> {
    let depth = top_k.saturating_mul(PER_FILE_PREFETCH);
    // The result cap and the candidate depth are different windows: folding
    // needs the larger one to find distinct files behind repeated chunks.
    let fetch = if fold { depth } else { top_k };
    let results = index.search_explained_with_depth(query, fetch, filter, depth)?;
    Ok(if fold {
        fold_to_files(results, top_k)
    } else {
        results
    })
}

/// The first line of a chunk that declares something, for the index: comments
/// and blank lines describe a chunk, the declaration identifies it.
pub fn label(content: &str) -> String {
    let line = content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !chunking::is_comment_line(line))
        .or_else(|| content.lines().map(str::trim).find(|line| !line.is_empty()))
        .unwrap_or("");
    let mut out: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if out.chars().count() > 72 {
        out = out.chars().take(69).collect::<String>() + "...";
    }
    out
}

/// Keeps the best chunk of each file, in rank order, up to `k` files.
///
/// A session log is the exception: one `.jsonl` file is a whole run, so two
/// matches in it can be different turns answering different questions. There the
/// record — the line — is the unit, or a day's log can only ever fill one slot.
pub fn fold_to_files(results: Vec<ExplainedResult>, k: usize) -> Vec<ExplainedResult> {
    let mut seen: Vec<String> = Vec::new();
    let mut kept = Vec::new();
    for item in results {
        let chunk = &item.result.chunk;
        let key = if chunk.source_type == SourceType::Session {
            format!("{}:{}", chunk.file_path, chunk.start_line)
        } else {
            chunk.file_path.clone()
        };
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        kept.push(item);
        if kept.len() == k {
            break;
        }
    }
    kept
}

/// How many ranges one file contributes to a read plan.
///
/// Enough to cover the matching block and its immediate neighbours without
/// turning the plan into a second copy of the file.
pub const PLAN_RANGES_PER_FILE: usize = 24;

fn plan_terms(query: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "where", "what", "when", "which", "this", "that", "with", "from", "into", "have", "does",
        "should", "would", "could", "there", "their", "about", "after", "before", "error", "issue",
        "test",
    ];
    let mut terms: Vec<String> = Vec::new();
    for term in query.split(|character: char| !character.is_alphanumeric()) {
        let lowered = term.to_lowercase();
        if lowered.len() >= 4 && !STOP.contains(&lowered.as_str()) && !terms.contains(&lowered) {
            terms.push(lowered);
        }
    }
    terms
}

fn overlap(content: &str, terms: &[String]) -> usize {
    let words: std::collections::BTreeSet<String> = content
        .split(|character: char| !character.is_alphanumeric())
        .map(str::to_lowercase)
        .collect();
    terms.iter().filter(|term| words.contains(*term)).count()
}

/// A read plan: the top distinct files, each with the indexed blocks worth
/// opening. Blocks are chosen by query-term overlap, then proximity to the
/// matching block. Language-agnostic: it only uses chunk boundaries and text.
/// How many other blocks of the printed file a text result names.
///
/// The ranking picks a chunk, and the declaration a reader came for is often the
/// next one in the same file: measured over the relevance suites, fifteen of the
/// sixteen answers one search did not print sat in a plan range of the file it
/// did print. Three is enough to cover that without turning the block into a
/// file outline.
const ALSO_RANGES: usize = 8;

pub fn plan(
    index: &SearchIndex,
    query: &str,
    results: &[ExplainedResult],
    per_file: usize,
) -> Vec<PlanFile> {
    let terms = plan_terms(query);
    let mut seen: Vec<&str> = Vec::new();
    let mut files = Vec::new();
    for item in results {
        let path = item.result.chunk.file_path.as_str();
        if seen.contains(&path) {
            continue;
        }
        seen.push(path);
        let mut nearby: Vec<_> = index
            .chunks()
            .iter()
            .filter(|chunk| {
                chunk.file_path == path
                    && chunk.source_type == item.result.chunk.source_type
                    && !chunk.is_test
            })
            .collect();
        if nearby.is_empty() {
            nearby.push(&item.result.chunk);
        }
        let top_start = item.result.chunk.start_line;
        let top_end = item.result.chunk.end_line;
        nearby.sort_by_key(|chunk| {
            let is_top = chunk.start_line == top_start && chunk.end_line == top_end;
            (
                !is_top,
                std::cmp::Reverse(overlap(&chunk.content, &terms)),
                chunk.start_line.abs_diff(top_start),
                chunk.start_line,
                chunk.end_line,
            )
        });
        nearby.truncate(per_file.max(1));
        nearby.sort_by_key(|chunk| (chunk.start_line, chunk.end_line));

        let ranges: Vec<PlanRange> = nearby
            .into_iter()
            .map(|chunk| PlanRange {
                start_line: chunk.start_line,
                end_line: chunk.end_line,
                label: label(&chunk.content),
                declarations: chunk
                    .declarations
                    .iter()
                    .map(|declaration| declaration.name.clone())
                    .collect(),
                top_hit: chunk.start_line == top_start && chunk.end_line == top_end,
                content: (chunk.start_line == top_start && chunk.end_line == top_end)
                    .then(|| chunk.content.clone()),
            })
            .collect();
        let ranges = merge_ranges(ranges);
        files.push(PlanFile {
            file_path: path.to_owned(),
            score: item.result.score,
            ranges,
        });
    }
    files
}

/// Merge adjacent or nearly adjacent blocks so a file outline stays short.
/// A tiny block immediately after a function is part of the same read range.
fn merge_ranges(mut ranges: Vec<PlanRange>) -> Vec<PlanRange> {
    ranges.sort_by_key(|range| (range.start_line, range.end_line));
    let mut out: Vec<PlanRange> = Vec::new();
    for range in ranges {
        if let Some(last) = out.last_mut() {
            let adjacent = range.start_line <= last.end_line.saturating_add(2);
            let size = range.end_line.saturating_sub(last.start_line);
            if adjacent && size <= 80 {
                last.end_line = last.end_line.max(range.end_line);
                last.top_hit |= range.top_hit;
                if last.content.is_none() {
                    last.content = range.content;
                }
                for declaration in range.declarations {
                    if !last.declarations.contains(&declaration) {
                        last.declarations.push(declaration);
                    }
                }
                continue;
            }
        }
        out.push(range);
    }
    out
}

/// How `--explain` names a rank: `None` means the chunk was admitted by the
/// declaration scan rather than retrieved.
fn rank_label(rank: Option<usize>) -> String {
    format!("{rank:?}")
}

/// The text a reader or an agent sees: one line per hit, then the block behind
/// the hits `blocks` selects.
///
/// Pure, so the shape a reader and an agent sees is a value a test can assert
/// rather than something only a terminal can show. The list comes first because
/// a reader — most of all one piping through `head` — must be able to see where
/// every hit is even when the blocks are cut: each hit costs one line here and a
/// dozen below it, so the order decides whether ten hits are visible or four.
///
/// Every line carries the hit's declaration names and its file's purpose, and
/// every block is the declaration the hit belongs to. Both exist to keep the
/// reader out of the files: a bare path sends it in to find out what the hit is,
/// and a fragment sends it in again to find out what the fragment is part of.
pub fn render(
    query: &str,
    results: &[ExplainedResult],
    chunks: &[Chunk],
    explain: bool,
    blocks: Blocks,
) -> String {
    if results.is_empty() {
        return format!("no matches for {query}\n");
    }
    // Scores are relative, not calibrated: the best hit is 100 and the rest are
    // read against it. The raw values are ~0.01 and say nothing on their own.
    let top = results
        .iter()
        .map(|item| item.result.score)
        .fold(0.0_f32, f32::max);
    let top = if top > 0.0 { top } else { 1.0 };

    let hits: Vec<&str> = results
        .iter()
        .map(|item| item.result.chunk.file_path.as_str())
        .collect();
    let files = expand::Files::new(chunks, &hits);
    // One span per hit, used by the list and the blocks alike: a fragment named
    // in the list and a declaration printed below it would be two answers to
    // "where is this".
    let spans: Vec<Option<expand::Span>> = results
        .iter()
        .map(|item| files.span(&item.result.chunk))
        .collect();
    let range = |span: &Option<expand::Span>, chunk: &Chunk| match span {
        Some(span) => (span.start_line, span.end_line),
        None => (chunk.start_line, chunk.end_line),
    };

    let mut out = String::new();
    out.push_str(&format!(
        "{} hits for {query} (100 = best match):\n",
        results.len()
    ));
    for (rank, (item, span)) in results.iter().zip(&spans).enumerate() {
        let chunk = &item.result.chunk;
        let (start, end) = range(span, chunk);
        let score = (item.result.score / top * 100.0).round() as i32;
        out.push_str(&format!(
            "{:>2} {:>3}  {}:{}-{}{}\n",
            rank + 1,
            score,
            chunk.file_path,
            start,
            end,
            annotation(
                &names_at(chunks, chunk, (start, end)),
                files.purpose(&chunk.file_path).as_deref(),
            ),
        ));
    }
    out.push('\n');

    if blocks == Blocks::List && !results.is_empty() {
        out.push_str(
            "  + block withheld (batch cap 3 — run this query alone for its declaration)\n\n",
        );
    }

    let printed = match blocks {
        Blocks::One => 1,
        Blocks::All => results.len(),
        Blocks::List => 0,
    };
    for (rank, (item, span)) in results.iter().zip(&spans).take(printed).enumerate() {
        let chunk = &item.result.chunk;
        let (start, end) = range(span, chunk);
        let body = span
            .as_ref()
            .map_or(chunk.content.as_str(), |span| span.content.as_str());
        out.push_str(&format!(
            "-- {} {}:{}-{}\n{}\n",
            rank + 1,
            chunk.file_path,
            start,
            end,
            numbered(body, start)
        ));
        if explain {
            let b = &item.breakdown;
            out.push_str(&format!(
                "  score = (lexical_rrf {:.6} [rank {}] + exact_definition {:.6}) × definition {:.1} × name {:.2} × noise {:.1}\n\n",
                b.lexical_rrf,
                rank_label(b.lexical_rank),
                b.exact_definition_rrf,
                b.definition_boost,
                b.name_boost,
                b.noise_penalty,
            ));
        }
        // The ranking picked a chunk, not always the declaration the reader came
        // for. The file is already in hand, so name its other blocks worth
        // opening instead of leaving the reader to the whole file.
        if blocks == Blocks::One && chunk.source_type == SourceType::Code {
            for range in also_ranges(&files, &plan_terms(query), chunk, (start, end)) {
                out.push_str(&also_line(&chunk.file_path, &range));
            }
        }
    }
    // The reader's next move, in this tool's own vocabulary: `related` takes the
    // `FILE:LINE` the list already prints, and a caller that has to remember the
    // argument's shape spends a turn on it. A session record has no neighbours
    // to walk, so only a code hit offers the move.
    let next = results.iter().zip(&spans).find_map(|(item, span)| {
        let chunk = &item.result.chunk;
        (chunk.source_type == SourceType::Code)
            .then(|| (chunk.file_path.as_str(), range(span, chunk).0))
    });
    if let Some((file_path, line)) = next {
        out.push_str(&format!("next: related {file_path}:{line}\n"));
    }
    out
}

/// The other declarations of the file a printed block came from.
///
/// Ordered as the plan orders a file's blocks — the query's words, then distance
/// from the block already printed. Distance alone names the answer 35% of the time
/// at a cap of three against 45% with the words first, because the printed block is
/// often a file header and the nearest declarations are then all early in the file;
/// at a cap of eight the two orderings tie, so the words cost nothing. A chunk that
/// declares nothing is a fragment of a neighbour, so only named
/// blocks are offered — the plan merges a file's blocks into contiguous ranges for
/// `--json`, which on a small file collapses to the whole file, and that is not a
/// place to look.
fn also_ranges(
    files: &expand::Files<'_>,
    terms: &[String],
    chunk: &Chunk,
    printed: (u32, u32),
) -> Vec<PlanRange> {
    let Some(parts) = files.parts(&chunk.file_path) else {
        return Vec::new();
    };
    let mut blocks: Vec<&Chunk> = parts
        .iter()
        .copied()
        .filter(|candidate| {
            !candidate.declarations.is_empty()
                && candidate.source_type == chunk.source_type
                && !candidate.is_test
                // The block that was printed is not a place to look: the reader
                // has it.
                && (candidate.end_line < printed.0 || candidate.start_line > printed.1)
        })
        .collect();
    blocks.sort_by_key(|candidate| {
        (
            std::cmp::Reverse(overlap(&candidate.content, terms)),
            gap(printed, (candidate.start_line, candidate.end_line)),
            candidate.start_line,
        )
    });
    blocks.truncate(ALSO_RANGES);
    blocks.sort_by_key(|candidate| candidate.start_line);
    blocks
        .into_iter()
        .map(|candidate| PlanRange {
            start_line: candidate.start_line,
            end_line: candidate.end_line,
            label: label(&candidate.content),
            declarations: candidate
                .declarations
                .iter()
                .map(|declaration| declaration.name.clone())
                .collect(),
            top_hit: false,
            content: None,
        })
        .collect()
}

/// The distance between two line ranges: zero when they touch or overlap.
///
/// Lines between the ranges, not between their starts: the declaration just after
/// the printed block is the nearest one however far down the file it began.
fn gap(left: (u32, u32), right: (u32, u32)) -> u32 {
    right
        .0
        .saturating_sub(left.1)
        .max(left.0.saturating_sub(right.1))
}

/// One line naming another block of the printed file, with the names it declares.
fn also_line(file_path: &str, range: &PlanRange) -> String {
    let names: Vec<&str> = range
        .declarations
        .iter()
        .map(String::as_str)
        .take(ANNOTATION_NAMES)
        .collect();
    format!(
        "also: {file_path}:{}-{}{}\n",
        range.start_line,
        range.end_line,
        annotation(&names, None)
    )
}

/// The lines of a printed block, each carrying the number its file gives it.
///
/// A reader quotes a line into its reply, and the number it quotes has to be the
/// file's. Left to arithmetic over a printed range it is the one thing reliably
/// got wrong — a measured run cited six line numbers that were each five to
/// eleven lines low — so the block states them.
fn numbered(content: &str, start_line: u32) -> String {
    let lines = content.lines().count().max(1);
    let width = (start_line as usize + lines).to_string().len();
    let mut out = String::new();
    for (offset, line) in content.lines().enumerate() {
        let number = start_line + offset as u32;
        // A blank line gets its number and nothing else, the way `cat -n` leaves
        // it: the separator is there to hold the text apart, and there is none.
        if line.trim().is_empty() {
            out.push_str(&format!("{number:>width$}\n"));
        } else {
            out.push_str(&format!("{number:>width$}  {line}\n"));
        }
    }
    out
}

/// What a hit's list line says beside its location: the names it declares, then
/// the purpose its file states.
///
/// Names come first because a name is the word the reader's next query is made
/// of; the purpose is what makes a hit that declares nothing the reader asked
/// about decidable without opening the file.
fn annotation(names: &[&str], purpose: Option<&str>) -> String {
    match (names.is_empty(), purpose) {
        (false, Some(purpose)) => format!("  {}  · {purpose}", names.join(", ")),
        (false, None) => format!("  {}", names.join(", ")),
        (true, Some(purpose)) => format!("  · {purpose}"),
        (true, None) => String::new(),
    }
}

/// The names a hit is known by: what it declares, or — when it is a fragment of a
/// block the renderer widened — what that block declares.
///
/// The widened span does not always begin at the declaration: a chunk holds the
/// documentation above a block as well, so the piece at the span's start can
/// declare nothing while the block two lines later declares the name the reader
/// came for. Any declaring chunk inside the span answers, in line order.
fn names_at<'a>(chunks: &'a [Chunk], chunk: &'a Chunk, span: (u32, u32)) -> Vec<&'a str> {
    let inside = |candidate: &&Chunk| {
        candidate.source_type == chunk.source_type
            && candidate.file_path == chunk.file_path
            && span.0 <= candidate.start_line
            && candidate.end_line <= span.1
            && !candidate.declarations.is_empty()
    };
    let mut within: Vec<&Chunk> = chunks.iter().filter(inside).collect();
    within.sort_by_key(|candidate| candidate.start_line);
    let source = within.first().copied().unwrap_or(chunk);
    source
        .declarations
        .iter()
        .map(|declaration| declaration.name.as_str())
        .take(ANNOTATION_NAMES)
        .collect()
}

/// The `--json` object for a search: the ranking plus the read plan. The keys
/// are a contract for whatever parses them.
pub fn json(query: &str, results: &[ExplainedResult], files: &[PlanFile]) -> String {
    serde_json::json!({ "query": query, "results": results, "plan": files }).to_string()
}

/// The `--json` object for `related`, whose results carry no breakdown.
pub fn json_related(file_path: &str, line: u32, results: &[SearchResult]) -> String {
    object(&format!("related to {file_path}:{line}"), results)
}

fn object<T: serde::Serialize + ?Sized>(query: &str, results: &T) -> String {
    serde_json::json!({ "query": query, "results": results }).to_string()
}

/// Print the text render.
pub fn print(
    query: &str,
    results: &[ExplainedResult],
    chunks: &[Chunk],
    explain: bool,
    blocks: Blocks,
) {
    print!("{}", render(query, results, chunks, explain, blocks));
}

/// Print the JSON object with the read plan.
pub fn print_json(query: &str, results: &[ExplainedResult], files: &[PlanFile]) {
    println!("{}", json(query, results, files));
}

/// The `related` output. The score is a BM25 score against the seed's own text:
/// it ranks one call's neighbours against each other and is not a percentage.
pub fn render_related(file_path: &str, line: u32, results: &[SearchResult]) -> String {
    if results.is_empty() {
        return format!("no related chunks for {file_path}:{line}\n");
    }
    let mut out = String::new();
    for result in results {
        out.push_str(&format!(
            "{:.2} {}:{}-{}\n{}\n",
            result.score,
            result.chunk.file_path,
            result.chunk.start_line,
            result.chunk.end_line,
            numbered(&result.chunk.content, result.chunk.start_line)
        ));
    }
    out
}

/// Print what [`render_related`] rendered, or the JSON object when `json` is set.
pub fn print_related(file_path: &str, line: u32, results: &[SearchResult], json: bool) {
    if json {
        println!("{}", json_related(file_path, line, results));
        return;
    }
    print!("{}", render_related(file_path, line, results));
}

/// Sizes as a person reads them: the cache holds one file per corpus and they
/// are tens of megabytes, so "27.0 MB" beats a byte count.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        let name = UNITS[unit];
        format!("{value:.1} {name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::types::{Chunk, MatchType, ScoreBreakdown};

    fn result(path: &str, start: u32, score: f32) -> ExplainedResult {
        ExplainedResult {
            result: SearchResult {
                chunk: Chunk {
                    content: String::new(),
                    file_path: path.into(),
                    source_type: SourceType::Code,
                    start_line: start,
                    end_line: start + 4,
                    language: Some("ts".into()),
                    is_test: false,
                    declarations: Vec::new(),
                },
                score,
                match_type: MatchType::Lexical,
            },
            breakdown: ScoreBreakdown {
                lexical_rrf: score,
                ..ScoreBreakdown::default()
            },
        }
    }

    /// A session chunk at `line`, so folding can be tested against a log.
    fn session_result(path: &str, line: u32, score: f32) -> ExplainedResult {
        let mut item = result(path, line, score);
        item.result.chunk.source_type = SourceType::Session;
        item.result.chunk.end_line = line;
        item
    }

    /// A second chunk of a file already listed is a sibling, and spending one of
    /// ten index lines on it costs a distinct file.
    #[test]
    fn folding_keeps_the_best_chunk_of_each_file() {
        let folded = fold_to_files(
            vec![
                result("a.ts", 1, 0.9),
                result("b.ts", 1, 0.8),
                result("a.ts", 40, 0.7),
                result("c.ts", 1, 0.6),
            ],
            10,
        );
        let paths: Vec<&str> = folded
            .iter()
            .map(|item| item.result.chunk.file_path.as_str())
            .collect();
        assert_eq!(paths, ["a.ts", "b.ts", "c.ts"]);
        // The kept chunk is the best-ranked one, not the first seen by line.
        assert_eq!(folded[0].result.chunk.start_line, 1);
    }

    #[test]
    fn one_day_of_sessions_can_fill_more_than_one_slot() {
        // Two turns of the same log answer two different questions; a whole run
        // is one file, so folding by path would show only the first.
        let folded = fold_to_files(
            vec![
                session_result("day.jsonl", 12, 0.9),
                session_result("day.jsonl", 40, 0.8),
                // The same record twice is still one answer.
                session_result("day.jsonl", 40, 0.7),
                session_result("other.jsonl", 3, 0.6),
            ],
            3,
        );
        let kept: Vec<(String, u32)> = folded
            .iter()
            .map(|item| {
                (
                    item.result.chunk.file_path.clone(),
                    item.result.chunk.start_line,
                )
            })
            .collect();
        assert_eq!(
            kept,
            [
                ("day.jsonl".to_owned(), 12),
                ("day.jsonl".to_owned(), 40),
                ("other.jsonl".to_owned(), 3),
            ]
        );
    }

    #[test]
    fn folding_stops_at_the_requested_file_count() {
        let folded = fold_to_files(
            (0..10)
                .map(|i| result(&format!("f{i}.ts"), 1, 0.5))
                .collect(),
            3,
        );
        assert_eq!(folded.len(), 3);
        // The prefetch has to exceed the file count, or a folded repeat would
        // leave the last slot empty rather than filled by the next file.
        let repeated = fold_to_files(
            vec![
                result("a.ts", 1, 0.9),
                result("a.ts", 40, 0.8),
                result("b.ts", 1, 0.7),
                result("c.ts", 1, 0.6),
            ],
            3,
        );
        assert_eq!(
            repeated.len(),
            3,
            "prefetch {PER_FILE_PREFETCH} fills 3 slots"
        );
    }

    #[test]
    fn the_index_names_a_declaration_rather_than_the_licence_header() {
        let content = "// SPDX-License-Identifier: Apache-2.0\n// A note.\n\n/**\n * Docs.\n */\nexport function resolveAvailability(\n  parameters: SchedulingParameters\n): Interval[] {";
        assert_eq!(label(content), "export function resolveAvailability(");
    }

    #[test]
    fn a_chunk_of_only_comments_still_gets_a_label() {
        assert_eq!(
            label("// only a comment\n// and another"),
            "// only a comment"
        );
        assert_eq!(label("   "), "");
    }

    /// The text a reader sees is the tool's other contract — the JSON one has
    /// `--json` — so its shape is asserted, not eyeballed. This pins the order
    /// (every hit once, then one preview), the score scale, the names a hit
    /// declares, and the next command.
    #[test]
    fn text_output_lists_every_hit_once_and_previews_the_best_one() {
        let mut top = result("src/a.ts", 3, 0.02);
        top.result.chunk.end_line = 9;
        top.result.chunk.content = "export function alpha() {}".into();
        top.result.chunk.declarations =
            chunking::declarations::from_text("export function alpha() {}");
        let mut second = result("src/b.ts", 1, 0.01);
        second.result.chunk.content = "const beta = 1;".into();
        let results = vec![top, second];

        assert_eq!(
            render("alpha", &results, &[], false, Blocks::One),
            concat!(
                "2 hits for alpha (100 = best match):\n",
                " 1 100  src/a.ts:3-9  alpha\n",
                " 2  50  src/b.ts:1-5\n",
                "\n",
                "-- 1 src/a.ts:3-9\n3  export function alpha() {}\n\n",
                "next: related src/a.ts:3\n",
            )
        );
        // `--all` gives every hit its block; the list does not change.
        assert_eq!(
            render("alpha", &results, &[], false, Blocks::All),
            concat!(
                "2 hits for alpha (100 = best match):\n",
                " 1 100  src/a.ts:3-9  alpha\n",
                " 2  50  src/b.ts:1-5\n",
                "\n",
                "-- 1 src/a.ts:3-9\n3  export function alpha() {}\n\n",
                "-- 2 src/b.ts:1-5\n1  const beta = 1;\n\n",
                "next: related src/a.ts:3\n",
            )
        );
    }

    /// A chunk as the index holds it, declarations included.
    fn indexed(path: &str, start: u32, end: u32, content: &str) -> Chunk {
        Chunk {
            content: content.into(),
            file_path: path.into(),
            source_type: SourceType::Code,
            start_line: start,
            end_line: end,
            language: Some("ts".into()),
            is_test: false,
            declarations: chunking::declarations::from_text(content),
        }
    }

    /// The list names each hit's declaration and says what its file is for, and
    /// the block behind a hit is the declaration it belongs to — not the
    /// fragment that matched, which a reader would have to open the file to
    /// resolve.
    #[test]
    fn a_hit_line_names_its_declaration_and_its_files_purpose() {
        let index = vec![
            indexed("src/report.rs", 1, 2, "//! Report formatting."),
            indexed("src/report.rs", 3, 9, "fn format_row() {}"),
            indexed("src/report.rs", 10, 12, "    return row;"),
        ];
        let mut fragment = result("src/report.rs", 10, 0.02);
        fragment.result.chunk.end_line = 12;
        fragment.result.chunk.content = "    return row;".into();
        let mut other = result("src/other.rs", 1, 0.01);
        other.result.chunk.content = "const beta = 1;".into();

        assert_eq!(
            render(
                "how is a row formatted",
                &[fragment, other],
                &index,
                false,
                Blocks::One
            ),
            concat!(
                "2 hits for how is a row formatted (100 = best match):\n",
                " 1 100  src/report.rs:3-12  format_row  · Report formatting.\n",
                " 2  50  src/other.rs:1-5\n",
                "\n",
                "-- 1 src/report.rs:3-12\n3  fn format_row() {}\n4      return row;\n",
                "\n",
                "next: related src/report.rs:3\n",
            )
        );
    }

    /// The ranking picked one declaration in a file, and the answer is often the
    /// next one: the block names its neighbours rather than leaving the reader to
    /// the whole file. A chunk that declares nothing is a fragment and is not
    /// offered as a place to look.
    #[test]
    fn the_block_names_the_other_declarations_in_its_file() {
        let index = vec![
            indexed("src/report.rs", 1, 9, "fn format_row() {}"),
            indexed("src/report.rs", 10, 18, "fn collapse_rows() {}"),
            indexed("src/report.rs", 19, 27, "fn filter_rows() {}"),
            indexed("src/report.rs", 28, 36, "    return rows;"),
        ];
        let mut hit = result("src/report.rs", 1, 0.02);
        hit.result.chunk.end_line = 9;
        hit.result.chunk.content = "fn format_row() {}".into();
        hit.result.chunk.declarations = chunking::declarations::from_text("fn format_row() {}");

        let rendered = render("how is a row formatted", &[hit], &index, false, Blocks::One);
        assert!(
            rendered.contains("also: src/report.rs:10-18  collapse_rows\n"),
            "{rendered}"
        );
        assert!(
            rendered.contains("also: src/report.rs:19-27  filter_rows\n"),
            "{rendered}"
        );
        assert!(
            !rendered.contains("28-36"),
            "a chunk that declares nothing is a fragment, not a block to name: {rendered}"
        );
    }

    /// A batch line past the cap still names where to look, and says how to get
    /// the body; a reader can skip it without paying for a block it may not use.
    #[test]
    fn a_list_only_render_withholds_the_block_and_says_why() {
        let mut item = result("src/a.ts", 3, 0.02);
        item.result.chunk.content = "pub fn alpha() {}".into();
        let rendered = render("alpha", &[item], &[], false, Blocks::List);
        assert!(!rendered.contains("-- 1"), "{rendered}");
        assert!(rendered.contains("src/a.ts:3-7"), "{rendered}");
        assert!(rendered.contains("batch cap 3"), "{rendered}");
    }

    /// Every hit past the block cap is a location: the view is a few kilobytes,
    /// not the file list plus every body.
    #[test]
    fn one_block_is_printed_unless_every_chunk_was_asked_for() {
        let results: Vec<ExplainedResult> = (0..5)
            .map(|rank| {
                let mut item = result(&format!("src/f{rank}.ts"), 1, 0.5 - rank as f32 * 0.01);
                item.result.chunk.content = format!("const v{rank} = 1;");
                item
            })
            .collect();
        let one = render("alpha", &results, &[], false, Blocks::One);
        assert_eq!(one.matches("\n-- ").count(), 1);
        assert!(one.contains(" 5  92  src/f4.ts:1-5\n"), "{one}");
        let all = render("alpha", &results, &[], false, Blocks::All);
        assert_eq!(all.matches("\n-- ").count(), 5);
    }

    #[test]
    fn a_render_with_no_hits_says_so() {
        assert_eq!(
            render("nothing", &[], &[], false, Blocks::One),
            "no matches for nothing\n"
        );
    }

    #[test]
    fn an_empty_result_set_says_so_rather_than_printing_a_header() {
        assert_eq!(
            render("nothing", &[], &[], false, Blocks::One),
            "no matches for nothing\n"
        );
        assert_eq!(
            render_related("src/a.ts", 3, &[]),
            "no related chunks for src/a.ts:3\n"
        );
    }

    /// `--explain` prints every term that made a score, because the score alone
    /// means nothing on its own.
    #[test]
    fn explain_prints_the_multipliers() {
        let text = render(
            "alpha",
            &[result("src/a.ts", 1, 0.02)],
            &[],
            true,
            Blocks::One,
        );
        assert!(
            text.contains("× definition 1.0 × name 1.00 × noise 1.0"),
            "{text}"
        );
    }

    /// `--explain` prints the rank that scored a chunk, so a reader can see how
    /// far down the list it was found.
    #[test]
    fn explain_names_the_retrieval_rank() {
        let mut lexical_item = result("src/a.ts", 1, 0.02);
        lexical_item.breakdown = ScoreBreakdown {
            lexical_rank: Some(1),
            lexical_rrf: 0.02,
            ..ScoreBreakdown::default()
        };
        let text = render("alpha", &[lexical_item], &[], true, Blocks::One);
        assert!(
            text.contains("lexical_rrf 0.020000 [rank Some(1)]"),
            "{text}"
        );
    }

    /// A single hit is the best hit: the scale is relative, so one result is
    /// always 100 rather than its raw ~0.01.
    #[test]
    fn one_hit_is_scaled_to_one_hundred() {
        let text = render(
            "alpha",
            &[result("src/a.ts", 1, 0.0123)],
            &[],
            false,
            Blocks::One,
        );
        assert!(text.contains(" 1 100  src/a.ts:1-5"), "{text}");
    }

    /// `related` prints its BM25 score and no header: the score orders one
    /// call's neighbours against each other, so there is no scale to fix.
    #[test]
    fn related_output_prints_the_score_without_a_scale() {
        let mut one = result("src/a.ts", 1, 0.0);
        one.result.chunk.content = "pub fn alpha() {}".into();
        let related = SearchResult {
            chunk: one.result.chunk,
            score: 9.1234,
            match_type: MatchType::Related,
        };
        assert_eq!(
            render_related("src/a.ts", 1, &[related]),
            "9.12 src/a.ts:1-5\n1  pub fn alpha() {}\n\n"
        );
    }

    /// The JSON shape is the machine contract: a caller parses these keys, so
    /// they are asserted rather than assumed from the derived `Serialize`.
    #[test]
    fn the_json_object_carries_the_query_and_the_breakdown() {
        let payload: serde_json::Value =
            serde_json::from_str(&json("alpha", &[result("src/a.ts", 1, 0.02)], &[])).unwrap();
        assert_eq!(payload["query"], "alpha");
        let hit = &payload["results"][0];
        assert_eq!(hit["result"]["chunk"]["file_path"], "src/a.ts");
        assert_eq!(hit["result"]["chunk"]["start_line"], 1);
        assert!(hit["breakdown"]["lexical_rrf"].is_number());
        assert!(hit["result"]["score"].is_number());
        // `is_test` is omitted when false, so a consumer of the old output sees
        // no change; see `Chunk::is_test`.
        assert!(hit["result"]["chunk"].get("is_test").is_none());
    }

    #[test]
    fn the_related_json_names_its_seed() {
        let payload: serde_json::Value =
            serde_json::from_str(&json_related("src/a.ts", 7, &[])).unwrap();
        assert_eq!(payload["query"], "related to src/a.ts:7");
        assert!(payload["results"].as_array().is_some_and(Vec::is_empty));
    }

    #[test]
    fn human_bytes_steps_up_by_1024() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024), "1.0 KB");
        assert_eq!(human_bytes(27 * 1024 * 1024), "27.0 MB");
    }

    #[test]
    fn text_and_json_rank_over_the_same_candidate_pool() {
        use crate::search::config::Config;
        use crate::search::index::bm25::Bm25Index;
        use crate::search::types::{Chunk, SourceType};

        // The target sits past the symbol candidate floor of 25. JSON must not
        // silently search a shallower pool than the folding text path.
        let chunks: Vec<Chunk> = (0..30)
            .map(|index| Chunk {
                content: if index == 27 {
                    "needle needle needle".into()
                } else {
                    "needle chunk".into()
                },
                file_path: format!("f{index:02}.rs"),
                source_type: SourceType::Code,
                start_line: 1,
                end_line: 1,
                language: Some("rs".into()),
                is_test: false,
                declarations: Vec::new(),
            })
            .collect();
        let mut lexical = Bm25Index::default();
        for (id, chunk) in chunks.iter().enumerate() {
            lexical.add(id, &chunk.content);
        }
        let mut index = SearchIndex::new(Config::default(), lexical);
        index.add_chunks(chunks);

        let json = ranked(&index, "needle", 10, Filter::Code, false).unwrap();
        let text = ranked(&index, "needle", 10, Filter::Code, true).unwrap();
        assert_eq!(json[0].result.chunk.file_path, "f27.rs");
        assert_eq!(text[0].result.chunk.file_path, "f27.rs");
    }

    /// `PER_FILE_PREFETCH` is a result window, not just a candidate depth:
    /// fetching only `top_k` results would let three chunks of one file occupy
    /// every slot and return a single folded hit where three files were asked
    /// for.
    #[test]
    fn a_read_plan_expands_top_file_with_neighbours() {
        use crate::search::config::Config;
        use crate::search::index::bm25::Bm25Index;
        use crate::search::types::{Chunk, SourceType};

        let chunks: Vec<Chunk> = [
            ("a.rs", 1, 5, "fn first() {}"),
            ("a.rs", 10, 15, "fn second() {}"),
            ("a.rs", 30, 35, "fn third() {}"),
            ("b.rs", 1, 5, "fn other() {}"),
        ]
        .into_iter()
        .map(|(path, start, end, content)| Chunk {
            content: content.into(),
            file_path: path.into(),
            source_type: SourceType::Code,
            start_line: start,
            end_line: end,
            language: Some("rs".into()),
            is_test: false,
            declarations: Vec::new(),
        })
        .collect();
        let mut lexical = Bm25Index::default();
        for (id, chunk) in chunks.iter().enumerate() {
            lexical.add(id, &chunk.content);
        }
        let mut index = SearchIndex::new(Config::default(), lexical);
        index.add_chunks(chunks);
        let mut top = result("a.rs", 30, 1.0);
        top.result.chunk.end_line = 35;
        let plan = plan(&index, "third", &[top], 4);
        assert_eq!(plan[0].file_path, "a.rs");
        assert_eq!(plan[0].ranges.len(), 3);
        assert_eq!(
            plan[0].ranges.iter().filter(|range| range.top_hit).count(),
            1
        );
        assert_eq!(plan[0].ranges[0].start_line, 1);
        assert_eq!(plan[0].ranges[2].content.as_deref(), Some("fn third() {}"));
    }

    #[test]
    fn folding_fills_slots_behind_repeated_files() {
        use crate::search::config::Config;
        use crate::search::index::bm25::Bm25Index;
        use crate::search::types::{Chunk, SourceType};
        use std::collections::BTreeSet;

        // Three chunks of `a.rs` outrank everything else, so the fold needs the
        // larger fetch window to reach `b.rs` and `c.rs` at all.
        let chunks: Vec<Chunk> = ["a.rs", "a.rs", "a.rs", "b.rs", "c.rs", "d.rs"]
            .into_iter()
            .enumerate()
            .map(|(index, path)| Chunk {
                content: if path == "a.rs" {
                    "needle needle needle needle".into()
                } else {
                    format!("needle {path} distinct {index}")
                },
                file_path: path.into(),
                source_type: SourceType::Code,
                start_line: 1,
                end_line: 1,
                language: Some("rs".into()),
                is_test: false,
                declarations: Vec::new(),
            })
            .collect();
        let mut lexical = Bm25Index::default();
        for (id, chunk) in chunks.iter().enumerate() {
            lexical.add(id, &chunk.content);
        }
        let mut index = SearchIndex::new(Config::default(), lexical);
        index.add_chunks(chunks);

        let folded = ranked(&index, "needle", 3, Filter::Code, true).unwrap();
        let paths: Vec<_> = folded
            .iter()
            .map(|item| item.result.chunk.file_path.as_str())
            .collect();
        assert_eq!(paths.len(), 3, "three file slots must be filled: {paths:?}");
        assert_eq!(
            paths.iter().copied().collect::<BTreeSet<_>>().len(),
            3,
            "one hit per file"
        );
        assert_eq!(paths[0], "a.rs");
    }
}
