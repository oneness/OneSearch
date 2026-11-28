//! A short, cited statement of what the checkout is for.
//!
//! The brief quotes tracked documents rather than summarizing them with a
//! model: a reader can check every line, and a repo without docs says so.

use std::fs;
use std::path::Path;

pub(crate) struct Claim {
    pub(crate) text: String,
    pub(crate) source: String,
}

fn is_prose(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty()
        && !line.starts_with('#')
        && line != "---"
        && !line.starts_with("![")
        && !line.starts_with('<')
        && !line.starts_with('|')
        && !line.starts_with("```")
}

fn paragraph(lines: &[&str], start: usize, prefix: &str) -> Option<Claim> {
    let mut index = start;
    while index < lines.len() && !is_prose(lines[index]) {
        index += 1;
    }
    let first = index;
    let mut text = String::new();
    while index < lines.len() && is_prose(lines[index]) {
        let line = lines[index].trim().trim_start_matches(prefix).trim();
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(line);
        index += 1;
    }
    (!text.is_empty()).then(|| Claim {
        text,
        source: format!("{}:{}", source_name(prefix), first + 1),
    })
}

fn source_name(prefix: &str) -> &'static str {
    if prefix == "//! " {
        "src/lib.rs"
    } else {
        "README.md"
    }
}

fn readme(root: &Path) -> Option<Claim> {
    let content = fs::read_to_string(root.join("README.md")).ok()?;
    let lines: Vec<&str> = content.lines().collect();
    let heading = lines
        .iter()
        .position(|line| line.trim_start().starts_with("# "))?;
    paragraph(&lines, heading + 1, "")
}

fn manifest(root: &Path) -> Option<Claim> {
    for file in ["Cargo.toml", "package.json", "pyproject.toml"] {
        let Ok(content) = fs::read_to_string(root.join(file)) else {
            continue;
        };
        for (number, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            let Some(value) = trimmed
                .strip_prefix("description")
                .and_then(|rest| rest.trim_start().strip_prefix('='))
                .or_else(|| {
                    trimmed
                        .strip_prefix("\"description\"")
                        .and_then(|rest| rest.trim_start().strip_prefix(':'))
                })
            else {
                continue;
            };
            let text = value.trim().trim_matches(['"', ',']).to_owned();
            if !text.is_empty() {
                return Some(Claim {
                    text,
                    source: format!("{file}:{}", number + 1),
                });
            }
        }
    }
    None
}

fn meta_description(root: &Path) -> Option<Claim> {
    for file in ["docs/index.html", "index.html"] {
        let Ok(content) = fs::read_to_string(root.join(file)) else {
            continue;
        };
        for (number, line) in content.lines().enumerate() {
            if !line.contains("name=\"description\"") {
                continue;
            }
            let text = line
                .split_once("content=\"")
                .and_then(|(_, rest)| rest.split_once('"'))
                .map(|(value, _)| value.trim().to_owned())
                .filter(|value| !value.is_empty());
            if let Some(text) = text {
                return Some(Claim {
                    text,
                    source: format!("{file}:{}", number + 1),
                });
            }
        }
    }
    None
}

/// The CLI commands are the most direct statement of what an application does.
fn cli_commands(root: &Path) -> Option<Claim> {
    let content = fs::read_to_string(root.join("src/main.rs")).ok()?;
    let lines: Vec<&str> = content.lines().collect();
    let start = lines
        .iter()
        .position(|line| line.trim_start().starts_with("enum Command"))?;
    let mut pending: Vec<String> = Vec::new();
    let mut commands: Vec<String> = Vec::new();
    for line in lines.iter().skip(start + 1) {
        let trimmed = line.trim();
        if trimmed.starts_with('}') {
            break;
        }
        if let Some(doc) = trimmed.strip_prefix("///") {
            pending.push(doc.trim().to_owned());
            continue;
        }
        let first = trimmed.chars().next();
        if first.is_some_and(char::is_uppercase) && trimmed.ends_with(',') && !pending.is_empty() {
            commands.push(pending.join(" "));
            pending.clear();
        }
    }
    (!commands.is_empty()).then(|| Claim {
        text: format!("Commands: {}", commands.join(" · ")),
        source: format!("src/main.rs:{}", start + 1),
    })
}

fn library_doc(root: &Path) -> Option<Claim> {
    let content = fs::read_to_string(root.join("src/lib.rs")).ok()?;
    let lines: Vec<&str> = content.lines().collect();
    let first = lines
        .iter()
        .position(|line| line.trim_start().starts_with("//!"))?;
    paragraph(&lines, first, "//! ")
}

/// At most three distinct claims, in evidence order: README, page, manifest,
/// library doc. A longer quote is cut at a word boundary so the brief stays
/// readable in a terminal.
pub(crate) fn brief(root: &Path) -> Vec<Claim> {
    let mut out: Vec<Claim> = Vec::new();
    for claim in [
        readme(root),
        meta_description(root),
        cli_commands(root),
        manifest(root),
        library_doc(root),
    ]
    .into_iter()
    .flatten()
    {
        let key: String = claim.text.to_lowercase().chars().take(48).collect();
        if out
            .iter()
            .any(|seen| seen.text.to_lowercase().starts_with(&key))
        {
            continue;
        }
        let mut text = claim.text;
        if text.len() > 260 {
            text.truncate(260);
            if let Some(at) = text.rfind(' ') {
                text.truncate(at);
            }
            text.push('…');
        }
        out.push(Claim {
            text,
            source: claim.source,
        });
        if out.len() == 3 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_brief_quotes_tracked_documents_with_locations() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("README.md"),
            "# What\n\nA fast local search tool for agents and humans.\n\n# Install\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\ndescription = \"A local tool\"\n",
        )
        .unwrap();
        let claims = brief(dir.path());
        assert_eq!(
            claims[0].text,
            "A fast local search tool for agents and humans."
        );
        assert_eq!(claims[0].source, "README.md:3");
        assert_eq!(claims[1].text, "A local tool");
        assert_eq!(claims[1].source, "Cargo.toml:3");
    }

    #[test]
    fn a_rule_between_heading_and_prose_is_not_the_purpose() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("README.md"),
            "# What\n\n---\n\nA real description.\n",
        )
        .unwrap();
        let claims = brief(dir.path());
        assert_eq!(claims[0].text, "A real description.");
        assert_eq!(claims[0].source, "README.md:5");
    }

    #[test]
    fn a_repo_without_project_documents_has_no_brief() {
        let dir = tempfile::tempdir().unwrap();
        assert!(brief(dir.path()).is_empty());
    }
}
