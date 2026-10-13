use clap::{Parser, Subcommand};
use onesearch::search::{
    index,
    types::{ExplainedResult, SourceType},
};
use std::io::BufRead;
use std::path::PathBuf;

#[derive(Parser)]
struct Cli {
    #[arg(long, default_value = ".")]
    root: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Answer one query.
    Search {
        query: String,
        #[arg(long, default_value_t = 10)]
        top_k: usize,
        #[arg(long, default_value = "all")]
        filter: String,
        /// Show semantic/lexical ranks and every score multiplier.
        #[arg(long)]
        explain: bool,
        /// Emit one JSON object per query instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Answer one query per stdin line, loading the model and index once.
    /// Queries are matched against a fresh index; this does not watch files.
    Batch {
        #[arg(long, default_value_t = 10)]
        top_k: usize,
        #[arg(long, default_value = "all")]
        filter: String,
        #[arg(long)]
        explain: bool,
        /// Print per-query elapsed milliseconds to stderr (timing only).
        #[arg(long)]
        timing: bool,
        /// Emit one JSON object per query instead of text.
        #[arg(long)]
        json: bool,
    },
    Index,
}

fn parse_filter(filter: &str) -> anyhow::Result<Option<SourceType>> {
    match filter {
        "code" => Ok(Some(SourceType::Code)),
        "session" => Ok(Some(SourceType::Session)),
        "all" => Ok(None),
        _ => anyhow::bail!("filter must be code, session, or all"),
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

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let root = cli.root.canonicalize()?;
    let (index, stats) = index::persist::refresh(&root)?;
    match cli.command {
        Command::Index => println!(
            "Indexed {} chunks (reused {} files, rebuilt {}, deleted {}); cache: {}",
            index.chunks.len(),
            stats.reused,
            stats.rebuilt,
            stats.deleted,
            index::persist::cache_path(&root).display()
        ),
        Command::Search {
            query,
            top_k,
            filter,
            explain,
            json,
        } => {
            let filter = parse_filter(&filter)?;
            let results = index.search_explained(&query, top_k, filter)?;
            print(&query, &results, explain, json);
        }
        Command::Batch {
            top_k,
            filter,
            explain,
            timing,
            json,
        } => {
            let filter = parse_filter(&filter)?;
            // First query includes model warm-up; later queries are the
            // in-process steady state used for timing.
            for line in std::io::stdin().lock().lines() {
                let query = line?;
                if query.trim().is_empty() {
                    continue;
                }
                let started = std::time::Instant::now();
                let results = index.search_explained(&query, top_k, filter)?;
                if timing {
                    eprintln!(
                        "{}ms\t{}",
                        started.elapsed().as_secs_f64() * 1000.0,
                        query.chars().take(60).collect::<String>()
                    );
                }
                print(&query, &results, explain, json);
            }
        }
    }
    Ok(())
}
