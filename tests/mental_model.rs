//! Gate `docs/mental-model.md` against the code it describes.
//!
//! The mental model is the page a reader starts from, which makes a stale one
//! worse than none: it is read *instead of* the code. So its load-bearing facts
//! are not trusted, they are re-derived here. Two blocks in the document are
//! marked `gated` and compared against the constants and the module tree, and
//! the score multipliers are checked as behaviour rather than as text.
//!
//! When one of these fails the fix is almost always the document. If it is the
//! test, the test is what says why.

use onesearch::search::{
    chunking,
    config::Config,
    embed,
    index::{codec, persist, session},
    ranking,
    ranking::{boosting, penalties},
    types::{Chunk, SourceType},
};
use std::collections::BTreeSet;
use std::path::Path;

const DOC: &str = include_str!("../docs/mental-model.md");

/// The lines of a `gated` block, with runs of whitespace collapsed, so a column
/// can be widened for readability without touching this test.
fn gated(name: &str) -> Vec<String> {
    let open = format!("<!-- gated:{name} -->");
    let close = format!("<!-- /gated:{name} -->");
    let mut lines = DOC.lines().skip_while(|line| line.trim() != open);
    if lines.next().is_none() {
        panic!("docs/mental-model.md has no `{open}` block");
    }
    lines
        .take_while(|line| line.trim() != close)
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect()
}

/// Every fact the document states as a number, in the order the code builds it.
fn numbers_from_code() -> Vec<String> {
    let config = Config::default();
    vec![
        format!("code chunk chars {}", chunking::MAX_CHARS),
        format!("session chunk chars {}", session::MAX_CHARS),
        format!("embedding dimensions {}", codec::EMBEDDING_DIM),
        format!("embedding model {}", embed::MODEL_NAME),
        format!("snapshot magic {}", String::from_utf8_lossy(codec::MAGIC)),
        format!("snapshot format version {}", codec::FORMAT_VERSION),
        format!("rrf k {}", ranking::RRF_K),
        format!("alpha symbol {}", ranking::ALPHA_SYMBOL),
        format!("alpha natural language {}", ranking::ALPHA_NATURAL_LANGUAGE),
        format!("candidates natural language {}", config.min_candidates),
        format!("candidates symbol {}", config.symbol_candidates),
        format!("bm25 k1 {}", config.bm25.k1),
        format!("bm25 b {}", config.bm25.b),
        format!("plain identifier emphasis {}", config.bm25.plain_emphasis),
        format!("max file bytes {}", persist::MAX_FILE_BYTES),
    ]
}

