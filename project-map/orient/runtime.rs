//! Static detection of runtime entry surfaces.
//!
//! This does not start a service or send a request. It reads tracked source
//! for the shapes a runtime uses — server boot calls, route declarations and
//! HTTP client calls — and ties each one to the nearest callable so the
//! orientation can start from a server or an endpoint as well as from a CLI.

use super::analyze::Graph;
use super::rank::is_noise_path;
use super::source::all_files;
use std::collections::BTreeMap;
use std::fs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SurfaceKind {
    Server,
    Endpoint,
    Client,
}

impl SurfaceKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Endpoint => "http",
            Self::Client => "client",
        }
    }
}

#[derive(Clone)]
pub(crate) struct Endpoint {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) handler: Option<String>,
    pub(crate) source: String,
    pub(crate) target: Option<String>,
}

pub(crate) struct Surface {
    pub(crate) kind: SurfaceKind,
    pub(crate) name: String,
    pub(crate) framework: Option<String>,
    pub(crate) root: Option<String>,
    pub(crate) evidence: String,
    pub(crate) endpoints: Vec<Endpoint>,
}

const SERVER_HINTS: &[&str] = &[
    ".listen(",
    "createServer(",
    "listenAndServe",
    "ListenAndServe",
    "HttpServer::new",
    "Server::bind",
    "axum::Server",
    "uvicorn.run",
    "app.run(",
    "fastify.listen",
];

const CLIENT_HINTS: &[&str] = &[
    "fetch(",
    "axios.",
    "requests.",
    "http.Get",
    "http.Post",
    "reqwest::",
    "new WebSocket",
    "EventSource(",
];

/// A hint written inside a string literal is documentation or a test fixture,
/// not code that starts a service.
fn outside_string(line: &str, hints: &[&str]) -> bool {
    hints.iter().any(|hint| {
        line.find(hint).is_some_and(|at| {
            let mut quotes = 0;
            let mut escaped = false;
            for character in line[..at].chars() {
                if escaped {
                    escaped = false;
                } else if character == '\\' {
                    escaped = true;
                } else if matches!(character, '"' | '\'') {
                    quotes += 1;
                }
            }
            quotes % 2 == 0
        })
    })
}

fn quoted(line: &str) -> Option<String> {
    for quote in ['"', '\''] {
        if let Some(start) = line.find(quote) {
            let rest = &line[start + 1..];
            if let Some(end) = rest.find(quote) {
                return Some(rest[..end].to_owned());
            }
        }
    }
    None
}

fn route(line: &str) -> Option<(String, String)> {
    let methods = [
        ("get", "GET"),
        ("post", "POST"),
        ("put", "PUT"),
        ("delete", "DELETE"),
        ("patch", "PATCH"),
    ];
    let lower = line.to_ascii_lowercase();
    let looks_like_route = lower.contains("app.")
        || lower.contains("router.")
        || lower.contains("route::")
        || lower.contains("route(")
        || lower.contains("handlefunc(")
        || line.trim_start().starts_with("#[")
        || line.trim_start().starts_with('@');
    if !looks_like_route {
        return None;
    }
    let (_, method) = methods.iter().find(|(name, _)| {
        lower.contains(&format!("{name}(")) || lower.contains(&format!("{name}!"))
    })?;
    let path = quoted(line)
        .map(|path| {
            if path.starts_with('/') {
                path
            } else {
                format!("/{path}")
            }
        })
        .unwrap_or_else(|| "<dynamic>".to_owned());
    Some(((*method).to_owned(), path))
}

