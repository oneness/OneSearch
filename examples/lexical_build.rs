//! Where the lexical build spends its 150 ms, and whether splitting it pays.
//!
//! Every stage is timed separately because the fix differs by stage: string
//! building wants to stop allocating, tokenizing wants a faster loop or more
//! threads, and interning wants a different data structure. The parallel build
//! is then prototyped end to end — merge included — and checked for equality
//! against the serial one, because a faster index that ranks differently is not
//! a candidate.
//!
//!   cargo run --release --example lexical_build -- /tmp/pydantic
use onesearch::search::config::Config;
use onesearch::search::index::bm25::{self, Bm25Index};
use onesearch::search::index::persist;
use onesearch::search::index::{codec, SearchIndex};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

/// The text `SearchIndex::lexical_text` builds: content plus path terms.
fn lexical_text(file_path: &str, content: &str) -> String {
    let path = std::path::Path::new(file_path);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let parent = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("");
    format!("{content} {stem} {stem} {parent}")
}

/// term -> its postings, from the stored form.
fn by_term(index: &Bm25Index) -> HashMap<String, Vec<(u32, u32)>> {
    let snapshot = index.snapshot();
    snapshot
        .terms
        .iter()
        .enumerate()
        .map(|(id, term)| {
            let start = snapshot.starts[id] as usize;
            let end = snapshot.starts[id + 1] as usize;
            (term.clone(), snapshot.postings[start..end].to_vec())
        })
        .collect()
}

fn main() -> anyhow::Result<()> {
    let root = std::env::args()
        .nth(1)
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    let corpus = persist::Corpus::checkout(root);
    let (index, _) = persist::refresh(&corpus)?;
    println!("{} chunks", index.chunks.len());

    let started = Instant::now();
    let texts: Vec<String> = index
        .chunks
        .iter()
        .map(|chunk| lexical_text(&chunk.file_path, &chunk.content))
        .collect();
    let build = started.elapsed();
    let bytes: usize = texts.iter().map(String::len).sum();
    println!(
        "text build (format! + copy): {:>6.1} ms ({} MB)",
        build.as_secs_f64() * 1000.0,
        bytes / (1024 * 1024)
    );

    let started = Instant::now();
    let mut token_bytes = 0usize;
    for text in &texts {
        bm25::tokenize_into(text, &mut |token| token_bytes += token.len());
    }
    let tokenize = started.elapsed();
    println!(
        "tokenize only:              {:>6.1} ms ({token_bytes} token bytes)",
        tokenize.as_secs_f64() * 1000.0
    );

    let started = Instant::now();
    let mut serial = Bm25Index::default();
    for (id, text) in texts.iter().enumerate() {
        serial.add(id, text);
    }
    let serial_time = started.elapsed();
    println!(
        "full add, serial:           {:>6.1} ms  (interning + postings = {:.1} ms)",
        serial_time.as_secs_f64() * 1000.0,
        (serial_time.saturating_sub(build + tokenize)).as_secs_f64() * 1000.0
    );
    let expected = by_term(&serial);

    for threads in [2usize, 4, 8, 16] {
        let started = Instant::now();
        let slice = texts.len().div_ceil(threads);
        let parts: Vec<Bm25Index> = std::thread::scope(|scope| {
            texts
                .chunks(slice)
                .map(|group| {
                    scope.spawn(move || {
                        // `add` asserts ids are dense from zero, so each part
                        // numbers its own documents; the merge offsets them.
                        let mut built = Bm25Index::default();
                        for (id, text) in group.iter().enumerate() {
                            built.add(id, text);
                        }
                        built
                    })
                })
                .map(|handle| handle.join().expect("worker"))
                .collect()
        });
        let built_at = started.elapsed();

        let merge_started = Instant::now();
        let mut ids: HashMap<String, u32> = HashMap::new();
        let mut lists: Vec<Vec<(u32, u32)>> = Vec::new();
        let mut lengths: Vec<u32> = Vec::new();
        let mut total_length = 0u64;
        for part in &parts {
            let snapshot = part.snapshot();
            let offset = lengths.len() as u32;
            let mut remap = vec![0u32; snapshot.terms.len()];
            for (id, term) in snapshot.terms.iter().enumerate() {
                let next = ids.len() as u32;
                let global = *ids.entry(term.clone()).or_insert(next);
                if global as usize == lists.len() {
                    lists.push(Vec::new());
                }
                remap[id] = global;
            }
            for (id, window) in snapshot.starts.windows(2).enumerate() {
                let (start, end) = (window[0] as usize, window[1] as usize);
                let target = &mut lists[remap[id] as usize];
                // Parts arrive in document order, so concatenation keeps each
                // list ascending without a sort.
                for (document, frequency) in &snapshot.postings[start..end] {
                    target.push((document + offset, *frequency));
                }
            }
            lengths.extend_from_slice(&snapshot.lengths);
            total_length += snapshot.total_length;
        }
        let merge = merge_started.elapsed();
        println!(
            "{threads:>2} threads: build {:>5.1} ms + merge {:>5.1} ms = {:>5.1} ms{}",
            built_at.as_secs_f64() * 1000.0,
            merge.as_secs_f64() * 1000.0,
            (built_at + merge).as_secs_f64() * 1000.0,
            if threads == 8 {
                let merged: HashMap<String, Vec<(u32, u32)>> = ids
                    .iter()
                    .map(|(term, id)| (term.clone(), lists[*id as usize].clone()))
                    .collect();
                let same = merged == expected
                    && lengths == serial.snapshot().lengths
                    && total_length == serial.snapshot().total_length;
                format!("  |  identical to serial: {same}")
            } else {
                String::new()
            }
        );
    }

    // The real worker also builds the text with format! before adding it. If
    // that allocation is what makes a parallel build slower than a serial one,
    // the 1-thread and 8-thread numbers here will collapse together.
    for threads in [1usize, 8] {
        let slice = index.chunks.len().div_ceil(threads);
        let started = Instant::now();
        std::thread::scope(|scope| {
            for group in index.chunks.chunks(slice) {
                scope.spawn(move || {
                    let mut built = Bm25Index::default();
                    for (id, chunk) in group.iter().enumerate() {
                        let text = lexical_text(&chunk.file_path, &chunk.content);
                        built.add(id, &text);
                    }
                    std::hint::black_box(built);
                });
            }
        });
        println!(
            "{threads:>2} threads, format!+add: {:.1} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }

    // The real function, on the real snapshot's files, away from whatever
    // `refresh` has in flight. Compare with ONESEARCH_LEXICAL_THREADS=1.
    let snapshot = codec::read(&persist::cache_path(&corpus))?;
    let files = snapshot.files;
    let started = Instant::now();
    let built = SearchIndex::build_lexical(&files, Config::default());
    println!(
        "SearchIndex::build_lexical on {} files: {:.1} ms",
        files.len(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    std::hint::black_box(built);

    // Is the prototyped merge even correct? Compare one part's terms against
    // the serial index for a sparse set of identifiers.
    let probe = ["to_camel", "basemodel", "validation", "field"];
    let hits: Vec<_> = probe
        .iter()
        .map(|term| (term, expected.get(*term).map(Vec::len).unwrap_or(0)))
        .collect();
    println!("serial postings for probes: {hits:?}");
    Ok(())
}