/// Every module file under `src/search`, repository-relative and forward-slashed.
fn modules_in_tree() -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("reading a source directory") {
            let path = entry.expect("reading a directory entry").path();
            if path.is_dir() {
                walk(&path, root, out);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                out.push(
                    path.strip_prefix(root)
                        .expect("a path under the manifest")
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    walk(&root.join("src/search"), root, &mut out);
    out.sort();
    out
}

#[test]
fn the_documented_numbers_are_the_ones_in_the_code() {
    let mut documented = gated("numbers");
    let mut actual = numbers_from_code();
    documented.sort();
    actual.sort();
    // Equal, not merely a superset: a documented number the code no longer has
    // is as misleading as a code number the document lacks.
    assert_eq!(
        actual, documented,
        "docs/mental-model.md must state exactly these, one per line"
    );
}

#[test]
fn the_module_map_covers_the_tree_exactly() {
    let paths = |lines: &[String]| -> BTreeSet<String> {
        lines
            .iter()
            .map(|line| line.split(' ').next().unwrap_or("").to_owned())
            .collect()
    };
    let documented = paths(&gated("modules"));
    let actual: BTreeSet<String> = modules_in_tree().into_iter().collect();
    let missing: Vec<&String> = actual.difference(&documented).collect();
    let stale: Vec<&String> = documented.difference(&actual).collect();
    assert!(
        missing.is_empty(),
        "docs/mental-model.md does not describe: {missing:?}"
    );
    assert!(
        stale.is_empty(),
        "docs/mental-model.md describes modules that do not exist: {stale:?}"
    );
}

#[test]
fn the_documented_multipliers_are_the_ones_the_ranking_applies() {
    fn source(content: &str) -> Chunk {
        Chunk {
            content: content.into(),
            file_path: "src/search/index/mod.rs".into(),
            source_type: SourceType::Code,
            start_line: 1,
            end_line: 2,
            language: Some("rs".into()),
            is_test: false,
        }
    }

    // A declaration of the queried identifier: exported, then private.
    assert_eq!(
        boosting::definition_multiplier("load_messages", &source("pub fn load_messages() {}\n")),
        3.0
    );
    assert_eq!(
        boosting::definition_multiplier("load_messages", &source("fn load_messages() {}\n")),
        2.0
    );

    // A question whose two topic terms both appear in the declaration's name.
    let named = source("fn load_messages(path: &str) {}\n");
    let boost = boosting::name_match_multiplier("how do messages load", &named);
    assert!(
        (boost - 1.25).abs() < 1e-6,
        "two of two topic terms match, so the boost is 1 + 0.25: {boost}"
    );

    // A test path, and a documentation file asked about in prose.
    assert_eq!(penalties::noise_multiplier(&source(""), true, true), 1.0);
    let path = |path: &str| Chunk {
        file_path: path.into(),
        ..source("")
    };
    assert_eq!(
        penalties::noise_multiplier(&path("tests/index.rs"), true, true),
        0.3
    );
    assert_eq!(
        penalties::noise_multiplier(&path("README.md"), true, true),
        0.5
    );

    // And the document states them, so a reader meets the same numbers.
    for stated in ["3.0", "2.0", "1 + 0.25", "0.3", "×0.5"] {
        assert!(
            DOC.contains(stated),
            "docs/mental-model.md must state the multiplier {stated:?}"
        );
    }
}

/// Every extension the chunker parses, and the language name the document uses.
/// One list, so the two gates below cannot drift from each other.
const GRAMMARS: [(&str, &str); 10] = [
    ("rs", "Rust"),
    ("py", "Python"),
    ("js", "JavaScript"),
    ("mjs", "JavaScript"),
    ("cjs", "JavaScript"),
    ("jsx", "JavaScript"),
    ("ts", "TypeScript"),
    ("tsx", "TypeScript"),
    ("go", "Go"),
    ("swift", "Swift"),
];

#[test]
fn every_grammar_the_chunker_has_is_one_the_document_names() {
    // Adding a grammar means adding it here *and* to the document, which is the
    // point: a language the chunker supports but the page denies is a bug the
    // reader cannot see.
    for (extension, name) in GRAMMARS {
        assert!(
            chunking::tree_sitter::language(extension).is_some(),
            "{extension} should have a grammar"
        );
        assert!(
            DOC.contains(name),
            "docs/mental-model.md must name the {name} grammar"
        );
    }
}

/// A language the chunker parses must be a language the declaration boosts
/// recognise, or symbol lookups in it rank worse for no stated reason.
///
/// `boosting::is_source_file` is deliberately *wider* than the grammar table —
/// a Ruby or Elisp declaration is found by splitting words, needing no
/// tree-sitter boundaries — so only this direction is an invariant.
#[test]
fn every_grammar_the_chunker_has_is_boostable() {
    for (extension, _) in GRAMMARS {
        assert!(
            boosting::is_source_file(&format!("src/example.{extension}"), SourceType::Code),
            "{extension} is chunked but a declaration in it is never boosted:              add it to boosting::is_source_file"
        );
    }
}

#[test]
fn the_document_names_its_own_gate() {
    assert!(
        DOC.contains("tests/mental_model.rs"),
        "the document must say what verifies it, or the next editor will not know"
    );
}
