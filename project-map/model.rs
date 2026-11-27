//! The project map data model and its settings.

use anyhow::Result;

pub(crate) const ROOT: &str = env!("CARGO_MANIFEST_DIR");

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

/// The tool's built-in scan and output paths. No config file is required;
/// these are the only values, and the map is otherwise read from the code.
pub(crate) fn read_settings() -> Result<Settings> {
    let strings = |default: &[&str]| -> Vec<String> {
        default.iter().map(|value| (*value).to_owned()).collect()
    };
    Ok(Settings {
        roots: strings(&["src"]),
        entry_points: strings(&["src/main.rs"]),
        artifact: ".oneloop/project-map.json".to_owned(),
        doc: "docs/mental-model.md".to_owned(),
    })
}
