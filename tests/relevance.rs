use onesearch::search::{chunking, ranking::boosting};

// Representative declarations and references for a synthetic Rust project.
// This fixture tests ranking logic without fetching the embedding model or
// requiring a checkout on disk.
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

// A Go `const` block gives its members no keyword on their own line. The name
// has to come from the parse tree, and capitalization is Go's export marker.
const GO_CONST: &str = "package diagnostics\n\nconst (\n\tCategoryWarning Category = iota\n\tCategoryError\n\tCategorySuggestion\n\tCategoryMessage\n)\n";
const GO_USE: &str =
    "package diagnostics\n\nfunc name() string {\n\treturn category(CategoryMessage)\n}\n";

#[test]
fn a_grouped_go_const_declaration_is_boosted() {
    let chunks = chunking::chunk(GO_CONST, "diagnostics.go").unwrap();
    let declared = chunks
        .iter()
        .find(|chunk| {
            chunk
                .declarations
                .iter()
                .any(|item| item.name == "CategoryMessage")
        })
        .expect("the bare const member is a declaration");
    assert_eq!(
        boosting::definition_multiplier("CategoryMessage", declared),
        3.0
    );

    let uses = chunking::chunk(GO_USE, "use.go").unwrap();
    assert!(uses
        .iter()
        .all(|chunk| boosting::definition_multiplier("CategoryMessage", chunk) == 1.0));
}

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
