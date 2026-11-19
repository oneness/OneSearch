//! How a result set is rendered, and what "one hit per file" means.
//!
//! Kept out of `main` so the policy — the fold, the label, the score scale — can
//! be read and tested without a command line around it. Nothing here decides
//! what ranks; it decides what a reader sees of what ranked.

use crate::search::{
    filter::Filter,
    index::SearchIndex,
    types::{ExplainedResult, SearchResult, SourceType},
};
use anyhow::Result;

/// How many candidates to fetch per wanted file when repeats are folded away.
///
/// Distinct files are what a reader spends a slot on, and a file's second chunk
/// is usually a sibling of its first. Three is enough headroom for the repeats
/// seen in practice without asking the index for a materially different query.
pub const PER_FILE_PREFETCH: usize = 3;

/// Search for `query`, folding repeats of a file away when `fold` is set.
///
/// Text output keeps one hit per file, so it asks the index for headroom and
/// trims to the requested count. `--json` and `--all-chunks` report the ranking
/// itself, so they ask for exactly what was asked for. Both the one-shot and the
/// batch path go through here, so the two cannot disagree about the fold.
pub fn ranked(
    index: &SearchIndex,
    query: &str,
    top_k: usize,
    filter: Filter,
    fold: bool,
) -> Result<Vec<ExplainedResult>> {
    let fetch = if fold {
        top_k.saturating_mul(PER_FILE_PREFETCH)
    } else {
        top_k
    };
    let results = index.search_explained(query, fetch, filter)?;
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
        .find(|line| {
            !line.is_empty()
                && !line.starts_with("//")
                && !line.starts_with('#')
                && !line.starts_with("/*")
                && !line.starts_with('*')
        })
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

/// Prints the index, then the previews of the chunks it names.
///
/// The index comes first because a reader — most of all one piping through
/// `head` — must be able to see where every hit is even when the previews are
/// cut. Each hit costs one line here and a dozen below it, so the order decides
/// whether ten hits are visible or four.
pub fn print(query: &str, results: &[ExplainedResult], explain: bool, json: bool) {
    if json {
        // Full breakdown so callers can audit ranking without re-running.
        let payload = serde_json::json!({ "query": query, "results": results });
        println!("{}", serde_json::to_string(&payload).unwrap_or_default());
        return;
    }
    if results.is_empty() {
        println!("no matches for {query}");
        return;
    }
    // Scores are relative, not calibrated: the best hit is 100 and the rest are
    // read against it. The raw values are ~0.01 and say nothing on their own.
    let top = results
        .iter()
        .map(|item| item.result.score)
        .fold(0.0_f32, f32::max);
    let top = if top > 0.0 { top } else { 1.0 };

    println!("{} hits for {query} (100 = best match):", results.len());
    for (rank, item) in results.iter().enumerate() {
        let result = &item.result;
        let score = (result.score / top * 100.0).round() as i32;
        println!(
            "{:>2} {:>3}  {}:{}-{}  {}",
            rank + 1,
            score,
            result.chunk.file_path,
            result.chunk.start_line,
            result.chunk.end_line,
            label(&result.chunk.content)
        );
    }
    println!();

    for (rank, item) in results.iter().enumerate() {
        let result = &item.result;
        println!(
            "-- {} {}:{}-{}\n{}\n",
            rank + 1,
            result.chunk.file_path,
            result.chunk.start_line,
            result.chunk.end_line,
            result.chunk.content
        );
        if explain {
            let b = &item.breakdown;
            println!(
                "  score = (semantic_rrf {:.6} [rank {:?}] + lexical_rrf {:.6} [rank {:?}] + exact_definition {:.6}) × definition {:.1} × name {:.2} × noise {:.1}\n",
                b.semantic_rrf, b.semantic_rank, b.lexical_rrf, b.lexical_rank,
                b.exact_definition_rrf, b.definition_boost, b.name_boost, b.noise_penalty,
            );
        }
    }
}

/// The `related` output: raw cosine similarity, and no score scale, because
/// every hit is compared with the seed rather than with each other.
pub fn print_related(file_path: &str, line: u32, results: &[SearchResult], json: bool) {
    let label = format!("related to {file_path}:{line}");
    if json {
        let payload = serde_json::json!({ "query": label, "results": results });
        println!("{}", serde_json::to_string(&payload).unwrap_or_default());
        return;
    }
    if results.is_empty() {
        println!("no related chunks for {file_path}:{line}");
        return;
    }
    for result in results {
        println!(
            "{:.4} {}:{}-{}\n{}\n",
            result.score,
            result.chunk.file_path,
            result.chunk.start_line,
            result.chunk.end_line,
            result.chunk.content
        );
    }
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
                },
                score,
                match_type: MatchType::Semantic,
            },
            breakdown: ScoreBreakdown {
                semantic_rank: Some(1),
                semantic_rrf: score,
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

    #[test]
    fn human_bytes_steps_up_by_1024() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024), "1.0 KB");
        assert_eq!(human_bytes(27 * 1024 * 1024), "27.0 MB");
    }
}
