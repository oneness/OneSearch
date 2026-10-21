use clap::{Args, Parser, Subcommand, ValueEnum};
use onesearch::search::{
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
    arg_required_else_help = true,
    subcommand_precedence_over_arg = true
)]
struct Cli {
    /// Repository to index as code; must be a Git checkout.
    #[arg(long, global = true, default_value = ".", value_name = "DIR")]
    repo_dir: PathBuf,
    /// Directory of `.jsonl` session logs [default: <REPO-DIR>/.oneloop/sessions].
    /// A relative path is taken from `--repo-dir`.
    #[arg(long, global = true, value_name = "DIR")]
    session_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
    /// `search` is the default subcommand, so `onesearch "query"` works.
    #[command(flatten)]
    search: SearchArgs,
}

#[derive(Args)]
struct SearchArgs {
    /// Text to search for; a bare identifier is treated as a symbol lookup.
    query: Option<String>,
    /// Maximum number of results to print.
    #[arg(long, short = 'k', default_value_t = 10)]
    top_k: usize,
    /// Which chunks to search.
    #[arg(long, value_enum, default_value_t = Filter::All)]
    filter: Filter,
    /// Show semantic/lexical ranks and every score multiplier.
    #[arg(long)]
    explain: bool,
    /// Emit one JSON object per query instead of text.
    #[arg(long)]
    json: bool,
    /// Print elapsed milliseconds to stderr (timing only).
    #[arg(long)]
    timing: bool,
}

