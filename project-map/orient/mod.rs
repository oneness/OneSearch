//! Config-free, deterministic flow diagram from static analysis.
//!
//! The public surface is small: [`generate`] writes the diagram. The scan and
//! graph live in `analyze`; the ASCII rendering lives in `diagram`. Both are
//! kept beside the `project-map` tool because that folder owns static views of
//! a checkout, even though this generator shares no code with the citation map.

mod analyze;
mod diagram;
mod source;

pub(crate) use diagram::render;

use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// Where the document goes unless the caller names another file. `.oneloop`
/// is the tool's own data directory, so a first run cannot overwrite a repo's
/// hand-written docs.
pub(crate) const DEFAULT_OUT: &str = ".oneloop/mental-model.md";

/// Render and write the document. The returned path is relative to the root.
pub(crate) fn generate(root: &Path, out: Option<&Path>) -> Result<PathBuf> {
    let document = render(root)?;
    let target = root.join(out.unwrap_or_else(|| Path::new(DEFAULT_OUT)));
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    fs::write(&target, &document).with_context(|| format!("writing {}", target.display()))?;
    println!(
        "wrote {}",
        target.strip_prefix(root).unwrap_or(&target).display()
    );
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use onesearch::search::languages;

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
    fn generate_writes_the_default_artifact() {
        let dir = fixture();
        let path = generate(dir.path(), None).unwrap();
        assert_eq!(path, dir.path().join(DEFAULT_OUT));
        assert!(fs::read_to_string(path).unwrap().contains("## The flow"));
    }

    #[test]
    fn a_checkout_without_parsable_sources_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "nothing here").unwrap();
        let error = render(dir.path()).unwrap_err();
        assert!(error.to_string().contains("no source files"));
    }
}
