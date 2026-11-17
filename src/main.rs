use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use onesearch::search::{
    filter::Filter as SearchFilter,
    index,
    index::SearchIndex,
    types::{ExplainedResult, SearchResult, SourceType},
};
use std::io::BufRead;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "onesearch",
    version,
    about = "Search a repository's indexed code and OneLoop session logs.",
    arg_required_else_help = true
)]
struct Cli {
    /// Repository to index as code; must be a Git checkout.
    #[arg(long, global = true, default_value = ".", value_name = "DIR")]
    repo_dir: PathBuf,
    /// Directory of `.jsonl` session logs [default: <REPO-DIR>/.oneloop/sessions].
    /// A relative path is taken from `--repo-dir`.
    #[arg(long, global = true, value_name = "DIR")]
    session_dir: Option<PathBuf>,
    /// Which chunks to search: `code` (the default), `docs`, `config`,
    /// `session` or `all`. Documentation and configuration repeat a question's
    /// words, so they are searched only when asked for.
    #[arg(long, global = true, value_enum, default_value_t = Filter::Code)]
    filter: Filter,
    /// A command is required, so a query is never mistaken for one: `clear`
    /// and `index` can exist without stealing the word from the search path.
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct SearchArgs {
    /// Text to search for; a bare identifier is treated as a symbol lookup.
    query: String,
    /// Maximum results to print. Text output keeps one hit per file, so a
    /// corpus with fewer distinct files among its top candidates prints fewer
    /// than this rather than reaching further down the ranking.
    #[arg(long, short = 'k', default_value_t = 10)]
    top_k: usize,
    /// Show semantic/lexical ranks and every score multiplier.
    #[arg(long)]
    explain: bool,
    /// Emit one JSON object per query instead of text.
    #[arg(long)]
    json: bool,
    /// Show every chunk, including repeats of a file already listed.
    #[arg(long)]
    all_chunks: bool,
    /// Print elapsed milliseconds to stderr (timing only).
    #[arg(long)]
    timing: bool,
}

#[derive(Args)]
struct BatchArgs {
    /// Maximum results to print per query. As for `search`, one hit per file,
    /// so fewer are printed when the corpus has fewer distinct files.
    #[arg(long, short = 'k', default_value_t = 10)]
    top_k: usize,
    /// Show semantic/lexical ranks and every score multiplier.
    #[arg(long)]
    explain: bool,
    /// Print per-query elapsed milliseconds to stderr (timing only).
    #[arg(long)]
    timing: bool,
    /// Emit one JSON object per query instead of text.
    #[arg(long)]
    json: bool,
    /// Show every chunk, including repeats of a file already listed.
    #[arg(long)]
    all_chunks: bool,
}

#[derive(Args)]
struct RelatedArgs {
    /// Location to start from, exactly as `search` prints it: `FILE:LINE`,
    /// or the span form `FILE:START-END`.
    target: String,
    /// Maximum number of related chunks to print.
    #[arg(long, short = 'k', default_value_t = 5)]
    top_k: usize,
    /// Emit one JSON object instead of text.
    #[arg(long)]
    json: bool,
    /// Print elapsed milliseconds to stderr (timing only).
    #[arg(long)]
    timing: bool,
}

#[derive(Args)]
struct ClearArgs {
    /// Remove every cached snapshot, not only this checkout's.
    #[arg(long)]
    all: bool,
    /// Report what would be removed without deleting anything.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Answer one query.
    Search(SearchArgs),
    /// Answer one query per stdin line, loading the model and index once.
    /// Queries are matched against a fresh index; this does not watch files.
    Batch(BatchArgs),
    /// Show chunks related to a known location, given as `FILE:LINE`.
    ///
    /// Accepts the `FILE:START-END` span that `search` prints. `rel` and the
    /// older `find-related` are accepted as aliases.
    #[command(visible_alias = "rel", alias = "find-related")]
    Related(RelatedArgs),
    /// Build or refresh the index and print its size and cache path.
    Index,
    /// Delete the cached index so the next search rebuilds it.
    ///
    /// Only this checkout's snapshot goes unless `--all` is given; nothing is
    /// rebuilt here, so this is the way to free the disk or force a cold run.
    Clear(ClearArgs),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum Filter {
    /// Source files only (the default).
    Code,
    /// Documentation and prose.
    Docs,
    /// Configuration and data files.
    Config,
    /// OneLoop session logs only.
    Session,
    /// Everything the index holds.
    All,
}

impl Filter {
    fn filter(self) -> SearchFilter {
        match self {
            Filter::Code => SearchFilter::Code,
            Filter::Docs => SearchFilter::Docs,
            Filter::Config => SearchFilter::Config,
            Filter::Session => SearchFilter::Session,
            Filter::All => SearchFilter::All,
        }
    }
}

/// How many candidates to fetch per wanted file when repeats are folded away.
///
/// Distinct files are what a reader spends a slot on, and a file's second chunk
/// is usually a sibling of its first. Three is enough headroom for the repeats
/// seen in practice without asking the index for a materially different query.
const PER_FILE_PREFETCH: usize = 3;

/// The first line of a chunk that declares something, for the index: comments
/// and blank lines describe a chunk, the declaration identifies it.
fn label(content: &str) -> String {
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
fn distinct_files(results: Vec<ExplainedResult>, k: usize) -> Vec<ExplainedResult> {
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
fn print(query: &str, results: &[ExplainedResult], explain: bool, json: bool) {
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

fn run_search(index: &SearchIndex, args: SearchArgs, filter: SearchFilter) -> anyhow::Result<()> {
    let query = args.query;
    let started = std::time::Instant::now();
    // Text output folds repeats away, so it asks for headroom and trims to the
    // requested file count. `--json` and `--all-chunks` report the ranking
    // itself, so they ask for exactly what was asked for.
    let folding = !args.json && !args.all_chunks;
    let fetch = if folding {
        args.top_k.saturating_mul(PER_FILE_PREFETCH)
    } else {
        args.top_k
    };
    let results = index.search_explained(&query, fetch, filter)?;
    let results = if folding {
        distinct_files(results, args.top_k)
    } else {
        results
    };
    if args.timing {
        eprintln!("{:.1}ms\t{query}", started.elapsed().as_secs_f64() * 1000.0);
    }
    print(&query, &results, args.explain, args.json);
    Ok(())
}

fn run_batch(index: &SearchIndex, args: BatchArgs, filter: SearchFilter) -> anyhow::Result<()> {
    // First query includes model warm-up; later queries are the in-process
    // steady state used for timing.
    let folding = !args.json && !args.all_chunks;
    let fetch = if folding {
        args.top_k.saturating_mul(PER_FILE_PREFETCH)
    } else {
        args.top_k
    };
    for line in std::io::stdin().lock().lines() {
        let query = line?;
        if query.trim().is_empty() {
            continue;
        }
        let started = std::time::Instant::now();
        let results = index.search_explained(&query, fetch, filter)?;
        let results = if folding {
            distinct_files(results, args.top_k)
        } else {
            results
        };
        if args.timing {
            eprintln!(
                "{}ms\t{}",
                started.elapsed().as_secs_f64() * 1000.0,
                query.chars().take(60).collect::<String>()
            );
        }
        print(&query, &results, args.explain, args.json);
    }
    Ok(())
}

fn print_related(file_path: &str, line: u32, results: &[SearchResult], json: bool) {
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

/// Split `FILE:LINE` (or the `FILE:START-END` span `search` prints) into the
/// path and the line to resolve. The last colon separates the two, so paths
/// that contain a colon still work.
fn parse_target(target: &str) -> anyhow::Result<(String, u32)> {
    let (path, tail) = target.rsplit_once(':').ok_or_else(|| {
        anyhow::anyhow!("expected FILE:LINE, for example src/tools.rs:42; got {target:?}")
    })?;
    if path.is_empty() {
        anyhow::bail!("expected a file path before ':' in {target:?}");
    }
    let line = tail.split('-').next().unwrap_or(tail);
    let line: u32 = line.parse().map_err(|_| {
        anyhow::anyhow!("expected a line number after the last ':' in {target:?}, got {tail:?}")
    })?;
    if line == 0 {
        anyhow::bail!("line numbers start at 1, so {target:?} names no line");
    }
    Ok((path.to_owned(), line))
}

/// `FILE:LINE` as the index spells it.
///
/// The tool prints repository-relative paths, so those are what it resolves. A
/// path pasted from an editor or a shell usually carries a leading `./`, and one
/// from another tool is often absolute; neither names a different file, and
/// refusing them turned a working location into "no indexed chunk contains …".
fn normalize_target(path: &str, repo: &std::path::Path) -> String {
    let mut rest = path;
    // `./src/x.rs` and `.\src\x.rs` name the same file as `src/x.rs`.
    while let Some(stripped) = rest.strip_prefix("./").or_else(|| rest.strip_prefix(".\\")) {
        rest = stripped;
    }
    if let Some(root) = repo.to_str() {
        // Only a path that really lands *inside* the repository. Matching the
        // string alone would take `/repo-old/x.rs` for `old/x.rs` under
        // `/repo`, and then report a file that was never asked for.
        if let Some(stripped) = rest.strip_prefix(root) {
            if stripped.is_empty() || stripped.starts_with(['/', '\\']) {
                rest = stripped.trim_start_matches(['/', '\\']);
            }
        }
    }
    rest.to_owned()
}

fn run_related(
    index: &SearchIndex,
    args: RelatedArgs,
    filter: SearchFilter,
    repo: &std::path::Path,
) -> anyhow::Result<()> {
    let (file_path, line) = parse_target(&args.target)?;
    let file_path = normalize_target(&file_path, repo);
    let Some(seed) = index.resolve_chunk(&file_path, line) else {
        anyhow::bail!(
            "no indexed chunk contains {file_path}:{line}; use a path and line from a search result"
        );
    };
    let started = std::time::Instant::now();
    let results = index.find_related(seed, args.top_k, filter)?;
    if args.timing {
        eprintln!(
            "{:.1}ms\trelated to {file_path}:{line}",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }
    print_related(&file_path, line, &results, args.json);
    Ok(())
}

fn run_clear(corpus: &index::persist::Corpus, args: &ClearArgs) -> anyhow::Result<()> {
    let mut cleared = index::persist::clear(corpus, args.all, args.dry_run)?;
    // A checkout keeps one snapshot per corpus variant — with its session logs,
    // and code-only, because a query that cannot return session chunks is
    // answered from the latter. Clearing "this checkout" has to remove both or
    // it leaves behind the index the next `--filter code` search would use.
    if !args.all && !corpus.sessions.is_empty() {
        if let Some(code) = &corpus.code {
            let code_only = index::persist::Corpus::code_only(code);
            cleared.extend(index::persist::clear(&code_only, false, args.dry_run)?);
        }
    }
    if cleared.is_empty() {
        println!("no cached snapshot to clear");
        return Ok(());
    }
    let count = cleared.len();
    let total: u64 = cleared.iter().map(|(_, size)| size).sum();
    let total = human_bytes(total);
    let verb = if args.dry_run {
        "would remove"
    } else {
        "removed"
    };
    println!("{verb} {count} snapshot(s), {total}:");
    for (path, bytes) in &cleared {
        let path = path.display();
        let size = human_bytes(*bytes);
        println!("  {path} ({size})");
    }
    Ok(())
}

/// Sizes as a person reads them: the cache holds one file per corpus and they
/// are tens of megabytes, so "27.0 MB" beats a byte count.
fn human_bytes(bytes: u64) -> String {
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

fn main() -> anyhow::Result<()> {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            // A missing or unknown command is a usage question rather than a
            // malformed one, so answer it with the command list instead of
            // leaving the reader to find `--help` themselves.
            if matches!(
                err.kind(),
                clap::error::ErrorKind::MissingSubcommand
                    | clap::error::ErrorKind::InvalidSubcommand
            ) {
                err.print()?;
                Cli::command().print_help()?;
                std::process::exit(2);
            }
            err.exit();
        }
    };
    let repo_dir = cli.repo_dir.canonicalize()?;
    let filter = cli.filter.filter();
    // A query that cannot return session chunks is answered from a code-only
    // corpus: its own snapshot, keyed without the session directories. That
    // keeps a session log being appended to — which is every log, during a
    // session — from re-reading, re-embedding and rewriting the index under a
    // `--filter code` question, and keeps session text out of the lexical
    // statistics that rank code. `index` and `clear` still cover both, because
    // they are about the cache itself rather than one query.
    let indexing = matches!(cli.command, Command::Index | Command::Clear(_));
    let corpus = if indexing || filter.needs_sessions() {
        index::persist::Corpus::checkout_with(&repo_dir, cli.session_dir.clone())
    } else {
        index::persist::Corpus::code_only(&repo_dir)
    };
    // `clear` is the one command that must not build the index it deletes, so it
    // is answered before the refresh every other command shares.
    let build_started = std::time::Instant::now();
    let (index, stats) = match &cli.command {
        Command::Clear(args) => return run_clear(&corpus, args),
        _ => index::persist::refresh(&corpus)?,
    };
    let build = build_started.elapsed();
    match cli.command {
        Command::Index => {
            // Reported here as well as in the progress bar, because a bar is a
            // terminal affordance and a summary is not.
            let chunks = index.chunks.len();
            let seconds = build.as_secs_f64();
            let reused = stats.reused;
            let rebuilt = stats.rebuilt;
            let deleted = stats.deleted;
            let unreadable = if stats.unreadable == 0 {
                String::new()
            } else {
                format!(", unreadable {}", stats.unreadable)
            };
            // Named, because the file it names is otherwise invisible: over the
            // size cap means in no search, with nothing said about it.
            let skipped = if stats.skipped == 0 {
                String::new()
            } else {
                format!(", skipped {} over the size cap", stats.skipped)
            };
            let cache = index::persist::cache_path(&corpus);
            let cache = cache.display();
            println!(
                "Indexed {chunks} chunks in {seconds:.2}s (reused {reused} files, rebuilt {rebuilt}, deleted {deleted}{unreadable}{skipped}); cache: {cache}"
            );
        }
        Command::Search(args) => run_search(&index, args, filter)?,
        Command::Batch(args) => run_batch(&index, args, filter)?,
        Command::Related(args) => run_related(&index, args, filter, &repo_dir)?,
        // Answered above, before anything was built.
        Command::Clear(_) => unreachable!(),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        distinct_files, human_bytes, label, normalize_target, parse_target, PER_FILE_PREFETCH,
    };
    use onesearch::search::types::{
        Chunk, ExplainedResult, MatchType, ScoreBreakdown, SearchResult, SourceType,
    };

    /// `related` resolves the paths the tool itself prints. A location pasted
    /// from an editor carries `./` and one from another tool is absolute; both
    /// name the same file, and refusing them turned a working location into
    /// "no indexed chunk contains …".
    #[test]
    fn a_pasted_location_resolves_to_the_indexed_path() {
        let repo = std::path::Path::new("/repo");
        assert_eq!(normalize_target("src/tools.rs", repo), "src/tools.rs");
        assert_eq!(normalize_target("./src/tools.rs", repo), "src/tools.rs");
        assert_eq!(normalize_target("/repo/src/tools.rs", repo), "src/tools.rs");
        // A sibling directory that merely shares the prefix is a different file:
        // stripping the string alone would silently look for `-old/src/tools.rs`.
        assert_eq!(
            normalize_target("/repo-old/src/tools.rs", repo),
            "/repo-old/src/tools.rs"
        );
        // Outside the repository the path is left as given, so the error can
        // name what was asked for.
        assert_eq!(normalize_target("/elsewhere/a.rs", repo), "/elsewhere/a.rs");
    }

    #[test]
    fn human_bytes_steps_up_by_1024() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024), "1.0 KB");
        assert_eq!(human_bytes(27 * 1024 * 1024), "27.0 MB");
    }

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
                lexical_rank: None,
                semantic_rrf: score,
                lexical_rrf: 0.0,
                exact_definition_rrf: 0.0,
                definition_boost: 1.0,
                name_boost: 1.0,
                noise_penalty: 1.0,
                exact_definition: false,
            },
        }
    }

