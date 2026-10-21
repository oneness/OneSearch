//! Raw retrieval ranks for judged answers, one JSON object per line on stdin:
//!   {"query": "...", "path": "code/src/lib.rs", "start": 10, "end": 40}
//! and one result per line on stdout with the answer's rank in the semantic
//! list, in the lexical list, and whether it is indexed at all. Answers absent
//! from the requested depth read as null, which separates "never a candidate"
//! from "a candidate that ranked too low".
use anyhow::Result;
use onesearch::search::{index::persist, types::SourceType};
use std::io::{self, BufRead};

fn main() -> Result<()> {
    let root = std::env::args()
        .nth(1)
        .expect("usage: candidates <repo-root>");
    let depth: usize = std::env::args()
        .nth(2)
        .and_then(|value| value.parse().ok())
        .unwrap_or(200);
    let (index, _) = persist::refresh(&persist::Corpus::checkout(root.as_str()))?;
    for line in io::stdin().lock().lines() {
        let entry: serde_json::Value = serde_json::from_str(&line?)?;
        let path = entry["path"].as_str().unwrap_or_default().to_string();
        let start = entry["start"].as_u64().unwrap_or(1) as u32;
        let end = entry["end"].as_u64().unwrap_or(start as u64) as u32;
        let query = entry["query"].as_str().unwrap_or_default();
        let overlaps = |chunk: &onesearch::search::types::Chunk| {
            chunk.file_path == path && chunk.start_line <= end && chunk.end_line >= start
        };
        let indexed = index.chunks.iter().any(overlaps);
        let ranks = index.candidate_ranks(query, Some(SourceType::Code), depth)?;
        let semantic = ranks
            .iter()
            .filter(|rank| overlaps(&index.chunks[rank.id]))
            .filter_map(|rank| rank.semantic)
            .min();
        let lexical = ranks
            .iter()
            .filter(|rank| overlaps(&index.chunks[rank.id]))
            .filter_map(|rank| rank.lexical)
            .min();
        println!(
            "{}",
            serde_json::json!({
                "query": query, "path": path, "indexed": indexed,
                "semantic": semantic, "lexical": lexical,
            })
        );
    }
    Ok(())
}
