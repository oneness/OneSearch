//! Build the bounded overview consumed by both renderers.

use super::entry::{entry_limit, is_command, is_entry_surface, is_generic, is_noise_path};
use super::{components, file_graph, important_files, named_flows, path_of, Overview};
use crate::orient::analyze::{CallGraph, Graph, Symbol};
use crate::orient::concepts;
use crate::orient::layers;
use crate::orient::runtime;
use crate::orient::workspace::{self, WorkspaceView};
use std::collections::{BTreeSet, HashMap, HashSet};

pub(crate) fn overview(built: &Graph) -> Overview {
    let symbols = &built.symbols;
    let graph = &built.calls;
    let noisy: HashSet<&str> = symbols
        .iter()
        .map(|symbol| symbol.path.as_str())
        .filter(|path| is_noise_path(path))
        .collect();
    let clean: CallGraph = graph
        .iter()
        .map(|(from, targets)| {
            (
                from.clone(),
                targets
                    .iter()
                    .filter(|target| !is_noise_path(path_of(target).as_str()))
                    .cloned()
                    .collect::<BTreeSet<String>>(),
            )
        })
        .filter(|(from, targets)| !is_noise_path(path_of(from).as_str()) && !targets.is_empty())
        .collect();
    let visible: Vec<&Symbol> = symbols
        .iter()
        .filter(|symbol| !noisy.contains(symbol.path.as_str()))
        .collect();
    let surfaces = runtime::detect(built);
    let entrypoints = crate::orient::entrypoints::detect(built);
    let mut surface_keys: BTreeSet<String> = entrypoints
        .iter()
        .filter_map(|entry| entry.symbol.clone())
        .collect();
    surface_keys.extend(surfaces.iter().flat_map(|surface| {
        surface
            .root
            .iter()
            .chain(
                surface
                    .endpoints
                    .iter()
                    .filter_map(|endpoint| endpoint.handler.as_ref()),
            )
            .cloned()
    }));
    let mut commands: Vec<&Symbol> = visible
        .iter()
        .copied()
        .filter(|symbol| is_command(symbol))
        .collect();
    commands.sort_by_key(|symbol| symbol.key());
    surface_keys.extend(commands.iter().map(|symbol| symbol.key()));
    let has_surface = !surface_keys.is_empty() || !commands.is_empty();

    let degree: HashMap<&str, usize> = clean
        .iter()
        .map(|(key, targets)| (key.as_str(), targets.len()))
        .collect();
    let mut incoming: HashSet<&str> = HashSet::new();
    for targets in clean.values() {
        incoming.extend(targets.iter().map(String::as_str));
    }
    let mut entry_points: Vec<&Symbol> = visible
        .iter()
        .copied()
        .filter(|symbol| !symbol.is_test)
        .filter(|symbol| !is_generic(&symbol.name))
        .filter(|symbol| !incoming.contains(symbol.key().as_str()))
        .collect();
    if has_surface {
        entry_points
            .retain(|symbol| is_entry_surface(symbol) || surface_keys.contains(&symbol.key()));
    }
    entry_points.sort_by(|a, b| {
        is_entry_surface(b)
            .cmp(&is_entry_surface(a))
            .then_with(|| b.is_public.cmp(&a.is_public))
            .then_with(|| {
                degree
                    .get(b.key().as_str())
                    .copied()
                    .unwrap_or(0)
                    .cmp(&degree.get(a.key().as_str()).copied().unwrap_or(0))
            })
            .then_with(|| a.key().cmp(&b.key()))
    });
    entry_points.truncate(entry_limit());

    let seeds: BTreeSet<String> = entry_points
        .iter()
        .take(3)
        .map(|symbol| path_of(&symbol.key()))
        .collect();
    let (file_nodes, file_edges) = file_graph(&clean);
    let important_files =
        important_files(&visible, &file_nodes, &file_edges, &seeds, &degree, &noisy);
    let subsystems = components(&visible, &file_nodes, &file_edges, &degree, &noisy);
    let flows = named_flows(
        built,
        &clean,
        &commands,
        &entry_points
            .iter()
            .map(|s| (*s).clone())
            .collect::<Vec<_>>(),
        &surfaces,
        &entrypoints,
    );

    let workspace = workspace::view(&built.root).unwrap_or(WorkspaceView {
        members: Vec::new(),
        total_members: 0,
        edges: Vec::new(),
    });
    let concept_list = concepts::view(built);

    let directories = visible
        .iter()
        .filter_map(|symbol| symbol.path.rsplit_once('/'))
        .map(|(parent, _)| parent)
        .collect::<BTreeSet<_>>()
        .len();

    Overview {
        file_count: file_nodes.len(),
        directories,
        symbols: visible.len(),
        calls: clean.values().map(BTreeSet::len).sum(),
        entry_points: entry_points.into_iter().cloned().collect(),
        important_files,
        components: subsystems,
        flows,
        surfaces,
        entrypoints,
        workspace,
        concepts: concept_list,
        layers: layers::view(graph),
        ambiguous: built.ambiguous,
    }
}