    /// A second chunk of a file already listed is a sibling, and spending one of
    /// ten index lines on it costs a distinct file.
    #[test]
    fn folding_keeps_the_best_chunk_of_each_file() {
        let folded = distinct_files(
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

    /// A session chunk at `line`, so folding can be tested against a log.
    fn session_result(path: &str, line: u32, score: f32) -> ExplainedResult {
        let mut item = result(path, line, score);
        item.result.chunk.source_type = SourceType::Session;
        item.result.chunk.end_line = line;
        item
    }

    #[test]
    fn one_day_of_sessions_can_fill_more_than_one_slot() {
        // Two turns of the same log answer two different questions; a whole run
        // is one file, so folding by path would show only the first.
        let folded = distinct_files(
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
        let folded = distinct_files(
            (0..10)
                .map(|i| result(&format!("f{i}.ts"), 1, 0.5))
                .collect(),
            3,
        );
        assert_eq!(folded.len(), 3);
        // The prefetch has to exceed the file count, or a folded repeat would
        // leave the last slot empty rather than filled by the next file.
        let repeated = distinct_files(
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
    fn parses_a_path_and_line() {
        assert_eq!(
            parse_target("src/agent/session.rs:29").unwrap(),
            ("src/agent/session.rs".to_owned(), 29)
        );
    }

    /// `search` prints `file:start-end`, so that form has to work too.
    #[test]
    fn accepts_the_span_search_prints() {
        assert_eq!(
            parse_target("src/tools.rs:21-36").unwrap(),
            ("src/tools.rs".to_owned(), 21)
        );
    }

    /// A path may contain colons; the last one is the separator.
    #[test]
    fn splits_on_the_last_colon() {
        assert_eq!(
            parse_target("odd:dir/a.rs:7").unwrap(),
            ("odd:dir/a.rs".to_owned(), 7)
        );
    }

    /// `Cli` deliberately has no `Debug`, so `unwrap_err` is unavailable.
    fn parse_error<const N: usize>(args: [&str; N]) -> clap::error::Error {
        use super::Cli;
        use clap::Parser;

        match Cli::try_parse_from(args) {
            Ok(_) => panic!("expected a usage error for {args:?}"),
            Err(err) => err,
        }
    }

    /// A command is required, so an ordinary query is a usage error rather
    /// than a command and the word `clear` can never be read as one.
    #[test]
    fn a_bare_query_is_rejected_and_the_command_list_is_offered() {
        let err = parse_error(["onesearch", "where are tools registered"]);
        assert_eq!(err.kind(), clap::error::ErrorKind::InvalidSubcommand);

        // Options without a command are the same class of usage error.
        let err = parse_error(["onesearch", "--repo-dir", "/repo"]);
        assert_eq!(err.kind(), clap::error::ErrorKind::MissingSubcommand);
    }

    /// `search` still requires its query, rather than searching for nothing.
    #[test]
    fn search_without_a_query_is_rejected() {
        let err = parse_error(["onesearch", "search"]);
        assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
    }

    /// `clear` takes no query, and its scope flags must reach the handler.
    #[test]
    fn cli_dispatches_clear_with_its_scope_flags() {
        use super::{Cli, Command};
        use clap::Parser;

        let cli = Cli::try_parse_from(["onesearch", "clear"]).unwrap();
        match cli.command {
            Command::Clear(args) => assert!(!args.all && !args.dry_run),
            _ => panic!("`clear` did not dispatch to Command::Clear"),
        }

        let cli = Cli::try_parse_from(["onesearch", "clear", "--all", "--dry-run"]).unwrap();
        match cli.command {
            Command::Clear(args) => assert!(args.all && args.dry_run),
            _ => panic!("`clear --all --dry-run` did not dispatch to Command::Clear"),
        }
    }

    #[test]
    fn repo_and_session_dirs_default_and_override() {
        use super::Cli;
        use clap::Parser;
        use std::path::PathBuf;

        let cli = Cli::try_parse_from(["onesearch", "search", "query"]).unwrap();
        assert_eq!(cli.repo_dir, PathBuf::from("."));
        assert_eq!(cli.session_dir, None);

        let cli =
            Cli::try_parse_from(["onesearch", "--repo-dir", "/repo", "search", "query"]).unwrap();
        assert_eq!(cli.repo_dir, PathBuf::from("/repo"));
        assert_eq!(cli.session_dir, None);

        let cli = Cli::try_parse_from([
            "onesearch",
            "--repo-dir",
            "/repo",
            "--session-dir",
            "logs",
            "search",
            "query",
        ])
        .unwrap();
        assert_eq!(cli.repo_dir, PathBuf::from("/repo"));
        assert_eq!(cli.session_dir, Some(PathBuf::from("logs")));
    }

    #[test]
    fn cli_dispatches_related_and_its_aliases() {
        use super::{Cli, Command};
        use clap::Parser;

        for name in ["related", "rel", "find-related"] {
            let cli =
                Cli::try_parse_from(["onesearch", name, "src/tools.rs:42", "-k", "3"]).unwrap();
            match cli.command {
                Command::Related(args) => {
                    assert_eq!(args.target, "src/tools.rs:42");
                    assert_eq!(args.top_k, 3);
                }
                _ => panic!("{name} did not dispatch to `related`"),
            }
        }
    }

    /// `--filter` is global, so it is listed in the top-level help and may
    /// appear before or after the subcommand.
    #[test]
    fn filter_is_global_and_defaults_to_code() {
        use super::Cli;
        use clap::{CommandFactory, Parser};
        use onesearch::search::filter::Filter as SearchFilter;

        let help = Cli::command().render_help().to_string();
        assert!(help.contains("--filter"), "top-level help lists --filter");

        let cli = Cli::try_parse_from(["onesearch", "search", "q"]).unwrap();
        assert_eq!(cli.filter.filter(), SearchFilter::Code);
        let cli = Cli::try_parse_from(["onesearch", "--filter", "docs", "search", "q"]).unwrap();
        assert_eq!(cli.filter.filter(), SearchFilter::Docs);
        let cli = Cli::try_parse_from(["onesearch", "search", "q", "--filter", "all"]).unwrap();
        assert_eq!(cli.filter.filter(), SearchFilter::All);
        let cli =
            Cli::try_parse_from(["onesearch", "related", "a.rs:1", "--filter", "session"]).unwrap();
        assert_eq!(cli.filter.filter(), SearchFilter::Session);
    }

    #[test]
    fn rejects_a_target_without_a_line() {
        assert!(parse_target("src/tools.rs").is_err());
        assert!(parse_target(":12").is_err());
        assert!(parse_target("src/tools.rs:0").is_err());
        assert!(parse_target("src/tools.rs:abc").is_err());
    }
}
