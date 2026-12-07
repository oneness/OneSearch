//! Turn resolved structural facts into bounded orientation output.

use super::analyze::build_graph;
use super::purpose;
use super::rank::is_peripheral_path;
use super::rank::overview;
use anyhow::{bail, Result};
use serde_json::json;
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

/// `--agent` keeps every section but trades the ASCII flow boxes for cited
/// one-line paths, which are cheaper for a model to read.
pub(crate) fn render_with(root: &Path, agent: bool) -> Result<String> {
    let document = render_full(root, agent)?;
    if agent {
        return Ok(agent_view(&document));
    }
    Ok(document)
}

/// A reader of `--agent` wants a map, not an inventory. Keep the sections that
/// answer "how does this work" and "where do I start", in that order, and drop
/// the structural catalogues: on a monorepo they are mostly demo apps and
/// generated concept links, and they push the real flow to the bottom.
fn agent_view(document: &str) -> String {
    const KEEP: &[(&str, usize)] = &[
        ("## Purpose", 5),
        ("## Core flow", 5),
        ("## Start here", 8),
        ("## Landmarks", 8),
        ("## Subsystems", 6),
        ("## Shape", 3),
    ];
    let mut split = document.splitn(2, "\n## ");
    let preamble = split.next().unwrap_or("").to_owned();
    // The first split consumes the first heading; put it back before splitting
    // the remainder, or the first section is silently dropped.
    let rest = split
        .next()
        .map(|rest| format!("## {rest}"))
        .unwrap_or_default();
    // Index once by heading. A linear `find` per heading consumes the iterator
    // when a section is absent (the small fixture has no Purpose), silently
    // dropping every section after it.
    let mut sections: BTreeMap<String, String> = rest
        .split("\n## ")
        .filter_map(|section| {
            let (heading, body) = section.split_once('\n')?;
            Some((format!("## {heading}"), body.to_owned()))
        })
        .collect();
    let mut collected: Vec<(String, String, usize)> = KEEP
        .iter()
        .filter_map(|(heading, limit)| {
            sections
                .remove(*heading)
                .map(|body| ((*heading).to_owned(), body, *limit))
        })
        .collect();
    let mut out = preamble.trim_end().to_owned();
    out.push_str("\n\n");
    for (heading, body, limit) in &mut collected {
        let lines: Vec<&str> = body
            .lines()
            .filter(|line| {
                !line.trim().is_empty() && !line.split_whitespace().any(is_peripheral_path)
            })
            .collect();
        out.push_str(heading);
        out.push_str("\n\n");
        for line in lines.iter().take(*limit) {
            out.push_str(line);
            out.push('\n');
        }
        if lines.len() > *limit {
            out.push_str(&format!(
                "- {} more in `orient --json`\n",
                lines.len() - *limit
            ));
        }
        out.push('\n');
    }
    out
}

