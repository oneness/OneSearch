//! The project map data model and its settings.

use anyhow::{Context, Result};
use std::fs;
use std::path::Path;

pub(crate) const ROOT: &str = env!("CARGO_MANIFEST_DIR");
pub(crate) const CONFIG: &str = "project-map/config.json";

pub(crate) struct Settings {
    pub(crate) roots: Vec<String>,
    pub(crate) entry_points: Vec<String>,
    pub(crate) artifact: String,
    pub(crate) doc: String,
}

pub(crate) struct Module {
    pub(crate) id: String,
    pub(crate) path: String,
    pub(crate) purpose: String,
    pub(crate) source: String,
}

pub(crate) struct Fact {
    pub(crate) id: String,
    pub(crate) value: String,
    pub(crate) source: String,
}

/// One scan's output: modules, their edges, the named facts, and the settings
/// they were read under.
pub(crate) struct Map {
    pub(crate) modules: Vec<Module>,
    pub(crate) edges: Vec<serde_json::Value>,
    pub(crate) facts: Vec<Fact>,
    pub(crate) settings: Settings,
}

pub(crate) fn read_settings() -> Result<Settings> {
    let path = Path::new(ROOT).join(CONFIG);
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    let strings = |key: &str| -> Result<Vec<String>> {
        value
            .get(key)
            .and_then(|v| v.as_array())
            .with_context(|| format!("{CONFIG}: '{key}' must be an array of strings"))?
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .with_context(|| format!("{CONFIG}: '{key}' must be an array of strings"))
            })
            .collect()
    };
    let string = |key: &str| -> Result<String> {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .with_context(|| format!("{CONFIG}: '{key}' must be a string"))
    };
    Ok(Settings {
        roots: strings("roots")?,
        entry_points: strings("entry_points")?,
        artifact: string("artifact")?,
        doc: string("doc")?,
    })
}
