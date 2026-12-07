//! Config-free, deterministic structural overview from static analysis.
//!
//! The public surface is small: [`print_flow`] renders the map to stdout.
//! The scan and graph live in `analyze`; the ASCII rendering lives in `diagram`.
//! Both are kept beside the `project-map` tool because that folder owns static
//! views of a checkout, even though this generator shares no code with the
//! citation map.

mod analyze;
#[cfg(test)]
mod benchmark;
mod cache;
mod communities;
mod concepts;
mod diagram;
mod entrypoints;
mod flow;
mod layers;
mod purpose;
mod rank;
mod runtime;
mod source;
mod workspace;

pub(crate) use diagram::{render_json, render_with};

use anyhow::Result;
use std::path::Path;

/// Render the overview to stdout. Redirect to keep a copy; the tool writes
/// no files. `--json` emits the same facts as one structured document. The
/// default is the compact map; `--full` asks for the ASCII inventory.
pub(crate) fn print(root: &Path, json: bool, compact: bool) -> Result<()> {
    let document = if json {
        render_json(root)?
    } else {
        render_with(root, compact)?
    };
    print!("{document}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use onesearch::search::languages;
    use std::fs;

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("src/main.rs"),
            "fn input() { transform(); }\nfn transform() { output(); }\nfn output() {}\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn render_is_deterministic_and_draws_the_call_flow() {
        let dir = fixture();
        let first = render_with(dir.path(), false).unwrap();
        assert_eq!(first, render_with(dir.path(), false).unwrap());
        assert!(first.contains("01 · SOURCE · input"));
        assert!(first.contains("02 · FLOW · transform"));
        assert!(first.contains("03 · SINK · output"));
        assert!(first.contains("## Core flow"));
        assert!(first.contains("                                   v"));
        assert!(first.contains("src/main.rs:1"));
    }

    #[test]
    fn agent_output_uses_compact_flows() {
        let dir = fixture();
        let document = render_with(dir.path(), true).unwrap();
        assert!(document.contains("## Core flow"));
        assert!(!document.contains("+---"));
        assert!(document.contains(
            "input (src/main.rs:1) → transform (src/main.rs:2, same file) → output (src/main.rs:3, same file)"
        ));
    }

    /// The agent view is a map, not an inventory: the structural catalogues
    /// are what made orient 12 KB on a monorepo while its flow sat at the end.
    #[test]
    fn agent_view_drops_inventory_sections() {
        let dir = fixture();
        fs::write(
            dir.path().join("README.md"),
            "# What\n\nA small map of a small repo.\n",
        )
        .unwrap();
        let document = render_with(dir.path(), true).unwrap();
        assert!(document.contains("## Core flow"));
        for section in [
            "## Concepts",
            "## Workspace",
            "## Entry points",
            "## Runtime surfaces",
            "## Layers",
        ] {
            assert!(!document.contains(section), "still present: {section}");
        }
    }

    /// A demo's `dev` script is an entry point of the demo, not of the repo.
    #[test]
    fn a_demo_tree_does_not_seed_the_core_flow() {
        let dir = fixture();
        fs::create_dir_all(dir.path().join("examples/demo")).unwrap();
        fs::write(
            dir.path().join("examples/demo/package.json"),
            "{\"scripts\": {\"dev\": \"node demo.js\"}}",
        )
        .unwrap();
        fs::write(
            dir.path().join("examples/demo/demo.js"),
            "function demoMain() { demoStep(); }\nfunction demoStep() {}\n",
        )
        .unwrap();
        let document = render_with(dir.path(), true).unwrap();
        assert!(!document.contains("examples/demo"), "{document}");
        assert!(document.contains("src/main.rs"));
    }

    #[test]
    fn a_readme_becomes_a_cited_purpose_brief() {
        let dir = fixture();
        fs::write(
            dir.path().join("README.md"),
            "# What\n\nA small map of a small repo.\n",
        )
        .unwrap();
        let document = render_with(dir.path(), false).unwrap();
        assert!(document.contains("## Purpose"));
        assert!(document.contains("A small map of a small repo."));
        assert!(document.contains("README.md:3"));
    }

    #[test]
    fn python_is_parsed_with_the_same_rules() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("src/flow.py"),
            "def start():\n    middle()\n\ndef middle():\n    finish()\n\ndef finish():\n    pass\n",
        )
        .unwrap();
        let document = render_with(dir.path(), false).unwrap();
        assert!(document.contains("01 · SOURCE · start"));
        assert!(document.contains("03 · SINK · finish"));
    }

    #[test]
    fn json_output_carries_evidence_and_named_flows() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("README.md"), "# What\n\nA tiny repo.\n").unwrap();
        fs::write(
            dir.path().join("src/main.rs"),
            "fn run_search() { transform(); }\nfn transform() { output(); }\nfn output() {}\n",
        )
        .unwrap();
        let document = render_json(dir.path()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&document).unwrap();
        assert_eq!(value["purpose"][0]["source"], "README.md:3");
        assert_eq!(value["core_flow"][0]["name"], "search");
        assert_eq!(value["core_flow"][0]["steps"].as_array().unwrap().len(), 3);
        assert!(value["layers"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()));
    }

    #[test]
    fn a_python_repo_names_a_flow_and_skips_fixtures() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::create_dir_all(dir.path().join("tests/fixtures/code")).unwrap();
        fs::write(dir.path().join("README.md"), "# What\n\nA Python tool.\n").unwrap();
        fs::write(
            dir.path().join("src/main.py"),
            "def run_search():\n    query()\n\ndef query():\n    rank()\n\ndef rank():\n    pass\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("tests/fixtures/code/sample.py"),
            "def fixture_only():\n    pass\n",
        )
        .unwrap();
        let document = render_with(dir.path(), false).unwrap();
        assert!(document.contains("cli · search:"));
        assert!(document.contains("## Layers"));
        assert!(!document.contains("fixture_only"));
    }

    #[test]
    fn a_monorepo_lists_cli_server_endpoint_and_client_flows() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("README.md"), "# What\n\nA small service.\n").unwrap();
        fs::write(
            dir.path().join("src/cli.js"),
            "function runSearch() { query(); }\nfunction query() { rank(); }\nfunction rank() {}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("server.js"),
            "function startServer() { app.listen(3000); }\napp.get('/users', getUsers);\nfunction getUsers() { queryUsers(); }\nfunction queryUsers() {}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("client.js"),
            "function sync() { fetch('/users'); }\n",
        )
        .unwrap();
        let document = render_with(dir.path(), false).unwrap();
        assert!(document.contains("## Runtime surfaces"));
        assert!(document.contains("server · server"));
        assert!(document.contains("GET /users"));
        assert!(document.contains("client · client"));
        assert!(document.contains("CALL /users"));
        assert!(document.contains("cli · search"));
        assert!(document.contains("endpoint · GET /users"));
    }

    #[test]
    fn a_benchmark_scores_entry_points() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("README.md"), "# What\n\nA service.\n").unwrap();
        fs::write(
            dir.path().join("src/cli.js"),
            "function runSearch() { query(); }\nfunction query() {}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("server.js"),
            "function startServer() { app.listen(3000); }\napp.get('/users', getUsers);\nfunction getUsers() { one(); }\nfunction one() {}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("client.js"),
            "function sync() { fetch('/users'); }\n",
        )
        .unwrap();
        let document = render_with(dir.path(), false).unwrap();
        let structured = render_json(dir.path()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&structured).unwrap();
        let expected = std::collections::BTreeSet::from([
            "src/cli.js:1".to_owned(),
            "server.js:1".to_owned(),
            "server.js:3".to_owned(),
            "client.js:1".to_owned(),
        ]);
        let found = super::benchmark::entry_keys(&document);
        let scores = super::benchmark::set_scores(&expected, &found);
        eprintln!(
            "benchmark entries: P={:.3} R={:.3} F1={:.3} found={found:?}",
            scores.precision, scores.recall, scores.f1
        );
        let expected_surfaces = std::collections::BTreeSet::from([
            "client client.js:1".to_owned(),
            "server server.js:1".to_owned(),
        ]);
        let found_surfaces: std::collections::BTreeSet<String> = value["runtime"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                Some(format!(
                    "{} {}",
                    row["kind"].as_str()?,
                    row["evidence"].as_str()?
                ))
            })
            .collect();
        let surface_scores = super::benchmark::set_scores(&expected_surfaces, &found_surfaces);
        eprintln!(
            "benchmark surfaces: P={:.3} R={:.3} F1={:.3} found={found_surfaces:?}",
            surface_scores.precision, surface_scores.recall, surface_scores.f1
        );
        assert!(surface_scores.f1 > 0.5);
        let has_route = value["runtime"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["endpoints"].as_array())
            .flatten()
            .any(|endpoint| endpoint["path"].as_str() == Some("/users"));
        assert!(has_route);
    }

    #[test]
    fn nextjs_file_conventions_become_named_endpoints() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("app/api/users")).unwrap();
        fs::create_dir_all(dir.path().join("app/dashboard")).unwrap();
        fs::write(dir.path().join("README.md"), "# What\n\nA Next.js app.\n").unwrap();
        fs::write(
            dir.path().join("package.json"),
            "{\n  \"scripts\": { \"dev\": \"next dev\" }\n}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("app/api/users/route.ts"),
            "export async function GET() { return users(); }\nfunction users() {}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("app/dashboard/page.tsx"),
            "export default function Page() { return null; }\n",
        )
        .unwrap();
        let document = render_with(dir.path(), false).unwrap();
        assert!(document.contains("server · next.js"));
        assert!(document.contains("GET /api/users"));
        assert!(document.contains("PAGE /dashboard"));
        assert!(document.contains("endpoint · GET /api/users"));
    }

    #[test]
    fn sveltekit_and_remix_route_files_are_recognized() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src/routes/users")).unwrap();
        fs::create_dir_all(dir.path().join("app/routes")).unwrap();
        fs::write(dir.path().join("README.md"), "# What\n\nTwo web apps.\n").unwrap();
        fs::write(
            dir.path().join("src/routes/users/+server.ts"),
            "export async function GET() { return list(); }\nfunction list() {}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("src/routes/+page.svelte"),
            "<h1>Home</h1>\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("app/routes/users.$id.tsx"),
            "export async function loader() { return one(); }\nfunction one() {}\n",
        )
        .unwrap();
        let document = render_with(dir.path(), false).unwrap();
        assert!(document.contains("sveltekit"));
        assert!(document.contains("GET /users"));
        assert!(document.contains("LOAD /"));
        assert!(document.contains("remix"));
        assert!(document.contains("LOADER /users/:id"));
    }

    #[test]
    fn every_linked_grammar_produces_a_flow() {
        let source = |ext: &str| -> &'static str {
            match ext {
                "rs" => "fn alpha() { beta(); }\nfn beta() {}\n",
                "py" => "def alpha():\n    beta()\n\ndef beta():\n    pass\n",
                "js" | "jsx" | "mjs" | "cjs" => {
                    "function alpha() { beta(); }\nfunction beta() {}\n"
                }
                "ts" | "tsx" => "function alpha(): void { beta(); }\nfunction beta(): void {}\n",
                "go" => "package main\n\nfunc alpha() { beta() }\nfunc beta() {}\n",
                "swift" => "func alpha() { beta() }\nfunc beta() {}\n",
                other => panic!("no fixture for grammar extension {other}"),
            }
        };

        for ext in languages::grammar_extensions() {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir_all(dir.path().join("src")).unwrap();
            fs::write(dir.path().join(format!("src/flow.{ext}")), source(ext)).unwrap();
            let document =
                render_with(dir.path(), false).unwrap_or_else(|error| panic!("{ext}: {error}"));
            assert!(
                document.contains("01 · SOURCE · alpha"),
                "{ext}\n{document}"
            );
            assert!(document.contains("02 · SINK · beta"), "{ext}\n{document}");
        }
    }

    #[test]
    fn a_checkout_without_parsable_sources_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "nothing here").unwrap();
        let error = render_with(dir.path(), false).unwrap_err();
        assert!(error.to_string().contains("no source files"));
    }
}
