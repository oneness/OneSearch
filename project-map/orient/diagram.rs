//! Turn the resolved call graph into the ASCII flow document.

use super::analyze::{build_graph, longest_path, Symbol};
use anyhow::{bail, Result};
use std::collections::BTreeMap;
use std::path::Path;

/// One boxed stage: a rule, one row per line, a rule.
fn boxed(rows: &[String]) -> String {
    let width = rows
        .iter()
        .map(|row| row.chars().count())
        .max()
        .unwrap_or(0)
        .max(66);
    let rule = format!("+{}+\n", "-".repeat(width + 2));
    let mut out = String::new();
    out.push_str(&rule);
    for row in rows {
        out.push_str(&format!(
            "| {}{} |\n",
            row,
            " ".repeat(width - row.chars().count())
        ));
    }
    out.push_str(&rule);
    out
}

/// Build the Markdown document. Identical checkouts produce identical bytes.
pub(crate) fn render(root: &Path) -> Result<String> {
    let (symbols, graph) = build_graph(root)?;
    if symbols.is_empty() {
        bail!(
            "no source files with a linked grammar under {}",
            root.display()
        );
    }
    let by_key: BTreeMap<String, &Symbol> = symbols
        .iter()
        .map(|symbol| (symbol.key(), symbol))
        .collect();
    let path = longest_path(&graph);
    if path.is_empty() {
        bail!("no internal call chain found; nothing to draw as a flow");
    }

    let mut out = String::new();
    out.push_str("# flow — mental model\n\n");
    out.push_str(
        "Printed by `onesearch orient` from source. Redirect to a file to keep a copy.\n\n",
    );
    out.push_str("## The flow\n\n");
    for (position, key) in path.iter().enumerate() {
        // `by_key` is indexed by `path:line`, so a duplicate declaration on one
        // line would collapse; the first sorted symbol is the stable fallback.
        let symbol = by_key.get(key).copied().unwrap_or_else(|| &symbols[0]);
        let role = if position == 0 && path.len() == 1 {
            "STEP"
        } else if position == 0 {
            "SOURCE"
        } else if position + 1 == path.len() {
            "SINK"
        } else {
            "FLOW"
        };
        if position > 0 {
            out.push_str("                                   |\n");
            out.push_str("                                   v\n");
        }
        let rows = vec![
            format!("{:02} · {role} · {}", position + 1, symbol.name),
            format!("{}:{}", symbol.path, symbol.line),
        ];
        out.push_str(&boxed(&rows));
        out.push('\n');
    }
    Ok(out)
}
