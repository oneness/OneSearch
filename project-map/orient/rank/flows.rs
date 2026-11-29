//! Named flows from CLI commands, server boots, endpoints and clients.

use super::{command_name, FlowStep, NamedFlow};
use crate::orient::analyze::{CallGraph, Graph, Symbol};
use crate::orient::entrypoints::Entrypoint;
use crate::orient::flow::dominant_flows;
use crate::orient::runtime::{Surface, SurfaceKind};

pub(crate) fn named_flows(
    built: &Graph,
    clean: &CallGraph,
    commands: &[&Symbol],
    entry_points: &[Symbol],
    surfaces: &[Surface],
    entrypoints: &[Entrypoint],
) -> Vec<NamedFlow> {
    let mut commands: Vec<&Symbol> = commands.to_vec();
    if commands.is_empty() && surfaces.iter().all(|surface| surface.endpoints.is_empty()) {
        commands = entry_points.iter().take(3).collect();
    }
    let mut flows: Vec<NamedFlow> = Vec::new();
    let mut push_flow = |name: String, kind: &'static str, root: String| {
        let Some(path) = dominant_flows(clean, &[root]).into_iter().next() else {
            return;
        };
        if flows.iter().any(|named| {
            named
                .steps
                .iter()
                .map(|step| step.key.as_str())
                .eq(path.iter().map(String::as_str))
        }) {
            return;
        }
        let steps = path
            .iter()
            .enumerate()
            .map(|(at, key)| FlowStep {
                key: key.clone(),
                resolution: at.checked_sub(1).and_then(|previous| {
                    built
                        .provenance
                        .get(&path[previous])
                        .and_then(|edges| edges.get(key))
                        .copied()
                }),
            })
            .collect();
        flows.push(NamedFlow { name, kind, steps });
    };

    for entry in entrypoints.iter().take(3) {
        if let Some(root) = &entry.symbol {
            push_flow(entry.name.clone(), entry.kind.label(), root.clone());
        }
    }

    for command in commands.into_iter().take(3) {
        push_flow(command_name(&command.name), "cli", command.key());
    }

    for surface in surfaces {
        match surface.kind {
            SurfaceKind::Server => {
                if let Some(root) = &surface.root {
                    push_flow("server start".to_owned(), "server", root.clone());
                }
                for endpoint in surface.endpoints.iter().take(3) {
                    if let Some(handler) = &endpoint.handler {
                        push_flow(
                            format!("{} {}", endpoint.method, endpoint.path),
                            "endpoint",
                            handler.clone(),
                        );
                    }
                }
            }
            SurfaceKind::Endpoint => {
                for endpoint in surface.endpoints.iter().take(3) {
                    if let Some(handler) = &endpoint.handler {
                        push_flow(
                            format!("{} {}", endpoint.method, endpoint.path),
                            "endpoint",
                            handler.clone(),
                        );
                    }
                }
            }
            SurfaceKind::Client => {
                if let Some(root) = &surface.root {
                    push_flow("client requests".to_owned(), "client", root.clone());
                }
            }
        }
    }
    flows
}
