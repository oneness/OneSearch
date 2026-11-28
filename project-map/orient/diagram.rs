//! Turn the resolved call graph into a bounded ASCII overview.

use super::analyze::{build_graph, Symbol};
use super::rank::overview;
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
    let view = overview(&symbols, &graph);
    let by_key: BTreeMap<String, &Symbol> = symbols
        .iter()
        .map(|symbol| (symbol.key(), symbol))
        .collect();

    let mut out = String::new();
    out.push_str("# flow — mental model\n\n");
    out.push_str(
        "Printed by `onesearch orient` from source. Redirect to a file to keep a copy.\n\n",
    );
    out.push_str(
        "Structural facts are cached in `.onesearch/orient`; only changed files are reparsed.\n\n",
    );
    out.push_str("## Shape\n\n");
    out.push_str(&format!(
        "{} files · {} symbols · {} calls · {} directories\n\n",
        view.file_count, view.symbols, view.calls, view.directories
    ));

    if !view.entry_points.is_empty() {
        out.push_str("## Start here\n\n");
        for (position, symbol) in view.entry_points.iter().enumerate() {
            out.push_str(&format!(
                "{:02}  {}  {}\n",
                position + 1,
                symbol.key(),
                symbol.name
            ));
        }
        out.push('\n');
    }

    if !view.important_files.is_empty() {
        out.push_str("## Important files\n\n");
        for (position, file) in view.important_files.iter().enumerate() {
            out.push_str(&format!(
                "{:02}  {}  {:.4}  {}\n",
                position + 1,
                file.path,
                file.score,
                file.symbols.join(", ")
            ));
        }
        out.push('\n');
    }

    if !view.components.is_empty() {
        out.push_str("## Components\n\n");
        for component in &view.components {
            out.push_str(&format!(
                "- {} — {} symbols — {}\n",
                component.directory,
                component.symbols,
                component.top.join(", ")
            ));
        }
        out.push('\n');
    }

    out.push_str("## Example flow\n\n");
    if view.flow.is_empty() {
        out.push_str("No internal call chain found.\n");
    }
    for (position, key) in view.flow.iter().enumerate() {
        let symbol = by_key.get(key.as_str()).copied();
        let role = if position == 0 && view.flow.len() == 1 {
            "STEP"
        } else if position == 0 {
            "SOURCE"
        } else if position + 1 == view.flow.len() {
            "SINK"
        } else {
            "FLOW"
        };
        if position > 0 {
            out.push_str("                                   |\n");
            out.push_str("                                   v\n");
        }
        let rows = vec![
            format!(
                "{:02} · {role} · {}",
                position + 1,
                symbol.map_or(key.as_str(), |s| s.name.as_str()),
            ),
            symbol.map_or_else(|| key.clone(), Symbol::key),
        ];
        out.push_str(&boxed(&rows));
        out.push('\n');
    }
    Ok(out)
}
