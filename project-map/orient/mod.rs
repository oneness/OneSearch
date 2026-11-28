//! Config-free, deterministic structural overview from static analysis.
//!
//! The public surface is small: [`print_flow`] renders the map to stdout.
//! The scan and graph live in `analyze`; the ASCII rendering lives in `diagram`.
//! Both are kept beside the `project-map` tool because that folder owns static
//! views of a checkout, even though this generator shares no code with the
//! citation map.

mod analyze;
mod cache;
mod diagram;
mod flow;
mod rank;
mod source;

pub(crate) use diagram::render;

use anyhow::Result;
use std::path::Path;

/// Render the flow to stdout. Redirect to keep a copy; the tool writes no files.
pub(crate) fn print_flow(root: &Path) -> Result<()> {
    let document = render(root)?;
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
        let first = render(dir.path()).unwrap();
        assert_eq!(first, render(dir.path()).unwrap());
        assert!(first.contains("01 · SOURCE · input"));
        assert!(first.contains("02 · FLOW · transform"));
        assert!(first.contains("03 · SINK · output"));
        assert!(first.contains("                                   v"));
        assert!(first.contains("src/main.rs:1"));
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
        let document = render(dir.path()).unwrap();
        assert!(document.contains("01 · SOURCE · start"));
        assert!(document.contains("03 · SINK · finish"));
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
            let document = render(dir.path()).unwrap_or_else(|error| panic!("{ext}: {error}"));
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
        let error = render(dir.path()).unwrap_err();
        assert!(error.to_string().contains("no source files"));
    }
}
