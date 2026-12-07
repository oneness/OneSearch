//! Entry surfaces and the symbols that should lead a reading order.

use super::Symbol;

const ENTRY_LIMIT: usize = 10;

/// Names too common to say anything about a file's role.
const GENERIC: &[&str] = &[
    "new", "default", "get", "len", "push", "pop", "clone", "from", "into", "fmt", "drop", "next",
    "iter", "as_str", "write", "read",
];

fn is_test_path(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    let lowered = file.to_ascii_lowercase();
    path.split('/').any(|part| {
        matches!(
            part,
            "test"
                | "tests"
                | "testdata"
                | "testutil"
                | "fixtures"
                | "mocks"
                | "stubs"
                | "__tests__"
        )
    }) || lowered.contains("test")
        || lowered.contains("spec")
        || lowered.contains("helper")
        || lowered.contains("preview")
        || lowered.contains("mock")
        || lowered.contains("stub")
        || lowered.contains("fixture")
}

/// Minified and generated sources are not load-bearing modules.
/// Demo and fixture trees, which are not the program being oriented. On a
/// monorepo their `dev` scripts otherwise become every flow root: Medplum's
/// eight manifest entry points were all `examples/*`, so seven of eight
/// "core flows" ran through demo bots.
pub(crate) fn is_peripheral_path(path: &str) -> bool {
    path.replace('\\', "/").split('/').any(|part| {
        matches!(
            part,
            "examples" | "example" | "demos" | "demo" | "fixtures" | "__fixtures__" | "experiments"
        )
    })
}

pub(crate) fn is_noise_path(path: &str) -> bool {
    is_test_path(path)
        || path.contains(".min.")
        || path.contains("/third_party/")
        || path.contains("/generated/")
}

/// Symbols that actually expose an application: command-line dispatch, HTTP
/// handlers, the library face, and conventional runners. Helpers with no
/// incoming edge are kept as a fallback but never lead this list.
pub(crate) fn is_entry_surface(symbol: &Symbol) -> bool {
    let path = symbol.path.as_str();
    let file = path.rsplit('/').next().unwrap_or(path);
    matches!(
        file,
        "main.rs" | "lib.rs" | "args.rs" | "cli.rs" | "commands.rs" | "routes.rs" | "handlers.rs"
    ) || file.starts_with("main.")
        || matches!(symbol.name.as_str(), "main" | "run" | "parse_args")
        || symbol.name.starts_with("run_")
}

/// CLI helpers are named `run_search` in Rust and `runSearch` in JS/TS.
pub(crate) fn is_command(symbol: &Symbol) -> bool {
    let name = symbol.name.as_str();
    let camel = |prefix: &str| {
        name.strip_prefix(prefix)
            .and_then(|rest| rest.chars().next())
            .is_some_and(char::is_uppercase)
    };
    !symbol.is_test
        && (name.starts_with("run_")
            || name.starts_with("print_")
            || camel("run")
            || camel("print"))
}

pub(crate) fn command_name(name: &str) -> String {
    let stripped = name
        .strip_prefix("run_")
        .or_else(|| name.strip_prefix("print_"))
        .or_else(|| {
            let camel = |prefix: &str| {
                name.strip_prefix(prefix)
                    .and_then(|rest| rest.chars().next())
                    .is_some_and(char::is_uppercase)
                    .then(|| &name[prefix.len()..])
            };
            camel("run").or_else(|| camel("print"))
        })
        .unwrap_or(name);
    let mut out = String::new();
    for (at, character) in stripped.chars().enumerate() {
        if at > 0 && character.is_uppercase() {
            out.push(' ');
        }
        out.extend(character.to_lowercase());
    }
    out
}

pub(crate) fn entry_limit() -> usize {
    ENTRY_LIMIT
}

pub(crate) fn is_generic(name: &str) -> bool {
    GENERIC.contains(&name)
}
