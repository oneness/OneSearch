//! Subsystems recovered by modularity and ACDC-style role patterns.

use super::{role_of, top_two, Component};
use crate::orient::analyze::Symbol;
use crate::orient::communities;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const COMPONENT_LIMIT: usize = 8;

/// The longest directory shared by every file in a subsystem, or `.` when
/// the group spans unrelated roots.
fn common_directory(paths: &BTreeSet<&str>) -> String {
    let mut common: Option<Vec<String>> = None;
    for path in paths {
        let mut parts: Vec<String> = path
            .split('/')
            .take(path.split('/').count().saturating_sub(1))
            .map(str::to_owned)
            .collect();
        common = Some(match common {
            None => parts,
            Some(previous) => {
                parts.truncate(previous.len().min(parts.len()));
                let shared = parts
                    .iter()
                    .zip(previous.iter())
                    .take_while(|(a, b)| a == b)
                    .count();
                parts.truncate(shared);
                parts
            }
        });
    }
    common
        .filter(|parts| !parts.is_empty())
        .map(|parts| parts.join("/"))
        .unwrap_or_else(|| ".".to_owned())
}

pub(crate) fn components(
    visible: &[&Symbol],
    file_nodes: &[String],
    file_edges: &BTreeMap<String, BTreeSet<String>>,
    degree: &HashMap<&str, usize>,
    noisy: &HashSet<&str>,
) -> Vec<Component> {
    let mut file_out: BTreeMap<&str, usize> = BTreeMap::new();
    let mut file_in: BTreeMap<&str, usize> = BTreeMap::new();
    for (from, targets) in file_edges {
        file_out.insert(from, targets.len());
        for to in targets {
            *file_in.entry(to.as_str()).or_default() += 1;
        }
    }
    // ACDC's orphan adoption: a file with no dependencies is filed by its
    // directory rather than becoming a subsystem of its own.
    let mut adopted: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut found: Vec<Component> = Vec::new();
    let stem = |path: &str| -> String {
        path.rsplit('/')
            .next()
            .and_then(|file| file.rsplit_once('.'))
            .map_or_else(|| path.to_owned(), |(name, _)| name.to_owned())
    };
    for group in communities::partition(file_nodes, file_edges) {
        if group.len() == 1 {
            let only = group.iter().next().map(String::as_str).unwrap_or("");
            if !file_out.contains_key(only) && !file_in.contains_key(only) {
                let dir = only
                    .rsplit_once('/')
                    .map_or_else(|| ".".to_owned(), |(parent, _)| parent.to_owned());
                adopted.entry(dir).or_default().extend(group);
                continue;
            }
        }
        let refs: BTreeSet<&str> = group.iter().map(String::as_str).collect();
        let dispatcher = super::hubs::hub(&group, &file_out);
        let dominator = super::hubs::hub(&group, &file_in);
        let directory = common_directory(&refs);
        let (role, hub) = if let Some(dispatcher) = dispatcher {
            ("DISPATCHER", Some(stem(&dispatcher)))
        } else if let Some(dominator) = dominator {
            ("DOMINATOR", Some(stem(&dominator)))
        } else {
            (role_of(&directory), None)
        };
        let members: Vec<&Symbol> = visible
            .iter()
            .copied()
            .filter(|symbol| refs.contains(symbol.path.as_str()))
            .collect();
        found.push(Component {
            role,
            directory,
            hub,
            files: group.iter().cloned().collect(),
            symbols: members.len(),
            top: top_two(&members, degree, noisy),
        });
    }
    for (dir, group) in adopted {
        let refs: BTreeSet<&str> = group.iter().map(String::as_str).collect();
        let members: Vec<&Symbol> = visible
            .iter()
            .copied()
            .filter(|symbol| refs.contains(symbol.path.as_str()))
            .collect();
        found.push(Component {
            role: role_of(&dir),
            directory: dir,
            hub: None,
            files: group.iter().cloned().collect(),
            symbols: members.len(),
            top: top_two(&members, degree, noisy),
        });
    }
    found.sort_by(|a, b| {
        b.symbols
            .cmp(&a.symbols)
            .then_with(|| a.directory.cmp(&b.directory))
    });
    found.truncate(COMPONENT_LIMIT);
    found
}
