//! Gate the ranking and chunking invariants behind `docs/mental-model.md`.
//!
//! The page's map and numbers live in the project map (`./project-map/generate`)
//! and its citations are checked by `./project-map/generate --check`. What
//! neither can see is behaviour — the score multipliers the page states and the
//! grammar coverage it promises — so that is re-derived here.
//!
//! When one of these fails the fix is usually the constant or the page. If it is
//! the test, the test is what says why.

use onesearch::search::{
    chunking, languages,
    ranking::{boosting, penalties},
    types::{Chunk, SourceType},
};

#[test]
fn the_multipliers_are_the_ones_the_ranking_applies() {
    fn source(content: &str) -> Chunk {
        let empty = || Chunk {
            content: String::new(),
            file_path: String::new(),
            source_type: SourceType::Code,
            start_line: 1,
            end_line: 1,
            language: None,
            is_test: false,
            declarations: Vec::new(),
        };
        chunking::chunk(content, "src/search/index/mod.rs")
            .unwrap()
            .into_iter()
            .next()
            .unwrap_or_else(empty)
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
}

/// Every extension the chunker parses, and the language name it reports. One
/// list, so the two gates below cannot drift from each other.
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
fn every_grammar_the_chunker_claims_is_present() {
    for (extension, name) in GRAMMARS {
        assert!(
            chunking::tree_sitter::language(extension).is_some(),
            "{extension} should have a {name} grammar"
        );
    }
    // The list is hand-typed so it can catch a grammar the code forgot to
    // claim. Comparing it in both directions also catches the opposite: a new
    // grammar in `languages` that this gate never learned about.
    let mut listed: Vec<_> = GRAMMARS.iter().map(|(extension, _)| *extension).collect();
    listed.sort_unstable();
    assert_eq!(listed, languages::grammar_extensions());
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

/// Declaration names come from grammar node kinds, so a kind that no linked
/// grammar knows about is dead configuration. This checks the other direction
/// too: a grammar upgrade that renames a kind fails here, not silently at query
/// time.
#[test]
fn every_declaration_node_kind_exists_in_a_grammar() {
    let mut found = std::collections::BTreeSet::new();
    for (extension, _) in GRAMMARS {
        let language = chunking::tree_sitter::language(extension).expect("grammar");
        for kind in languages::DECLARATION_NODE_KINDS {
            if language.id_for_node_kind(kind, true) != 0 {
                found.insert(*kind);
            }
        }
    }
    assert_eq!(
        found.len(),
        languages::DECLARATION_NODE_KINDS.len(),
        "unknown kinds: {:?}",
        languages::DECLARATION_NODE_KINDS
            .iter()
            .copied()
            .filter(|kind| !found.contains(*kind))
            .collect::<Vec<_>>()
    );
}
