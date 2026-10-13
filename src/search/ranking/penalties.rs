use crate::search::types::Chunk;

pub fn multiplier(path: &str) -> f32 {
    let lower = path.to_lowercase();
    if [
        "/legacy/",
        "/compat/",
        "/generated/",
        "/vendor/",
        "/target/",
    ]
    .iter()
    .any(|p| lower.contains(p))
        || lower.ends_with(".d.ts")
    {
        0.3
    } else if ["/test/", "/tests/", "/spec/", "_test.", ".test."]
        .iter()
        .any(|p| lower.contains(p))
    {
        0.5
    } else {
        1.0
    }
}

/// Penalty for text that describes code rather than being it — launchers, build
/// metadata, and documentation — applied only to natural-language questions.
///
/// Documentation wins such queries on vocabulary alone: a README or a design
/// note repeats the words a question uses. What the reader wants is the code
/// being described. Symbol lookups and session messages are exempt.
pub fn noise_multiplier(chunk: &Chunk, natural_language: bool, metadata_penalty: bool) -> f32 {
    let base = multiplier(&chunk.file_path);
    if !natural_language || !metadata_penalty || !chunk.file_path.starts_with("code/") {
        return base;
    }
    let ext = std::path::Path::new(&chunk.file_path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if matches!(
        ext,
        "desktop"
            | "lock"
            | "toml"
            | "json"
            | "yaml"
            | "yml"
            | "ini"
            | "cfg"
            | "md"
            | "mdx"
            | "rst"
            | "adoc"
            | "txt"
            | "org"
    ) {
        base * 0.5
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn chunk(path: &str) -> Chunk {
        Chunk {
            file_path: path.into(),
            content: "example".into(),
            start_line: 1,
            end_line: 1,
            language: None,
        }
    }
    #[test]
    fn documentation_is_damped_for_questions_only() {
        let readme = chunk("code/README.md");
        assert_eq!(noise_multiplier(&readme, true, true), 0.5);
        assert_eq!(
            noise_multiplier(&readme, false, true),
            1.0,
            "symbol lookups"
        );
        assert_eq!(noise_multiplier(&readme, true, false), 1.0, "ablated");
    }

    #[test]
    fn metadata_is_nl_only_and_ablatable() {
        let desktop = chunk("code/project.desktop");
        assert_eq!(noise_multiplier(&desktop, true, true), 0.5);
        assert_eq!(noise_multiplier(&desktop, true, false), 1.0);
        assert_eq!(noise_multiplier(&desktop, false, true), 1.0);
        assert_eq!(
            noise_multiplier(&chunk("code/src/main.rs"), true, true),
            1.0
        );
        assert_eq!(
            noise_multiplier(&chunk("session/day.jsonl"), true, true),
            1.0
        );
    }
}
