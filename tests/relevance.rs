use onesearch::search::{chunking, index::SearchIndex, ranking::boosting, types::SourceType};
use std::path::Path;

// Representative OneLoop declarations and references. This fixture tests
// ranking logic without fetching the embedding model or requiring OneLoop.
const TOOLS: &str = "pub trait Tool: Send + Sync {\n    fn name(&self) -> &'static str;\n}\n\n#[derive(Clone)]\npub struct ToolRegistry {\n    tools: Vec<Arc<dyn Tool>>,\n}\n\nimpl ToolRegistry {\n    pub fn with_builtin_tools(cwd: &Path) -> Result<Self> {\n        Ok(Self { tools: vec![] })\n    }\n}\n";
const AGENT: &str = "pub struct Agent {\n    tool_registry: ToolRegistry,\n}\n\nimpl Agent {\n    pub fn new(tool_registry: ToolRegistry) -> Self {\n        Self { tool_registry }\n    }\n}\n";

#[test]
fn declaration_is_not_confused_with_reference() {
    let declarations = chunking::chunk(TOOLS, "code/src/tools.rs").unwrap();
    let references = chunking::chunk(AGENT, "code/src/agent.rs").unwrap();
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

// Hand-reviewed OneLoop queries; exact ranking is asserted only where the
// target is unambiguous. NL queries allow a top-three match.
const CASES: &[(&str, &str, usize)] = &[
    ("ToolRegistry", "code/src/tools.rs", 1),
    ("Agent", "code/src/agent.rs", 1),
    ("where are builtin tools registered", "code/src/tools.rs", 3),
    (
        "where does the agent store tool registry",
        "code/src/agent.rs",
        3,
    ),
    ("how are sessions loaded", "code/src/agent/session.rs", 3),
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
        .all(|h| h.chunk.file_path.starts_with("session/")));
}
