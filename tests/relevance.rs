use onesearch::search::{chunking, index::SearchIndex, ranking::boosting, types::SourceType};
use std::path::Path;

// Representative OneLoop declarations and references. This fixture tests
// ranking logic without fetching the embedding model or requiring OneLoop.
const TOOLS: &str = "pub trait Tool: Send + Sync {\n    fn name(&self) -> &'static str;\n}\n\n#[derive(Clone)]\npub struct ToolRegistry {\n    tools: Vec<Arc<dyn Tool>>,\n}\n\nimpl ToolRegistry {\n    pub fn with_builtin_tools(cwd: &Path) -> Result<Self> {\n        Ok(Self { tools: vec![] })\n    }\n}\n";
const AGENT: &str = "pub struct Agent {\n    tool_registry: ToolRegistry,\n}\n\nimpl Agent {\n    pub fn new(tool_registry: ToolRegistry) -> Self {\n        Self { tool_registry }\n    }\n}\n";

#[test]
fn declaration_is_not_confused_with_reference() {
    let declarations = chunking::chunk(TOOLS, "src/tools.rs").unwrap();
    let references = chunking::chunk(AGENT, "src/agent.rs").unwrap();
    let declaration = declarations
        .iter()
        .find(|c| c.content.contains("pub struct ToolRegistry"))
        .unwrap();
    assert_eq!(
        boosting::definition_multiplier("ToolRegistry", declaration),
        3.0
    );
    assert!(references
        .iter()
        .all(|c| boosting::definition_multiplier("ToolRegistry", c) == 1.0));
    assert!(declarations
        .iter()
        .all(|c| boosting::definition_multiplier("Agent", c) == 1.0));
}

// Emacs Lisp names are `k/kebab-case`, so a declaration boost must recognise
// `(defmacro ...)`/`(defun ...)` (parenthesised) and treat both `/` and `-` as
// identifier characters — otherwise `k/read-lines` truncates to `k` or `k/read`
// and never equals the query.
const ELISP: &str = "(defmacro k/message (format-str &optional no-echo-p &rest body)\n  \"doc\"\n  `(progn (message ,format-str ,@body)))\n\n(defun k/read-lines (file-path)\n  \"doc\"\n  (append (list file-path) nil))\n";
const ELISP_CALLS: &str = "(defun k/other ()\n  (k/read-lines \"x\"))\n";

#[test]
fn elisp_declarations_are_boosted() {
    let chunks = chunking::chunk(ELISP, ".emacs.d/util.el").unwrap();
    assert!(chunks
        .iter()
        .any(|c| boosting::definition_multiplier("k/message", c) == 2.0));
    assert!(chunks
        .iter()
        .any(|c| boosting::definition_multiplier("k/read-lines", c) == 2.0));

    // A file that only *calls* the name is not a declaration of it.
    let calls = chunking::chunk(ELISP_CALLS, ".emacs.d/other.el").unwrap();
    assert!(calls
        .iter()
        .all(|c| boosting::definition_multiplier("k/read-lines", c) == 1.0));
}

// Hand-reviewed OneLoop queries; exact ranking is asserted only where the
// target is unambiguous. NL queries allow a top-three match.
const CASES: &[(&str, &str, usize)] = &[
    ("ToolRegistry", "src/tools.rs", 1),
    ("Agent", "src/agent.rs", 1),
    ("where are builtin tools registered", "src/tools.rs", 3),
    (
        "where does the agent store tool registry",
        "src/agent.rs",
        3,
    ),
    ("how are sessions loaded", "src/agent/session.rs", 3),
];

// End-to-end checks against the real checkout are opt-in because they require
// a downloaded Model2Vec model and the neighbouring repository.
#[test]
fn live_repo_relevance() {
    let Ok(root) = std::env::var("TEST_REPO") else {
        return;
    };
    let root = Path::new(&root);
    let mut index = SearchIndex::new();
    onesearch::search::index::code::index(root, &mut index).unwrap();
    onesearch::search::index::session::index(&root.join(".oneloop/sessions"), &mut index).unwrap();
    for &(query, expected_path, within) in CASES {
        let hits = index.search(query, 5, Some(SourceType::Code)).unwrap();
        assert!(
            hits.iter()
                .take(within)
                .any(|h| h.chunk.file_path == expected_path),
            "query {query}: expected {expected_path} in top {within}, got {:?}",
            hits.iter().map(|h| &h.chunk.file_path).collect::<Vec<_>>()
        );
    }
    let session_hits = index
        .search("ToolRegistry", 5, Some(SourceType::Session))
        .unwrap();
    assert!(!session_hits.is_empty());
    assert!(session_hits
        .iter()
        .all(|h| h.chunk.source_type == SourceType::Session));
}