fn render_full(root: &Path, agent: bool) -> Result<String> {
    let built = build_graph(root)?;
    if built.symbols.is_empty() {
        bail!(
            "no source files with a linked grammar under {}",
            root.display()
        );
    }
    let view = overview(&built);
    let by_key: BTreeMap<String, &super::analyze::Symbol> = built
        .symbols
        .iter()
        .map(|symbol| (symbol.key(), symbol))
        .collect();

    let mut out = String::new();
    out.push_str("# orientation — mental model\n\n");
    out.push_str(
        "Printed by `onesearch orient` from source. Every claim cites a file and line.\n\n",
    );
    out.push_str(
        "Calls resolve same-file, then by import, then by a unique global name; ambiguous calls are dropped.\n\n",
    );

    let claims = purpose::brief(root);
    if !claims.is_empty() {
        out.push_str("## Purpose\n\n");
        for claim in &claims {
            out.push_str(&format!("- {} ({})\n", claim.text, claim.source));
        }
        out.push('\n');
    }

    if !view.entrypoints.is_empty() {
        out.push_str("## Entry points\n\n");
        for entry in &view.entrypoints {
            out.push_str(&format!(
                "- {} · {}{} ({}, {:.2})\n",
                entry.kind.label(),
                entry.name,
                entry
                    .symbol
                    .as_ref()
                    .map_or_else(String::new, |key| format!(" · {key}")),
                entry.evidence,
                entry.confidence
            ));
        }
        out.push('\n');
    }

    if !view.workspace.members.is_empty() {
        out.push_str("## Workspace\n\n");
        for member in &view.workspace.members {
            out.push_str(&format!(
                "- {} · {}{} ({})\n",
                member.name,
                member.path,
                member
                    .description
                    .as_ref()
                    .map_or_else(String::new, |text| format!(" — {text}")),
                member.source
            ));
        }
        if view.workspace.total_members > view.workspace.members.len() {
            out.push_str(&format!(
                "- {} more workspace members in --json\n",
                view.workspace.total_members - view.workspace.members.len()
            ));
        }
        for (from, to) in &view.workspace.edges {
            out.push_str(&format!("- {from} → {to}\n"));
        }
        out.push('\n');
    }

    if !view.concepts.is_empty() {
        out.push_str("## Concepts\n\n");
        for concept in &view.concepts {
            let mut sentence = concept.sentence.clone();
            if sentence.chars().count() > 180 {
                sentence = sentence.chars().take(180).collect();
                sentence.push('…');
            }
            out.push_str(&format!("- {} ({})\n", sentence, concept.source));
            if concept.matches.is_empty() {
                let query = concept.sentence.replace('"', "'");
                out.push_str(&format!(
                    "  - no static link — try: os search \"{query}\"\n"
                ));
            }
            for matched in &concept.matches {
                out.push_str(&format!(
                    "  - {} · {} ({:.3}{})\n",
                    matched.name,
                    matched.key,
                    matched.score,
                    matched
                        .via
                        .as_ref()
                        .map_or_else(String::new, |via| format!(", via {via}"))
                ));
            }
        }
        out.push('\n');
    }

    out.push_str("## Shape\n\n");
    out.push_str(&format!(
        "{} files · {} symbols · {} calls · {} directories ({} production, {} test/fixture, {} ambiguous calls dropped)\n\n",
        view.file_count,
        view.symbols,
        view.calls,
        view.directories,
        view.symbols,
        built.symbols.len().saturating_sub(view.symbols),
        view.ambiguous,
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
        out.push_str("## Landmarks\n\n");
        for (position, file) in view.important_files.iter().enumerate() {
            out.push_str(&format!(
                "{:02}  {:<14} {}  {}\n",
                position + 1,
                file.role,
                file.path,
                file.symbols.join(", ")
            ));
        }
        out.push('\n');
    }

    if !view.components.is_empty() {
        out.push_str("## Subsystems\n\n");
        for component in &view.components {
            out.push_str(&format!(
                "- {} · {}{} — {} symbols — {}\n",
                component.role,
                component.directory,
                component
                    .hub
                    .as_ref()
                    .map_or_else(String::new, |hub| format!(" · {hub}")),
                component.symbols,
                component.top.join(", ")
            ));
        }
        out.push('\n');
    }

    if !view.layers.files.is_empty() {
        out.push_str("## Layers\n\n");
        for (layer, files) in &view.layers.files {
            out.push_str(&format!("- {} — {} files\n", layer.label(), files));
        }
        if !view.layers.upward.is_empty() {
            out.push_str("Upward calls: ");
            let examples: Vec<String> = view
                .layers
                .upward
                .iter()
                .map(|(from, to)| format!("{from} → {to}"))
                .collect();
            out.push_str(&examples.join("; "));
            out.push('\n');
        }
        if !view.layers.cycles.is_empty() {
            out.push_str("Cycles: ");
            let examples: Vec<String> = view
                .layers
                .cycles
                .iter()
                .map(|members| members.join(" ↔ "))
                .collect();
            out.push_str(&examples.join("; "));
            out.push('\n');
        }
        out.push('\n');
    }

    if !view.surfaces.is_empty() {
        out.push_str("## Runtime surfaces\n\n");
        for surface in &view.surfaces {
            let shown_name = if surface.name == surface.kind.label() {
                surface
                    .framework
                    .clone()
                    .unwrap_or_else(|| surface.name.clone())
            } else {
                surface.name.clone()
            };
            let suffix = if surface.name == surface.kind.label() {
                String::new()
            } else {
                surface
                    .framework
                    .as_ref()
                    .map_or_else(String::new, |name| format!(" · {name}"))
            };
            out.push_str(&format!(
                "- {} · {}{} ({})\n",
                surface.kind.label(),
                shown_name,
                suffix,
                surface.evidence
            ));
            for endpoint in &surface.endpoints {
                out.push_str(&format!(
                    "  - {} {} — {}{} ({})\n",
                    endpoint.method,
                    endpoint.path,
                    endpoint.handler.as_deref().unwrap_or("no handler found"),
                    endpoint
                        .target
                        .as_ref()
                        .map_or_else(String::new, |target| format!(" → {target}")),
                    endpoint.source
                ));
            }
        }
        out.push('\n');
    }

    out.push_str("## Core flow\n\n");
    if view.flows.is_empty() {
        out.push_str("No internal call chain found.\n\n");
    }
    for flow in &view.flows {
        if agent {
            let steps: Vec<String> = flow
                .steps
                .iter()
                .map(|step| {
                    let name = by_key
                        .get(step.key.as_str())
                        .map_or(step.key.as_str(), |symbol| symbol.name.as_str());
                    match step.resolution {
                        Some(resolution) => {
                            format!("{name} ({}, {})", step.key, resolution.label())
                        }
                        None => format!("{name} ({})", step.key),
                    }
                })
                .collect();
            out.push_str(&format!(
                "- {} · {}: {}\n",
                flow.kind,
                flow.name,
                steps.join(" → ")
            ));
            continue;
        }
        out.push_str(&format!("{} · {}:\n\n", flow.kind, flow.name));
        for (position, step) in flow.steps.iter().enumerate() {
            let symbol = by_key.get(step.key.as_str()).copied();
            let role = if position == 0 && flow.steps.len() == 1 {
                "STEP"
            } else if position == 0 {
                "SOURCE"
            } else if position + 1 == flow.steps.len() {
                "SINK"
            } else {
                "FLOW"
            };
            if position > 0 {
                out.push_str("                                   |\n");
                out.push_str("                                   v\n");
            }
            let mut label = format!(
                "{:02} · {role} · {}",
                position + 1,
                symbol.map_or(step.key.as_str(), |s| s.name.as_str()),
            );
            if let Some(resolution) = step.resolution {
                label.push_str(&format!(" ({})", resolution.label()));
            }
            let rows = vec![
                label,
                symbol.map_or_else(|| step.key.clone(), super::analyze::Symbol::key),
            ];
            out.push_str(&boxed(&rows));
            out.push('\n');
        }
    }
    Ok(out)
}

/// The same facts as `render`, structured for an agent.
pub(crate) fn render_json(root: &Path) -> Result<String> {
    let built = build_graph(root)?;
    if built.symbols.is_empty() {
        bail!(
            "no source files with a linked grammar under {}",
            root.display()
        );
    }
    let view = overview(&built);
    let claims: Vec<_> = purpose::brief(root)
        .iter()
        .map(|claim| json!({ "text": claim.text, "source": claim.source }))
        .collect();
    let entry: Vec<_> = view
        .entry_points
        .iter()
        .map(|symbol| json!({ "symbol": symbol.name, "location": symbol.key() }))
        .collect();
    let landmarks: Vec<_> = view
        .important_files
        .iter()
        .map(|file| {
            json!({
                "role": file.role,
                "path": file.path,
                "score": file.score,
                "symbols": file.symbols,
            })
        })
        .collect();
    let subsystems: Vec<_> = view
        .components
        .iter()
        .map(|component| {
            json!({
                "role": component.role,
                "directory": component.directory,
                "hub": component.hub,
                "files": component.files,
                "symbols": component.symbols,
                "top": component.top,
            })
        })
        .collect();
    let layers: Vec<_> = view
        .layers
        .files
        .iter()
        .map(|(layer, files)| json!({ "layer": layer.label(), "files": files }))
        .collect();
    let flows: Vec<_> = view
        .flows
        .iter()
        .map(|flow| {
            json!({
                "name": flow.name,
                "kind": flow.kind,
                "steps": flow.steps.iter().map(|step| json!({
                    "location": step.key,
                    "resolution": step.resolution.map(super::analyze::Resolution::label),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let workspace: Vec<_> = view
        .workspace
        .members
        .iter()
        .map(|member| {
            json!({
                "name": member.name,
                "path": member.path,
                "description": member.description,
                "source": member.source,
            })
        })
        .collect();
    let concepts: Vec<_> = view
        .concepts
        .iter()
        .map(|concept| {
            json!({
                "sentence": concept.sentence,
                "source": concept.source,
                "suggested_search": concept.matches.is_empty().then(|| format!(
                    "os search \"{}\"",
                    concept.sentence.replace('"', "'")
                )),
                "matches": concept.matches.iter().map(|matched| json!({
                    "name": matched.name,
                    "location": matched.key,
                    "score": matched.score,
                    "via": matched.via,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let runtime: Vec<_> = view
        .surfaces
        .iter()
        .map(|surface| {
            json!({
                "kind": surface.kind.label(),
                "name": surface.name,
                "framework": surface.framework,
                "evidence": surface.evidence,
                "root": surface.root,
                "endpoints": surface.endpoints.iter().map(|endpoint| json!({
                    "method": endpoint.method,
                    "path": endpoint.path,
                    "handler": endpoint.handler,
                    "target": endpoint.target,
                    "source": endpoint.source,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let entrypoints: Vec<_> = view
        .entrypoints
        .iter()
        .map(|entry| {
            json!({
                "kind": entry.kind.label(),
                "name": entry.name,
                "symbol": entry.symbol,
                "path": entry.path,
                "evidence": entry.evidence,
                "confidence": entry.confidence,
            })
        })
        .collect();
    let document = json!({
        "purpose": claims,
        "entrypoints": entrypoints,
        "workspace": {
            "total_members": view.workspace.total_members,
            "members": workspace,
            "edges": view.workspace.edges,
        },
        "concepts": concepts,
        "shape": {
            "files": view.file_count,
            "symbols": view.symbols,
            "calls": view.calls,
            "directories": view.directories,
            "ambiguous_calls_dropped": view.ambiguous,
        },
        "entry_points": entry,
        "landmarks": landmarks,
        "subsystems": subsystems,
        "layers": layers,
        "layer_assignments": view.layers.assignments.iter().map(|(path, layer)| json!({
            "path": path,
            "layer": layer.label(),
        })).collect::<Vec<_>>(),
        "upward_calls": view.layers.upward,
        "cycles": view.layers.cycles,
        "runtime": runtime,
        "core_flow": flows,
    });
    Ok(format!("{}\n", serde_json::to_string_pretty(&document)?))
}
