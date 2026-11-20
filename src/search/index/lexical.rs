//! Building the lexical (BM25) index from stored chunks.
//!
//! The structure and scoring of the index live in [`bm25`]; this is the corpus →
//! index step: how the chunk list is cut across cores, how one slice is
//! tokenized, and the path terms folded into each document. It is a *build*
//! concern, split from [`super::SearchIndex`], which answers queries — so "how an
//! index is made" reads apart from "how a query is answered".

use super::bm25::Bm25Index;
use super::codec;
use super::entry_key::EntryKey;
use super::parallel::{self, worker_count};
use crate::search::config::Config;
use crate::search::types::SourceType;
use anyhow::Result;
use std::collections::BTreeMap;

/// Threads for the lexical build. Eight matches the encoder's sweet spot and is
/// within noise of sixteen on pydantic (44.5 ms against 39.9 ms), while leaving
/// the rest of the machine to whatever else is running.
const LEXICAL_WORKERS: usize = 8;

/// Tokenize every chunk of `files`, in the order they will be added, so the
/// document ids line up with the chunk ids of the index built from the same map.
/// This is the expensive part of a cold start, and the only part a snapshot
/// cannot reconstruct without re-tokenizing.
pub(crate) fn build(
    files: &BTreeMap<EntryKey, codec::FileEntry>,
    config: &Config,
) -> Result<Bm25Index> {
    let plan: Vec<(&EntryKey, &[codec::StoredChunk])> = files
        .iter()
        .map(|(key, entry)| (key, entry.chunks.as_slice()))
        .collect();
    let workers = worker_count(plan.len()).min(LEXICAL_WORKERS);
    if workers <= 1 {
        return Ok(build_serial(&plan, config));
    }
    // Cut by chunk count rather than file count: a file holds anywhere from one
    // chunk to hundreds, so equal-sized file slices are wildly unequal work —
    // which measured as *slower* than one thread. The ranges are contiguous,
    // which is what the merge needs: it offsets each part's document ids by the
    // parts before it.
    let ranges = balanced_ranges(&plan, workers);
    let parts = parallel::map_parallel(
        &ranges,
        ranges.len(),
        || (),
        |(), _, range| Ok(build_serial(&plan[range.0..range.1], config)),
    )?;
    // A term dictionary that cannot be merged is not fatal: tokenize the corpus
    // again, serially, which is a cold start and not a failure.
    Ok(Bm25Index::merge(parts, config.bm25).unwrap_or_else(|| build_serial(&plan, config)))
}

/// Cut `plan` into at most `workers` contiguous ranges of roughly equal chunk
/// count. Contiguity is required because the merge offsets document ids by the
/// parts before it, and documents are numbered in plan order.
fn balanced_ranges(
    plan: &[(&EntryKey, &[codec::StoredChunk])],
    workers: usize,
) -> Vec<(usize, usize)> {
    let total: usize = plan.iter().map(|(_, chunks)| chunks.len()).sum();
    let target = total.div_ceil(workers.max(1)).max(1);
    let mut ranges = Vec::with_capacity(workers);
    let mut start = 0;
    let mut running = 0;
    for (index, (_, chunks)) in plan.iter().enumerate() {
        running += chunks.len();
        if running >= target && ranges.len() + 1 < workers {
            ranges.push((start, index + 1));
            start = index + 1;
            running = 0;
        }
    }
    if start < plan.len() || ranges.is_empty() {
        ranges.push((start, plan.len()));
    }
    ranges
}

/// The serial build, and the unit every worker above builds.
fn build_serial(plan: &[(&EntryKey, &[codec::StoredChunk])], config: &Config) -> Bm25Index {
    let mut lexical = Bm25Index::with_params(config.bm25);
    let mut id = 0;
    for (key, chunks) in plan {
        let file_path = key.display_path();
        for stored in *chunks {
            let text = lexical_text_parts(
                config.path_terms,
                file_path,
                key.source_type(),
                &stored.content,
            );
            lexical.add(id, &text);
            id += 1;
        }
    }
    lexical
}

/// The same text, from the parts a stored chunk has, so a lexical index can be
/// built from a snapshot without materializing `Chunk`s.
fn lexical_text_parts(
    enabled: bool,
    file_path: &str,
    source_type: SourceType,
    content: &str,
) -> String {
    if !enabled || source_type == SourceType::Session {
        return content.to_owned();
    }
    let path = std::path::Path::new(file_path);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let parent = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("");
    format!("{content} {stem} {stem} {parent}")
}
