//! The JSON artifact written by the project-map tool.

use crate::model::{Fact, Module, Settings};

pub(crate) fn artifact_json(
    modules: &[Module],
    edges: &[serde_json::Value],
    facts: &[Fact],
    settings: &Settings,
) -> String {
    let modules: Vec<serde_json::Value> = modules
        .iter()
        .map(|module| {
            serde_json::json!({
                "id": module.id,
                "path": module.path,
                "purpose": module.purpose,
                "lines": module.source.lines().count(),
            })
        })
        .collect();
    let facts: Vec<serde_json::Value> = facts
        .iter()
        .map(|fact| serde_json::json!({"id": fact.id, "value": fact.value, "source": fact.source}))
        .collect();
    let artifact = serde_json::json!({
        "schema": "project-map/v1",
        "entry_points": settings.entry_points,
        "modules": modules,
        "edges": edges,
        "facts": facts,
    });
    let mut text = serde_json::to_string_pretty(&artifact).unwrap_or_default();
    text.push('\n');
    text
}
