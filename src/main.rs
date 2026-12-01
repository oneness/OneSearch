use clap::{Args, CommandFactory, Parser, Subcommand};
use onesearch::{
    location, output,
    search::{config::Config, filter::Filter, index, index::SearchIndex, ranking::RankMode},
};
use std::io::BufRead;
use std::path::PathBuf;

// The orient generator lives beside the project-map tool it will eventually
// share a scan with; it has no search state, so it stays out of the library.
#[path = "../project-map/orient/mod.rs"]
mod orient;

#[derive(Parser)]
#[command(
    name = "onesearch",
    version,
    about = "Search a repository's indexed code and coding-agent session logs.",
    arg_required_else_help = true
)]
struct Cli {
    /// Repository to index as code; must be a Git checkout.
    #[arg(long, global = true, default_value = ".", value_name = "DIR")]
    repo_dir: PathBuf,
    /// Session-log directory. Repeat to index several stores; with no
    /// override, only `<REPO-DIR>/.oneloop/sessions` is indexed.
    /// Relative paths are taken from `--repo-dir`.
    #[arg(long, global = true, value_name = "DIR")]
    session_dir: Vec<PathBuf>,
    /// Which chunks to search: `code` (the default), `docs`, `config`,
    /// `session` or `all`. Documentation and configuration repeat a question's
    /// words, so they are searched only when asked for.
    #[arg(long, global = true, value_enum, default_value_t = Filter::Code)]
    filter: Filter,
    /// Which retriever supplies candidates. `lexical` skips the model and the
    /// query embedding; `semantic` skips BM25; `hybrid` uses both. Only `search`
    /// and `batch` consult this; `related` is always cosine.
    #[arg(long, global = true, value_enum, default_value_t = RankMode::Hybrid, value_name = "MODE")]
    rank: RankMode,
    /// A command is required, so a query is never mistaken for one: `clear`
    /// and `index` can exist without stealing the word from the search path.
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct OutputArgs {
    /// Maximum results to print per query. Text output keeps one hit per file,
    /// so a corpus with fewer distinct files among its top candidates prints
    /// fewer than this rather than reaching further down the ranking.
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
    /// Print only the file list and the top match's block, for agents.
    #[arg(long)]
    agent: bool,
    /// Print elapsed milliseconds to stderr (timing only).
    #[arg(long)]
    timing: bool,
}

#[derive(Args)]
struct SearchArgs {
    /// Text to search for; a bare identifier is treated as a symbol lookup.
    query: String,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct BatchArgs {
    #[command(flatten)]
    output: OutputArgs,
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

#[derive(Args)]
struct OrientArgs {
    /// Emit one JSON document instead of the ASCII map.
    #[arg(long)]
    json: bool,
    /// Replace the ASCII flow diagram with compact, cited flow lines.
    #[arg(long)]
    agent: bool,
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
    /// Print a bounded structural overview from source files.
    ///
    /// Parses Rust, Python, JavaScript, TypeScript, Go and Swift with the
    /// linked grammars; no search index or embedding model is loaded.
    Orient(OrientArgs),
    /// Build or refresh the index and print its size and cache path.
    Index,
    /// Delete the cached index so the next search rebuilds it.
    ///
    /// Only this checkout's snapshot goes unless `--all` is given; nothing is
    /// rebuilt here, so this is the way to free the disk or force a cold run.
    Clear(ClearArgs),
}

/// Whether repeats of a file are folded away. The default text and `--agent`
/// views spend one slot per file; `--json` and `--all-chunks` keep the ranking.
fn folding(json: bool, all_chunks: bool, agent: bool) -> bool {
    if json {
        false
    } else if agent {
        true
    } else {
        !all_chunks
    }
}

/// A command-line rank mode overrides the configuration's default. It is a
/// query-time choice: no snapshot is rebuilt when it changes.
fn apply_rank(config: &mut Config, rank: RankMode) {
    config.rank = rank;
}

/// `--timing`: one line per query on stderr, so stdout stays the results. The
/// query is clipped because a batch line can be a paragraph.
fn report_timing(started: std::time::Instant, query: &str) {
    eprintln!(
        "{:.1}ms\t{}",
        started.elapsed().as_secs_f64() * 1000.0,
        query.chars().take(60).collect::<String>()
    );
}

fn run_search(
    index: &SearchIndex,
    args: SearchArgs,
    filter: Filter,
    rank: RankMode,
) -> anyhow::Result<()> {
    let query = args.query;
    let started = std::time::Instant::now();
    let results = output::ranked(
        index,
        &query,
        args.output.top_k,
        filter,
        folding(args.output.json, args.output.all_chunks, args.output.agent),
    )?;
    if args.output.timing {
        report_timing(started, &query);
    }
    if args.output.json {
        let plan = output::plan(index, &query, &results, output::PLAN_RANGES_PER_FILE);
        output::print_json(&query, &results, &plan);
    } else if args.output.agent {
        output::print_agent(&query, &results);
    } else {
        output::print(&query, &results, args.output.explain, rank);
    }
    Ok(())
}

fn run_batch(
    index: &SearchIndex,
    args: BatchArgs,
    filter: Filter,
    rank: RankMode,
) -> anyhow::Result<()> {
    // First query includes model warm-up; later queries are the in-process
    // steady state used for timing.
    let fold = folding(args.output.json, args.output.all_chunks, args.output.agent);
    for line in std::io::stdin().lock().lines() {
        let query = line?;
        if query.trim().is_empty() {
            continue;
        }
        let started = std::time::Instant::now();
        let results = output::ranked(index, &query, args.output.top_k, filter, fold)?;
        if args.output.timing {
            report_timing(started, &query);
        }
        if args.output.json {
            let plan = output::plan(index, &query, &results, output::PLAN_RANGES_PER_FILE);
            output::print_json(&query, &results, &plan);
        } else if args.output.agent {
            output::print_agent(&query, &results);
        } else {
            output::print(&query, &results, args.output.explain, rank);
        }
    }
    Ok(())
}

fn run_related(
    index: &SearchIndex,
    args: RelatedArgs,
    filter: Filter,
    repo: &std::path::Path,
) -> anyhow::Result<()> {
    let (file_path, line) = location::parse(&args.target)?;
    let file_path = location::normalize(&file_path, repo);
    let Some(seed) = index.resolve_chunk(&file_path, line) else {
        anyhow::bail!(
            "no indexed chunk contains {file_path}:{line}; use a path and line from a search result"
        );
    };
    let started = std::time::Instant::now();
    let results = index.find_related(seed, args.top_k, filter)?;
    if args.timing {
        report_timing(started, &format!("related to {file_path}:{line}"));
    }
    output::print_related(&file_path, line, &results, args.json);
    Ok(())
}

/// The line `index` prints: what the build did, and where the snapshot is.
///
/// Separate from the command so the wording can be read and tested. It is the
/// only report of a file that was skipped — a tracked file over the size cap or
/// a symlink is in no search at all — so a build that quietly loses one must say
/// so here.
fn build_summary(
    chunks: usize,
    seconds: f64,
    stats: &index::persist::Stats,
    cache: &std::path::Path,
) -> String {
    let unreadable = if stats.unreadable == 0 {
        String::new()
    } else {
        format!(", unreadable {}", stats.unreadable)
    };
    let skipped = if stats.skipped == 0 {
        String::new()
    } else {
        format!(", skipped {} (size or symlink)", stats.skipped)
    };
    let cache = cache.display();
    let (reused, rebuilt, deleted) = (stats.reused, stats.rebuilt, stats.deleted);
    format!(
        "Indexed {chunks} chunks in {seconds:.2}s (reused {reused} files, rebuilt {rebuilt}, deleted {deleted}{unreadable}{skipped}); cache: {cache}"
    )
}

fn run_clear(corpus: &index::persist::Corpus, args: &ClearArgs) -> anyhow::Result<()> {
    let cleared = index::persist::clear(corpus, args.all, args.dry_run)?;
    if cleared.is_empty() {
        println!("no cached snapshot to clear");
        return Ok(());
    }
    let count = cleared.len();
    let total: u64 = cleared.iter().map(|(_, size)| size).sum();
    let total = output::human_bytes(total);
    let verb = if args.dry_run {
        "would remove"
    } else {
        "removed"
    };
    println!("{verb} {count} snapshot(s), {total}:");
    for (path, bytes) in &cleared {
        let path = path.display();
        let size = output::human_bytes(*bytes);
        println!("  {path} ({size})");
    }
    Ok(())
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
    // `orient` reads source only: it must not build a search index or load the
    // embedding model. It is answered here, before the shared refresh.
    if let Command::Orient(args) = &cli.command {
        orient::print(&repo_dir, args.json, args.agent)?;
        return Ok(());
    }
    let filter = cli.filter;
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
        _ => {
            let mut config = Config::from_env()?;
            apply_rank(&mut config, cli.rank);
            index::persist::refresh_with(&corpus, config)?
        }
    };
    let build = build_started.elapsed();
    match cli.command {
        Command::Index => {
            // Reported here as well as in the progress bar, because a bar is a
            // terminal affordance and a summary is not.
            let summary = build_summary(
                index.chunks().len(),
                build.as_secs_f64(),
                &stats,
                &index::persist::cache_path(&corpus),
            );
            println!("{summary}");
        }
        Command::Search(args) => run_search(&index, args, filter, cli.rank)?,
        Command::Batch(args) => run_batch(&index, args, filter, cli.rank)?,
        Command::Related(args) => run_related(&index, args, filter, &repo_dir)?,
        // Answered above, before anything was built.
        Command::Clear(_) | Command::Orient(_) => unreachable!(),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{apply_rank, build_summary, Cli};
    use crate::index;
    use clap::{CommandFactory, Parser};
    use onesearch::search::config::Config;
    use onesearch::search::filter::Filter;
    use onesearch::search::ranking::RankMode;

    /// `Cli` deliberately has no `Debug`, so `unwrap_err` is unavailable.
    fn parse_error<const N: usize>(args: [&str; N]) -> clap::error::Error {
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

    /// `--agent` selects the compact text view, not the human render or JSON.
    #[test]
    fn search_dispatches_the_agent_flag() {
        use super::Command;

        let cli = Cli::try_parse_from(["onesearch", "search", "q", "--agent"]).unwrap();
        match cli.command {
            Command::Search(args) => assert!(args.output.agent),
            _ => panic!("`--agent` did not reach Command::Search"),
        }
        let cli = Cli::try_parse_from(["onesearch", "search", "q"]).unwrap();
        match cli.command {
            Command::Search(args) => assert!(!args.output.agent),
            _ => panic!("search did not dispatch to Command::Search"),
        }
    }

    /// `clear` takes no query, and its scope flags must reach the handler.
    #[test]
    fn cli_dispatches_clear_with_its_scope_flags() {
        use super::Command;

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

    /// `orient` writes to stdout: its only option is the output format.
    #[test]
    fn orient_dispatches_without_an_output_path_option() {
        use super::Command;

        let cli = Cli::try_parse_from(["onesearch", "orient"]).unwrap();
        assert!(matches!(cli.command, Command::Orient(args) if !args.json));
        let cli = Cli::try_parse_from(["onesearch", "orient", "--json"]).unwrap();
        assert!(matches!(cli.command, Command::Orient(args) if args.json));
        let cli = Cli::try_parse_from(["onesearch", "orient", "--agent"]).unwrap();
        assert!(matches!(cli.command, Command::Orient(args) if args.agent));

        let err = parse_error(["onesearch", "orient", "--out", "notes/model.md"]);
        assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
    }

    /// The summary is the only place a skipped or unreadable file is named, so
    /// both have to reach the line a user reads.
    #[test]
    fn the_index_summary_names_what_the_build_could_not_use() {
        let quiet = index::persist::Stats {
            reused: 3,
            rebuilt: 1,
            deleted: 2,
            ..index::persist::Stats::default()
        };
        assert_eq!(
            build_summary(10, 1.234, &quiet, std::path::Path::new("/cache/s.osb")),
            "Indexed 10 chunks in 1.23s (reused 3 files, rebuilt 1, deleted 2); cache: /cache/s.osb"
        );

        let noisy = index::persist::Stats {
            unreadable: 1,
            skipped: 4,
            ..quiet
        };
        assert_eq!(
            build_summary(10, 1.234, &noisy, std::path::Path::new("/cache/s.osb")),
            "Indexed 10 chunks in 1.23s (reused 3 files, rebuilt 1, deleted 2, unreadable 1, \
             skipped 4 (size or symlink)); cache: /cache/s.osb"
        );
    }

    #[test]
    fn repo_and_session_dirs_default_and_override() {
        use std::path::PathBuf;

        let cli = Cli::try_parse_from(["onesearch", "search", "query"]).unwrap();
        assert_eq!(cli.repo_dir, PathBuf::from("."));
        assert_eq!(cli.session_dir, Vec::<PathBuf>::new());

        let cli =
            Cli::try_parse_from(["onesearch", "--repo-dir", "/repo", "search", "query"]).unwrap();
        assert_eq!(cli.repo_dir, PathBuf::from("/repo"));
        assert_eq!(cli.session_dir, Vec::<PathBuf>::new());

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
        assert_eq!(cli.session_dir, vec![PathBuf::from("logs")]);

        let cli = Cli::try_parse_from([
            "onesearch",
            "--session-dir",
            "logs",
            "--session-dir",
            "/elsewhere/codex",
            "search",
            "query",
        ])
        .unwrap();
        assert_eq!(
            cli.session_dir,
            vec![PathBuf::from("logs"), PathBuf::from("/elsewhere/codex")]
        );
    }

    #[test]
    fn cli_dispatches_related_and_its_aliases() {
        use super::Command;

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
    /// appear before or after the subcommand. The values are the library's own
    /// enum, so the command line cannot vocabulary-drift from the filter.
    #[test]
    fn filter_is_global_and_defaults_to_code() {
        let help = Cli::command().render_help().to_string();
        assert!(help.contains("--filter"), "top-level help lists --filter");

        let cli = Cli::try_parse_from(["onesearch", "search", "q"]).unwrap();
        assert_eq!(cli.filter, Filter::Code);
        let cli = Cli::try_parse_from(["onesearch", "--filter", "docs", "search", "q"]).unwrap();
        assert_eq!(cli.filter, Filter::Docs);
        let cli = Cli::try_parse_from(["onesearch", "search", "q", "--filter", "all"]).unwrap();
        assert_eq!(cli.filter, Filter::All);
        let cli =
            Cli::try_parse_from(["onesearch", "related", "a.rs:1", "--filter", "session"]).unwrap();
        assert_eq!(cli.filter, Filter::Session);
    }

    /// `--rank` is global like `--filter`, and an unknown mode is a usage
    /// error rather than a silent fallback to hybrid.
    #[test]
    fn rank_is_global_and_defaults_to_hybrid() {
        let help = Cli::command().render_help().to_string();
        assert!(help.contains("--rank"), "top-level help lists --rank");

        let cli = Cli::try_parse_from(["onesearch", "search", "q"]).unwrap();
        assert_eq!(cli.rank, RankMode::Hybrid);
        let cli = Cli::try_parse_from(["onesearch", "--rank", "lexical", "search", "q"]).unwrap();
        assert_eq!(cli.rank, RankMode::Lexical);
        let cli = Cli::try_parse_from(["onesearch", "search", "q", "--rank", "semantic"]).unwrap();
        assert_eq!(cli.rank, RankMode::Semantic);
        assert!(Cli::try_parse_from(["onesearch", "--rank", "fuzzy", "search", "q"]).is_err());
    }

    #[test]
    fn a_cli_rank_reaches_the_config_without_touching_the_rest() {
        let mut config = Config {
            chunk_chars: 321,
            ..Config::default()
        };
        apply_rank(&mut config, RankMode::Lexical);
        assert_eq!(config.rank, RankMode::Lexical);
        assert_eq!(config.chunk_chars, 321);
    }
}
