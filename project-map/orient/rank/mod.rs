//! Graph views: where to start, which files carry the flow, and a short path.
//!
//! Importance is ranked on a file-level graph, as in Aider's repo map: symbol
//! names alone are too ambiguous to call a hub. Flows are dominant traversal
//! paths in the call graph, never a search over every simple path. Every view
//! is bounded, deterministic and biased toward non-test source.

use super::analyze::{Resolution, Symbol};
use super::concepts::Concept;
use super::layers::LayerView;
use super::runtime::Surface;
use super::workspace::WorkspaceView;

mod components;
mod entry;
mod flows;
mod hubs;
mod overview;

pub(crate) use components::components;
pub(crate) use entry::{command_name, is_noise_path, is_peripheral_path};
pub(crate) use flows::named_flows;
pub(crate) use hubs::{file_graph, important_files, role_of, top_two};
pub(crate) use overview::overview;

#[cfg(test)]
mod tests;

pub(crate) struct FileHub {
    pub(crate) path: String,
    pub(crate) role: &'static str,
    pub(crate) score: f64,
    pub(crate) symbols: Vec<String>,
}

pub(crate) struct Component {
    pub(crate) directory: String,
    pub(crate) role: &'static str,
    pub(crate) hub: Option<String>,
    pub(crate) files: Vec<String>,
    pub(crate) symbols: usize,
    pub(crate) top: Vec<String>,
}

pub(crate) struct FlowStep {
    pub(crate) key: String,
    pub(crate) resolution: Option<Resolution>,
}

pub(crate) struct NamedFlow {
    pub(crate) name: String,
    pub(crate) kind: &'static str,
    pub(crate) steps: Vec<FlowStep>,
}

pub(crate) struct Overview {
    pub(crate) file_count: usize,
    pub(crate) directories: usize,
    pub(crate) symbols: usize,
    pub(crate) calls: usize,
    pub(crate) entry_points: Vec<Symbol>,
    pub(crate) important_files: Vec<FileHub>,
    pub(crate) components: Vec<Component>,
    pub(crate) flows: Vec<NamedFlow>,
    pub(crate) surfaces: Vec<Surface>,
    pub(crate) entrypoints: Vec<crate::orient::entrypoints::Entrypoint>,
    pub(crate) workspace: WorkspaceView,
    pub(crate) concepts: Vec<Concept>,
    pub(crate) layers: LayerView,
    pub(crate) ambiguous: usize,
}

fn path_of(key: &str) -> String {
    key.rsplit_once(':')
        .map_or_else(|| key.to_owned(), |(path, _)| path.to_owned())
}