#[derive(Args)]
struct BatchArgs {
    /// Maximum number of results to print per query.
    #[arg(long, short = 'k', default_value_t = 10)]
    top_k: usize,
    /// Which chunks to search.
    #[arg(long, value_enum, default_value_t = Filter::All)]
    filter: Filter,
    /// Show semantic/lexical ranks and every score multiplier.
    #[arg(long)]
    explain: bool,
    /// Print per-query elapsed milliseconds to stderr (timing only).
    #[arg(long)]
    timing: bool,
    /// Emit one JSON object per query instead of text.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct RelatedArgs {
    /// Location to start from, exactly as `search` prints it: `FILE:LINE`,
    /// or the span form `FILE:START-END`.
    target: String,
    /// Maximum number of related chunks to print.
    #[arg(long, short = 'k', default_value_t = 5)]
    top_k: usize,
    /// Which neighbours to consider.
    #[arg(long, value_enum, default_value_t = Filter::Code)]
    filter: Filter,
    /// Emit one JSON object instead of text.
    #[arg(long)]
    json: bool,
    /// Print elapsed milliseconds to stderr (timing only).
    #[arg(long)]
    timing: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Answer one query (the default when no subcommand is given).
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
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum Filter {
    /// Indexed repository files only.
    Code,
    /// OneLoop session logs only.
    Session,
    /// Code and session chunks together.
    All,
}

impl Filter {
    fn source_type(self) -> Option<SourceType> {
        match self {
            Filter::Code => Some(SourceType::Code),
            Filter::Session => Some(SourceType::Session),
            Filter::All => None,
        }
    }
}

fn print(query: &str, results: &[ExplainedResult], explain: bool, json: bool) {
    if json {
        // Full breakdown so callers can audit ranking without re-running.
        let payload = serde_json::json!({ "query": query, "results": results });
        println!("{}", serde_json::to_string(&payload).unwrap_or_default());
        return;
    }
    for item in results {
        let result = &item.result;
        println!(
            "{:.4} {}:{}-{}\n{}\n",
            result.score,
            result.chunk.file_path,
            result.chunk.start_line,
            result.chunk.end_line,
            result.chunk.content
        );
        if explain {
            let b = &item.breakdown;
            println!(
                "  score = (semantic_rrf {:.6} [rank {:?}] + lexical_rrf {:.6} [rank {:?}] + exact_definition {:.6}) × definition {:.1} × noise {:.1}\n",
                b.semantic_rrf, b.semantic_rank, b.lexical_rrf, b.lexical_rank,
                b.exact_definition_rrf, b.definition_boost, b.noise_penalty,
            );
        }
    }
}

fn run_search(index: &SearchIndex, args: SearchArgs) -> anyhow::Result<()> {
    let Some(query) = args.query else {
        anyhow::bail!("no query given; run `onesearch --help`");
    };
    let started = std::time::Instant::now();
    let results = index.search_explained(&query, args.top_k, args.filter.source_type())?;
    if args.timing {
        eprintln!("{:.1}ms\t{query}", started.elapsed().as_secs_f64() * 1000.0);
    }
    print(&query, &results, args.explain, args.json);
    Ok(())
}

fn run_batch(index: &SearchIndex, args: BatchArgs) -> anyhow::Result<()> {
    let filter = args.filter.source_type();
    // First query includes model warm-up; later queries are the in-process
    // steady state used for timing.
    for line in std::io::stdin().lock().lines() {
        let query = line?;
        if query.trim().is_empty() {
            continue;
        }
        let started = std::time::Instant::now();
        let results = index.search_explained(&query, args.top_k, filter)?;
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

fn run_related(index: &SearchIndex, args: RelatedArgs) -> anyhow::Result<()> {
    let (file_path, line) = parse_target(&args.target)?;
    let Some(seed) = index.resolve_chunk(&file_path, line) else {
        anyhow::bail!(
            "no indexed chunk contains {file_path}:{line}; use a path and line from a search result"
        );
    };
    let started = std::time::Instant::now();
    let results = index.find_related(seed, args.top_k, args.filter.source_type())?;
    if args.timing {
        eprintln!(
            "{:.1}ms\trelated to {file_path}:{line}",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }
    print_related(&file_path, line, &results, args.json);
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let repo_dir = cli.repo_dir.canonicalize()?;
    let corpus = index::persist::Corpus::checkout_with(&repo_dir, cli.session_dir);
    let (index, stats) = index::persist::refresh(&corpus)?;
    match cli.command {
        Some(Command::Index) => println!(
            "Indexed {} chunks (reused {} files, rebuilt {}, deleted {}); cache: {}",
            index.chunks.len(),
            stats.reused,
            stats.rebuilt,
            stats.deleted,
            index::persist::cache_path(&corpus).display()
        ),
        Some(Command::Search(args)) => run_search(&index, args)?,
        Some(Command::Batch(args)) => run_batch(&index, args)?,
        Some(Command::Related(args)) => run_related(&index, args)?,
        None => run_search(&index, cli.search)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_target;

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

    #[test]
    fn repo_and_session_dirs_default_and_override() {
        use super::Cli;
        use clap::Parser;
        use std::path::PathBuf;

        let cli = Cli::try_parse_from(["onesearch", "query"]).unwrap();
        assert_eq!(cli.repo_dir, PathBuf::from("."));
        assert_eq!(cli.session_dir, None);

        let cli = Cli::try_parse_from(["onesearch", "--repo-dir", "/repo", "query"]).unwrap();
        assert_eq!(cli.repo_dir, PathBuf::from("/repo"));
        assert_eq!(cli.session_dir, None);

        let cli = Cli::try_parse_from([
            "onesearch",
            "--repo-dir",
            "/repo",
            "--session-dir",
            "logs",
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
                Some(Command::Related(args)) => {
                    assert_eq!(args.target, "src/tools.rs:42");
                    assert_eq!(args.top_k, 3);
                }
                _ => panic!("{name} did not dispatch to `related`"),
            }
        }
    }

    #[test]
    fn rejects_a_target_without_a_line() {
        assert!(parse_target("src/tools.rs").is_err());
        assert!(parse_target(":12").is_err());
        assert!(parse_target("src/tools.rs:0").is_err());
        assert!(parse_target("src/tools.rs:abc").is_err());
    }
}
