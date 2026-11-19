//! `FILE:LINE` — the location form `search` prints and `related` accepts.
//!
//! Two jobs, both about the same string: split it, and make it name the path the
//! index holds. The index prints repository-relative paths, so that is what it
//! resolves; a path pasted from an editor or another tool usually is not one.

use std::path::Path;

/// Split `FILE:LINE` (or the `FILE:START-END` span `search` prints) into the
/// path and the line to resolve. The last colon separates the two, so paths
/// that contain a colon still work.
pub fn parse(target: &str) -> anyhow::Result<(String, u32)> {
    let (path, tail) = target.rsplit_once(':').ok_or_else(|| {
        anyhow::anyhow!("expected FILE:LINE, for example src/tools.rs:42; got {target:?}")
    })?;
    if path.is_empty() {
        anyhow::bail!("expected a file path before ':' in {target:?}");
    }
    let line = tail.split('-').next().unwrap_or(tail);
    let line: u32 = line.parse().map_err(|_| {
        anyhow::anyhow!("expected a line number after the last ':' in {target:?}, got {tail:?}")
    })?;
    if line == 0 {
        anyhow::bail!("line numbers start at 1, so {target:?} names no line");
    }
    Ok((path.to_owned(), line))
}

/// `FILE:LINE` as the index spells it.
///
/// The tool prints repository-relative paths, so those are what it resolves. A
/// path pasted from an editor or a shell usually carries a leading `./`, and one
/// from another tool is often absolute; neither names a different file, and
/// refusing them turned a working location into "no indexed chunk contains …".
pub fn normalize(path: &str, repo: &Path) -> String {
    let mut rest = path;
    // `./src/x.rs` and `.\src\x.rs` name the same file as `src/x.rs`.
    while let Some(stripped) = rest.strip_prefix("./").or_else(|| rest.strip_prefix(".\\")) {
        rest = stripped;
    }
    if let Some(root) = repo.to_str() {
        // Only a path that really lands *inside* the repository. Matching the
        // string alone would take `/repo-old/x.rs` for `old/x.rs` under
        // `/repo`, and then report a file that was never asked for.
        if let Some(stripped) = rest.strip_prefix(root) {
            if stripped.is_empty() || stripped.starts_with(['/', '\\']) {
                rest = stripped.trim_start_matches(['/', '\\']);
            }
        }
    }
    rest.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `related` resolves the paths the tool itself prints. A location pasted
    /// from an editor carries `./` and one from another tool is absolute; both
    /// name the same file, and refusing them turned a working location into
    /// "no indexed chunk contains …".
    #[test]
    fn a_pasted_location_resolves_to_the_indexed_path() {
        let repo = Path::new("/repo");
        assert_eq!(normalize("src/tools.rs", repo), "src/tools.rs");
        assert_eq!(normalize("./src/tools.rs", repo), "src/tools.rs");
        assert_eq!(normalize("/repo/src/tools.rs", repo), "src/tools.rs");
        // A sibling directory that merely shares the prefix is a different file:
        // stripping the string alone would silently look for `-old/src/tools.rs`.
        assert_eq!(
            normalize("/repo-old/src/tools.rs", repo),
            "/repo-old/src/tools.rs"
        );
        // Outside the repository the path is left as given, so the error can
        // name what was asked for.
        assert_eq!(normalize("/elsewhere/a.rs", repo), "/elsewhere/a.rs");
    }

    #[test]
    fn parses_a_path_and_line() {
        assert_eq!(
            parse("src/agent/session.rs:29").unwrap(),
            ("src/agent/session.rs".to_owned(), 29)
        );
    }

    /// `search` prints `file:start-end`, so that form has to work too.
    #[test]
    fn accepts_the_span_search_prints() {
        assert_eq!(
            parse("src/tools.rs:21-36").unwrap(),
            ("src/tools.rs".to_owned(), 21)
        );
    }

    /// A path may contain colons; the last one is the separator.
    #[test]
    fn splits_on_the_last_colon() {
        assert_eq!(
            parse("odd:dir/a.rs:7").unwrap(),
            ("odd:dir/a.rs".to_owned(), 7)
        );
    }

    #[test]
    fn rejects_a_target_without_a_line() {
        assert!(parse("src/tools.rs").is_err());
        assert!(parse(":12").is_err());
        assert!(parse("src/tools.rs:0").is_err());
        assert!(parse("src/tools.rs:abc").is_err());
    }
}
