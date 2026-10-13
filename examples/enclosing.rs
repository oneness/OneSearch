//! Print the answer span for `{path,line}` JSON lines, using the same rule as
//! the relevance suites: the enclosing definition plus its documentation
//! comment. `{"innermost": true}` selects the smallest enclosing definition
//! (a method rather than its class); `{"bare": true}` skips the comment.
use anyhow::Result;
use onesearch::search::answer;
use std::io::{self, BufRead};

fn main() -> Result<()> {
    for line in io::stdin().lock().lines() {
        let entry: serde_json::Value = serde_json::from_str(&line?)?;
        let path = entry["path"].as_str().unwrap_or_default().to_string();
        let number = entry["line"].as_u64().unwrap_or(1) as usize;
        let innermost = entry["innermost"].as_bool().unwrap_or(false);
        let bare = entry["bare"].as_bool().unwrap_or(false);
        let source = match std::fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) => {
                println!(
                    "{}",
                    serde_json::json!({ "path": path, "line": number, "error": error.to_string() })
                );
                continue;
            }
        };
        let span = answer::span(&source, &path, number, innermost);
        let (start, end) = match (span, bare) {
            (Some((start, end)), false) => (start, end),
            // `bare` keeps the definition but drops the attached comment.
            (Some((_, end)), true) => (number, end),
            (None, _) => (number, number),
        };
        println!(
            "{}",
            serde_json::json!({ "path": path, "line": number, "start": start, "end": end })
        );
    }
    Ok(())
}
