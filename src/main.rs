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
    /// Repository root to index and search.
    #[arg(long, global = true, default_value = ".")]
    root: PathBuf,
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
struct FindRelatedArgs {
    /// File path as printed by `search` (repository-relative).
    file_path: String,
    /// Line number inside that file (1-indexed).
    line: u32,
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
    /// Find chunks semantically similar to a known `FILE_PATH` `LINE`.
    FindRelated(FindRelatedArgs),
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

fn run_find_related(index: &SearchIndex, args: FindRelatedArgs) -> anyhow::Result<()> {
    let Some(seed) = index.resolve_chunk(&args.file_path, args.line) else {
        anyhow::bail!(
            "no indexed chunk contains {}:{}; use a path and line from a search result",
            args.file_path,
            args.line
        );
    };
    let started = std::time::Instant::now();
    let results = index.find_related(seed, args.top_k, args.filter.source_type())?;
    if args.timing {
        eprintln!(
            "{:.1}ms\trelated to {}:{}",
            started.elapsed().as_secs_f64() * 1000.0,
            args.file_path,
            args.line
        );
    }
    print_related(&args.file_path, args.line, &results, args.json);
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let root = cli.root.canonicalize()?;
    let corpus = index::persist::Corpus::checkout(&root);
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
        Some(Command::FindRelated(args)) => run_find_related(&index, args)?,
        None => run_search(&index, cli.search)?,
    }
    Ok(())
}