fn nearest_symbol(built: &Graph, path: &str, line: usize, in_line: &str) -> Option<String> {
    let locals: Vec<_> = built
        .symbols
        .iter()
        .filter(|symbol| symbol.path == path)
        .collect();
    let named = locals
        .iter()
        .filter(|symbol| in_line.contains(symbol.name.as_str()) && symbol.name.len() > 3)
        .max_by_key(|symbol| in_line.find(symbol.name.as_str()).unwrap_or(0));
    named
        .or_else(|| locals.iter().find(|symbol| symbol.line >= line))
        .or_else(|| locals.iter().rev().find(|symbol| symbol.line <= line))
        .map(|symbol| symbol.key())
}

fn url_from_segments(path: &str, prefix: &str) -> String {
    let rest = path.strip_prefix(prefix).unwrap_or(path);
    let mut parts: Vec<&str> = rest.split('/').collect();
    if !parts.is_empty() {
        parts.pop();
    }
    let mut out = Vec::new();
    for part in parts {
        if part.is_empty()
            || part == "index"
            || part == "_index"
            || (part.starts_with('(') && part.ends_with(')'))
        {
            continue;
        }
        if part.starts_with('[') && part.ends_with(']') && part.len() > 2 {
            out.push(format!(":{}", &part[1..part.len() - 1]));
        } else if let Some(dynamic) = part.strip_prefix('$') {
            out.push(format!(":{dynamic}"));
        } else {
            out.push(part.to_owned());
        }
    }
    format!("/{}", out.join("/"))
}

/// File-system routers define endpoints by where a file lives, often without
/// any call the graph can see. Those conventions are checked before the
/// line-level hints so a Next.js or SvelteKit route is not missed.
fn framework_routes(path: &str, content: &str, built: &Graph) -> Option<(String, Vec<Endpoint>)> {
    let file = path.rsplit('/').next().unwrap_or(path);
    let methods = ["GET", "POST", "PUT", "PATCH", "DELETE"];
    let exported = |names: &[&str]| -> Vec<String> {
        names
            .iter()
            .filter(|name| {
                content.contains(&format!("export async function {name}"))
                    || content.contains(&format!("export function {name}"))
                    || content.contains(&format!("export const {name}"))
            })
            .map(|name| (*name).to_owned())
            .collect()
    };
    let handler_for = |method: &str| -> Option<String> {
        built
            .symbols
            .iter()
            .find(|symbol| symbol.path == path && symbol.name == method)
            .or_else(|| built.symbols.iter().find(|symbol| symbol.path == path))
            .map(super::analyze::Symbol::key)
    };
    let endpoints = |framework: &str, url: String, names: Vec<String>| {
        (
            framework.to_owned(),
            names
                .into_iter()
                .map(|method| Endpoint {
                    handler: handler_for(&method),
                    method,
                    path: url.clone(),
                    source: format!("{path}:1"),
                    target: None,
                })
                .collect(),
        )
    };

    if path.starts_with("app/") && matches!(file, "route.ts" | "route.tsx" | "route.js") {
        return Some(endpoints(
            "next.js",
            url_from_segments(path, "app/"),
            exported(&methods),
        ));
    }
    if path.starts_with("app/") && file.starts_with("page.") {
        return Some(endpoints(
            "next.js",
            url_from_segments(path, "app/"),
            vec!["PAGE".to_owned()],
        ));
    }
    if path.starts_with("pages/api/") || path.starts_with("src/pages/api/") {
        let prefix = if path.starts_with("src/") {
            "src/pages/api/"
        } else {
            "pages/api/"
        };
        return Some(endpoints(
            "next.js",
            url_from_segments(path, prefix),
            vec!["API".to_owned()],
        ));
    }
    if path.starts_with("pages/") || path.starts_with("src/pages/") {
        let prefix = if path.starts_with("src/") {
            "src/pages/"
        } else {
            "pages/"
        };
        return Some(endpoints(
            "next.js",
            url_from_segments(path, prefix),
            vec!["PAGE".to_owned()],
        ));
    }
    if path.starts_with("app/routes/") {
        let route = file
            .rsplit_once('.')
            .map_or(file, |(stem, _)| stem)
            .split('.')
            .map(|part| part.replace('$', ":"))
            .collect::<Vec<_>>()
            .join("/");
        let names: Vec<String> = exported(&["loader", "action"])
            .into_iter()
            .map(|name| name.to_ascii_uppercase())
            .collect();
        return Some(endpoints("remix", format!("/{route}"), names));
    }
    if path.starts_with("src/routes/")
        && (file.starts_with("+server.") || file.starts_with("+page."))
    {
        let names = if file.starts_with("+server.") {
            exported(&methods)
        } else {
            vec!["LOAD".to_owned()]
        };
        return Some(endpoints(
            "sveltekit",
            url_from_segments(path, "src/routes/"),
            names,
        ));
    }
    if path.starts_with("server/api/") {
        let method = methods
            .iter()
            .find(|name| file.contains(&format!(".{}", name.to_ascii_lowercase())))
            .copied()
            .unwrap_or("ANY");
        return Some(endpoints(
            "nuxt",
            url_from_segments(path, "server/"),
            vec![method.to_owned()],
        ));
    }
    if path.starts_with("pages/") && file.ends_with(".vue") {
        return Some(endpoints(
            "nuxt",
            url_from_segments(path, "pages/"),
            vec!["PAGE".to_owned()],
        ));
    }
    if content
        .lines()
        .take(5)
        .any(|line| matches!(line.trim(), "'use server'" | "\"use server\""))
    {
        return Some(endpoints(
            "next.js",
            url_from_segments(path, ""),
            vec!["ACTION".to_owned()],
        ));
    }
    None
}

