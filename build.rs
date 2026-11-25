//! Derive the snapshot cache key from the code that determines stored data.
//!
//! A snapshot stores per-file chunks and their embeddings, so it is only valid
//! while the chunker, the session chunker, and the embedder behave the same
//! way. Rather than a hand-maintained version constant that someone has to
//! remember to bump, this script hashes those source files and exports the
//! digest as `ONESEARCH_CHUNK_DIGEST`, which `search::index::persist` folds
//! into its configuration hash. Changing any of those files changes the digest
//! and discards every existing snapshot.
//!
//! The scope is deliberately narrow: ranking, the CLI and query code can change
//! without invalidating caches, since none of it affects stored chunks or
//! vectors. The tokenizer is in scope because it decides the stored postings:
//! the snapshot records its *parameters*, not its behaviour.

use anyhow::{Context, Result};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

/// Files and directories that determine stored chunks, postings or embeddings.
///
/// `languages` is here because it owns the grammar table and chunk boundaries;
/// `lexical` because it builds the stored postings; `Cargo.lock` because a
/// grammar crate upgrade changes parsing without changing our source. Only
/// their parameters are recorded in the snapshot, not their behaviour, so a
/// source change must invalidate stored data. The session module is named twice:
/// its root file and its child directory, whose parser holds three of the four
/// log dialects.
const SOURCES: &[&str] = &[
    "Cargo.lock",
    "src/search/chunking",
    "src/search/embed",
    "src/search/index/bm25",
    "src/search/index/lexical.rs",
    "src/search/index/session.rs",
    "src/search/index/session",
    "src/search/languages.rs",
];

fn main() -> Result<()> {
    let manifest =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").context("reading CARGO_MANIFEST_DIR")?);

    let mut files = Vec::new();
    for source in SOURCES {
        let path = manifest.join(source);
        println!("cargo:rerun-if-changed={}", path.display());
        collect(&path, &mut files)?;
    }
    files.sort();

    let mut hasher = blake3::Hasher::new();
    for file in &files {
        // Hash the relative path as well, so a rename invalidates even when the
        // bytes are identical.
        let name = file.strip_prefix(&manifest).unwrap_or(file);
        hasher.update(name.to_string_lossy().as_bytes());
        let contents = fs::read(file).with_context(|| format!("reading {}", file.display()))?;
        hasher.update(contents.as_slice());
        println!("cargo:rerun-if-changed={}", file.display());
    }

    println!(
        "cargo:rustc-env=ONESEARCH_CHUNK_DIGEST={}",
        hasher.finalize().to_hex()
    );
    Ok(())
}

/// Collect every regular file at or under `path`, depth-first.
fn collect(path: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if path.is_dir() {
        let entries = fs::read_dir(path).with_context(|| format!("reading {}", path.display()))?;
        for entry in entries {
            let entry = entry.with_context(|| format!("reading an entry in {}", path.display()))?;
            collect(&entry.path(), out)?;
        }
    } else {
        out.push(path.to_path_buf());
    }
    Ok(())
}
