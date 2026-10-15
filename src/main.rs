use clap::{Args, Parser, Subcommand, ValueEnum};
use onesearch::search::{
    index,
    index::SearchIndex,
    types::{ExplainedResult, SourceType},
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
    #[arg(long, default_value_t = 10)]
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
    #[arg(long, default_value_t = 10)]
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

#[derive(Subcommand)]
enum Command {
    /// Answer one query (the default when no subcommand is given).
    Search(SearchArgs),
    /// Answer one query per stdin line, loading the model and index once.
    /// Queries are matched against a fresh index; this does not watch files.
    Batch(BatchArgs),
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

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let root = cli.root.canonicalize()?;
    let (index, stats) = index::persist::refresh(&root)?;
    match cli.command {
        Some(Command::Index) => println!(
            "Indexed {} chunks (reused {} files, rebuilt {}, deleted {}); cache: {}",
            index.chunks.len(),
            stats.reused,
            stats.rebuilt,
            stats.deleted,
            index::persist::cache_path(&root).display()
        ),
        Some(Command::Search(args)) => run_search(&index, args)?,
        Some(Command::Batch(args)) => run_batch(&index, args)?,
        None => run_search(&index, cli.search)?,
    }
    Ok(())
}