fn package_boot(root: &std::path::Path) -> Option<Surface> {
    let content = std::fs::read_to_string(root.join("package.json")).ok()?;
    for (number, line) in content.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        let is_script = ["\"dev\"", "\"start\"", "\"serve\""]
            .iter()
            .any(|key| lower.contains(key));
        if !is_script {
            continue;
        }
        let framework = [
            ("next ", "next.js"),
            ("vite", "vite"),
            ("nuxt", "nuxt"),
            ("remix", "remix"),
            ("bun ", "bun"),
            ("node ", "node"),
            ("tsx ", "node"),
        ]
        .into_iter()
        .find(|(hint, _)| lower.contains(hint))
        .map(|(_, name)| name.to_owned());
        if let Some(framework) = framework {
            return Some(Surface {
                kind: SurfaceKind::Server,
                name: "server".to_owned(),
                framework: Some(framework),
                root: None,
                evidence: format!("package.json:{}", number + 1),
                endpoints: Vec::new(),
            });
        }
    }
    None
}

pub(crate) fn detect(built: &Graph) -> Vec<Surface> {
    let mut surfaces = Vec::new();
    if let Some(boot) = package_boot(&built.root) {
        surfaces.push(boot);
    }
    let files = all_files(&built.root).unwrap_or_default();
    for path in files {
        if is_noise_path(&path) {
            continue;
        }
        let Ok(content) = fs::read_to_string(built.root.join(&path)) else {
            continue;
        };
        let lines: Vec<&str> = content.lines().collect();
        let detected = framework_routes(&path, &content, built);
        let framework = detected.as_ref().map(|(name, _)| name.clone());
        let mut endpoints: Vec<Endpoint> = detected.map(|(_, found)| found).unwrap_or_default();
        let mut server: Option<Surface> = None;
        let mut client: Option<Surface> = None;
        let mut client_calls = Vec::new();

        for (index, line) in lines.iter().enumerate() {
            if server.is_none() && outside_string(line, SERVER_HINTS) {
                server = Some(Surface {
                    kind: SurfaceKind::Server,
                    name: "server".to_owned(),
                    framework: framework.clone(),
                    root: nearest_symbol(built, &path, index + 1, line),
                    evidence: format!("{path}:{}", index + 1),
                    endpoints: Vec::new(),
                });
            }
            if outside_string(
                line,
                &[
                    "app.",
                    "router.",
                    ".route(",
                    "handlefunc(",
                    "@app.",
                    "@router.",
                    "fastify.",
                    "@get",
                    "@post",
                    "@put",
                    "@delete",
                    "@patch",
                    "#[get",
                    "#[post",
                    "#[put",
                    "#[delete",
                ],
            ) {
                if let Some((method, route_path)) = route(line) {
                    endpoints.push(Endpoint {
                        method,
                        path: route_path,
                        handler: nearest_symbol(built, &path, index + 1, line),
                        source: format!("{path}:{}", index + 1),
                        target: None,
                    });
                }
            }
            if outside_string(line, CLIENT_HINTS) && !line.trim_start().starts_with("fetch()") {
                client_calls.push(Endpoint {
                    method: "CALL".to_owned(),
                    path: quoted(line).unwrap_or_else(|| "<dynamic>".to_owned()),
                    handler: nearest_symbol(built, &path, index + 1, line),
                    source: format!("{path}:{}", index + 1),
                    target: None,
                });
                if client.is_none() {
                    client = Some(Surface {
                        kind: SurfaceKind::Client,
                        name: "client".to_owned(),
                        framework: None,
                        root: nearest_symbol(built, &path, index + 1, line),
                        evidence: format!("{path}:{}", index + 1),
                        endpoints: Vec::new(),
                    });
                }
            }
        }

        let mut seen = std::collections::HashSet::new();
        endpoints.retain(|endpoint| seen.insert((endpoint.method.clone(), endpoint.path.clone())));
        if let Some(mut surface) = server {
            surface.endpoints = endpoints.clone();
            surfaces.push(surface);
        } else if !endpoints.is_empty() {
            surfaces.push(Surface {
                kind: SurfaceKind::Endpoint,
                name: "http".to_owned(),
                framework,
                root: endpoints
                    .first()
                    .and_then(|endpoint| endpoint.handler.clone()),
                evidence: endpoints
                    .first()
                    .map_or_else(|| path.clone(), |e| e.source.clone()),
                endpoints,
            });
        }
        if let Some(mut surface) = client {
            surface.endpoints = client_calls;
            surfaces.push(surface);
        }
    }
    let mut routes: BTreeMap<String, String> = BTreeMap::new();
    for surface in &surfaces {
        if surface.kind == SurfaceKind::Client {
            continue;
        }
        for endpoint in &surface.endpoints {
            if endpoint.path == "<dynamic>" {
                continue;
            }
            routes
                .entry(endpoint.path.clone())
                .or_insert_with(|| format!("{} {}", endpoint.method, endpoint.path));
        }
    }
    for surface in &mut surfaces {
        if surface.kind == SurfaceKind::Client {
            for endpoint in &mut surface.endpoints {
                if endpoint.path != "<dynamic>" {
                    endpoint.target = routes.get(&endpoint.path).cloned();
                }
            }
        }
    }
    surfaces.truncate(6);
    surfaces
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_paths_and_routes_are_recognized() {
        assert_eq!(
            quoted("app.get('/users', handler);"),
            Some("/users".to_owned())
        );
        assert_eq!(
            route("@app.post(\"/items\")"),
            Some(("POST".to_owned(), "/items".to_owned()))
        );
        assert_eq!(
            route("@Get('users')"),
            Some(("GET".to_owned(), "/users".to_owned()))
        );
        assert!(route("let x = 1;").is_none());
    }

    #[test]
    fn client_and_server_hints_are_distinct() {
        assert!(outside_string("app.listen(3000);", SERVER_HINTS));
        assert!(!outside_string("app.listen(3000);", CLIENT_HINTS));
        assert!(outside_string("fetch('/users')", CLIENT_HINTS));
        assert!(!outside_string(
            "let s = \"fetch('/users')\";",
            CLIENT_HINTS
        ));
    }
}
