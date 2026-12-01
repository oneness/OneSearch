//! How a result set is rendered, and what "one hit per file" means.
//!
//! Kept out of `main` so the policy — the fold, the label, the score scale — can
//! be read and tested without a command line around it. Nothing here decides
//! what ranks; it decides what a reader sees of what ranked.

use crate::search::{
    chunking,
    filter::Filter,
    index::SearchIndex,
    ranking::RankMode,
    types::{ExplainedResult, PlanFile, PlanRange, SearchResult, SourceType},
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
/// One candidate pool for both modes: `--json` and `--all-chunks` take the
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

/// Text form of [`plan`]: locations and labels, never source bodies.
pub fn render_plan(query: &str, files: &[PlanFile]) -> String {
    if files.is_empty() {
        return format!("no read plan for {query}\n");
    }
    let mut out = format!("read plan for {query}:\n");
    for (position, file) in files.iter().enumerate() {
        out.push_str(&format!(
            "{:>2}  {}  ({:.4})\n",
            position + 1,
            file.file_path,
            file.score
        ));
        for range in &file.ranges {
            let marker = if range.top_hit { " *" } else { "" };
            let declarations = if range.declarations.is_empty() {
                String::new()
            } else {
                format!("  [{}]", range.declarations.join(", "))
            };
            out.push_str(&format!(
                "      read {:>5}-{:<5} {:60}{declarations}{marker}\n",
                range.start_line,
                range.end_line,
                range.label.chars().take(60).collect::<String>()
            ));
            if let Some(content) = &range.content {
                out.push_str("        |\n");
                for line in content.lines() {
                    out.push_str(&format!("        | {line}\n"));
                }
                out.push_str("        |\n");
            }
        }
    }
    out
}

/// How `--explain` names a half that was skipped, as opposed to one whose
/// candidates were fetched but did not include this chunk.
fn rank_label(rank: Option<usize>, ran: bool) -> String {
    if ran {
        format!("{rank:?}")
    } else {
        "not run".to_owned()
    }
}

/// The whole text of a result set, and the one thing the format is tested as.
///
/// Pure, so the shape a reader and an agent sees is a value a test can assert
/// rather than something only a terminal can show. The index comes first because
/// a reader — most of all one piping through `head` — must be able to see where
/// every hit is even when the previews are cut: each hit costs one line here and
/// a dozen below it, so the order decides whether ten hits are visible or four.
pub fn render(query: &str, results: &[ExplainedResult], explain: bool, mode: RankMode) -> String {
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

    let mut out = String::new();
    out.push_str(&format!(
        "{} hits for {query} (100 = best match):\n",
        results.len()
    ));
    for (rank, item) in results.iter().enumerate() {
        let result = &item.result;
        let score = (result.score / top * 100.0).round() as i32;
        out.push_str(&format!(
            "{:>2} {:>3}  {}:{}-{}  {}\n",
            rank + 1,
            score,
            result.chunk.file_path,
            result.chunk.start_line,
            result.chunk.end_line,
            label(&result.chunk.content)
        ));
    }
    out.push('\n');

    for (rank, item) in results.iter().enumerate() {
        let result = &item.result;
        out.push_str(&format!(
            "-- {} {}:{}-{}\n{}\n\n",
            rank + 1,
            result.chunk.file_path,
            result.chunk.start_line,
            result.chunk.end_line,
            result.chunk.content
        ));
        if explain {
            let b = &item.breakdown;
            out.push_str(&format!(
                "  score = (semantic_rrf {:.6} [rank {}] + lexical_rrf {:.6} [rank {}] + exact_definition {:.6}) × definition {:.1} × name {:.2} × noise {:.1}\n\n",
                b.semantic_rrf,
                rank_label(b.semantic_rank, mode.runs_semantic()),
                b.lexical_rrf,
                rank_label(b.lexical_rank, mode.runs_lexical()),
                b.exact_definition_rrf,
                b.definition_boost,
                b.name_boost,
                b.noise_penalty,
            ));
        }
    }
    out
}

/// The compact agent view: every hit as one `path:start-end` line, then only
/// the top hit's block. Later hits are pointers, not previews — an agent that
/// needs one can open the range or ask `related`.
pub fn render_agent(query: &str, results: &[ExplainedResult]) -> String {
    if results.is_empty() {
        return format!("no matches for {query}\n");
    }
    let mut out = String::new();
    for (rank, item) in results.iter().enumerate() {
        let chunk = &item.result.chunk;
        out.push_str(&format!(
            "{:>2} {}:{}-{}\n",
            rank + 1,
            chunk.file_path,
            chunk.start_line,
            chunk.end_line
        ));
    }
    let top = &results[0].result.chunk;
    out.push_str(&format!(
        "\n-- 1 {}:{}-{}\n{}\n",
        top.file_path, top.start_line, top.end_line, top.content
    ));
    out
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

/// Print the plan as locations.
pub fn print_plan(query: &str, files: &[PlanFile]) {
    print!("{}", render_plan(query, files));
}

/// Print the human text render.
pub fn print(query: &str, results: &[ExplainedResult], explain: bool, rank: RankMode) {
    print!("{}", render(query, results, explain, rank));
}

/// Print the compact agent render.
pub fn print_agent(query: &str, results: &[ExplainedResult]) {
    print!("{}", render_agent(query, results));
}

/// Print the JSON object with the read plan.
pub fn print_json(query: &str, results: &[ExplainedResult], files: &[PlanFile]) {
    println!("{}", json(query, results, files));
}

/// The `related` output: raw cosine similarity, and no score scale, because every
/// hit is compared with the seed rather than with each other.
pub fn render_related(file_path: &str, line: u32, results: &[SearchResult]) -> String {
    if results.is_empty() {
        return format!("no related chunks for {file_path}:{line}\n");
    }
    let mut out = String::new();
    for result in results {
        out.push_str(&format!(
            "{:.4} {}:{}-{}\n{}\n\n",
            result.score,
            result.chunk.file_path,
            result.chunk.start_line,
            result.chunk.end_line,
            result.chunk.content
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

    /// The text a reader sees is the tool's other contract — the JSON one has
    /// `--json` — so its shape is asserted, not eyeballed. This pins the order
    /// (every hit once, then every preview), the score scale, and the label.
    #[test]
    fn text_output_lists_every_hit_once_and_then_previews_it() {
        let mut top = result("src/a.ts", 3, 0.02);
        top.result.chunk.end_line = 9;
        top.result.chunk.content = "export function alpha() {}".into();
        let mut second = result("src/b.ts", 1, 0.01);
        second.result.chunk.content = "const beta = 1;".into();

        assert_eq!(
            render("alpha", &[top, second], false, RankMode::Hybrid),
            concat!(
                "2 hits for alpha (100 = best match):\n",
                " 1 100  src/a.ts:3-9  export function alpha() {}\n",
                " 2  50  src/b.ts:1-5  const beta = 1;\n",
                "\n",
                "-- 1 src/a.ts:3-9\nexport function alpha() {}\n\n",
                "-- 2 src/b.ts:1-5\nconst beta = 1;\n\n",
            )
        );
    }

    #[test]
    fn agent_output_lists_every_hit_but_prints_only_the_top_block() {
        let mut top = result("src/a.ts", 3, 0.02);
        top.result.chunk.end_line = 9;
        top.result.chunk.content = "export function alpha() {}".into();
        let mut second = result("src/b.ts", 1, 0.01);
        second.result.chunk.content = "const beta = 1;".into();

        assert_eq!(
            render_agent("alpha", &[top, second]),
            concat!(
                " 1 src/a.ts:3-9\n",
                " 2 src/b.ts:1-5\n",
                "\n",
                "-- 1 src/a.ts:3-9\nexport function alpha() {}\n",
            )
        );
    }

    #[test]
    fn agent_output_with_no_hits_says_so() {
        assert_eq!(render_agent("nothing", &[]), "no matches for nothing\n");
    }

    #[test]
    fn an_empty_result_set_says_so_rather_than_printing_a_header() {
        assert_eq!(
            render("nothing", &[], false, RankMode::Hybrid),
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
            true,
            RankMode::Hybrid,
        );
        assert!(
            text.contains("× definition 1.0 × name 1.00 × noise 1.0"),
            "{text}"
        );
    }

    /// A skipped half is named as such; `None` is reserved for "ran, but this
    /// chunk wasn't in its candidate pool".
    #[test]
    fn explain_names_a_retriever_that_was_not_run() {
        let mut lexical_item = result("src/a.ts", 1, 0.02);
        lexical_item.breakdown = ScoreBreakdown {
            lexical_rank: Some(1),
            lexical_rrf: 0.02,
            ..ScoreBreakdown::default()
        };
        let text = render("alpha", &[lexical_item], true, RankMode::Lexical);
        assert!(
            text.contains("semantic_rrf 0.000000 [rank not run]"),
            "{text}"
        );
        assert!(
            text.contains("lexical_rrf 0.020000 [rank Some(1)]"),
            "{text}"
        );

        let text = render(
            "alpha",
            &[result("src/a.ts", 1, 0.02)],
            true,
            RankMode::Semantic,
        );
        assert!(
            text.contains("semantic_rrf 0.020000 [rank Some(1)]"),
            "{text}"
        );
        assert!(
            text.contains("lexical_rrf 0.000000 [rank not run]"),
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
            false,
            RankMode::Hybrid,
        );
        assert!(text.contains(" 1 100  src/a.ts:1-5"), "{text}");
    }

    /// `related` prints raw cosine similarity and no header: every hit is
    /// compared with the seed, not with each other, so there is no scale to fix.
    #[test]
    fn related_output_is_raw_similarity_without_a_scale() {
        let mut one = result("src/a.ts", 1, 0.0);
        one.result.chunk.content = "pub fn alpha() {}".into();
        let related = SearchResult {
            chunk: one.result.chunk,
            score: 0.9123,
            match_type: MatchType::Related,
        };
        assert_eq!(
            render_related("src/a.ts", 1, &[related]),
            "0.9123 src/a.ts:1-5\npub fn alpha() {}\n\n"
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
        assert!(hit["breakdown"]["semantic_rrf"].is_number());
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
        use crate::search::embed;
        use crate::search::index::bm25::Bm25Index;
        use crate::search::index::codec::EMBEDDING_DIM;
        use crate::search::types::{Chunk, SourceType};
        use std::sync::Arc;

        // The target sits past the symbol candidate floor of 25. JSON must not
        // silently search a shallower pool than the folding text path.
        let mut chunks = Vec::new();
        let mut flat = Vec::new();
        for index in 0..30 {
            chunks.push(Chunk {
                content: format!("chunk {index}"),
                file_path: format!("f{index:02}.rs"),
                source_type: SourceType::Code,
                start_line: 1,
                end_line: 1,
                language: Some("rs".into()),
                is_test: false,
                declarations: Vec::new(),
            });
            let mut vector = vec![0.0; EMBEDDING_DIM];
            vector[usize::from(index == 27)] = 1.0;
            flat.extend(vector);
        }
        let encoder: embed::Encoder = Arc::new(|texts: &[String]| {
            Ok(texts
                .iter()
                .map(|_| {
                    let mut vector = vec![0.0; EMBEDDING_DIM];
                    vector[1] = 1.0;
                    vector
                })
                .collect())
        });
        let mut index = SearchIndex::with_encoder(Config::default(), Bm25Index::default(), encoder);
        index.add_chunks(chunks, flat).unwrap();

        let json = ranked(&index, "query", 10, Filter::Code, false).unwrap();
        let text = ranked(&index, "query", 10, Filter::Code, true).unwrap();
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
        use crate::search::embed;
        use crate::search::index::bm25::Bm25Index;
        use crate::search::index::codec::EMBEDDING_DIM;
        use crate::search::types::{Chunk, SourceType};
        use std::sync::Arc;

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
        let flat = vec![0.0; chunks.len() * EMBEDDING_DIM];
        let encoder: embed::Encoder = Arc::new(|texts: &[String]| {
            Ok(texts.iter().map(|_| vec![0.0; EMBEDDING_DIM]).collect())
        });
        let mut index = SearchIndex::with_encoder(Config::default(), Bm25Index::default(), encoder);
        index.add_chunks(chunks, flat).unwrap();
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
        assert!(render_plan("third", &plan).contains("fn third() {}"));
    }

    #[test]
    fn folding_fills_slots_behind_repeated_files() {
        use crate::search::config::Config;
        use crate::search::embed;
        use crate::search::index::bm25::Bm25Index;
        use crate::search::index::codec::EMBEDDING_DIM;
        use crate::search::types::{Chunk, SourceType};
        use std::collections::BTreeSet;
        use std::sync::Arc;

        let mut chunks = Vec::new();
        let mut flat = Vec::new();
        for (index, path) in ["a.rs", "a.rs", "a.rs", "b.rs", "c.rs", "d.rs"]
            .into_iter()
            .enumerate()
        {
            chunks.push(Chunk {
                content: format!("distinct chunk {index}"),
                file_path: path.into(),
                source_type: SourceType::Code,
                start_line: 1,
                end_line: 1,
                language: Some("rs".into()),
                is_test: false,
                declarations: Vec::new(),
            });
            let mut vector = vec![0.0; EMBEDDING_DIM];
            vector[0] = 1.0;
            vector[1] = index as f32 / 100.0;
            flat.extend(vector);
        }
        let encoder: embed::Encoder = Arc::new(|texts: &[String]| {
            Ok(texts
                .iter()
                .map(|_| {
                    let mut vector = vec![0.0; EMBEDDING_DIM];
                    vector[0] = 1.0;
                    vector
                })
                .collect())
        });
        let mut index = SearchIndex::with_encoder(Config::default(), Bm25Index::default(), encoder);
        index.add_chunks(chunks, flat).unwrap();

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
