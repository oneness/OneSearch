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

use std::{
    env, fs,
    path::{Path, PathBuf},
};

/// Files and directories that determine stored chunks, postings or embeddings.
///
/// `index/bm25.rs` is here because the stored lexical index holds what its
/// tokenizer produced: `lexical_policy` records the parameters (`path_terms`,
/// `plain_emphasis`), but a change to the tokenizer *itself* — how a camelCase
/// name splits — would otherwise keep postings built by the old rules and reuse
/// them, while every query was tokenized by the new ones.
const SOURCES: &[&str] = &[
    "src/search/chunking",
    "src/search/embed",
    "src/search/index/bm25.rs",
    "src/search/index/session.rs",
];

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));

    let mut files = Vec::new();
    for source in SOURCES {
        let path = manifest.join(source);
        println!("cargo:rerun-if-changed={}", path.display());
        collect(&path, &mut files);
    }
    files.sort();

    let mut hasher = blake3::Hasher::new();
    for file in &files {
        // Hash the relative path as well, so a rename invalidates even when the
        // bytes are identical.
        let name = file.strip_prefix(&manifest).unwrap_or(file);
        hasher.update(name.to_string_lossy().as_bytes());
        let contents = fs::read(file).expect("reading hashed source");
        hasher.update(contents.as_slice());
        println!("cargo:rerun-if-changed={}", file.display());
    }

    println!(
        "cargo:rustc-env=ONESEARCH_CHUNK_DIGEST={}",
        hasher.finalize().to_hex()
    );
}

/// Collect every regular file at or under `path`, depth-first.
fn collect(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_dir() {
        let entries = fs::read_dir(path).expect("reading hashed directory");
        for entry in entries {
            collect(&entry.expect("hashed directory entry").path(), out);
        }
    } else {
        out.push(path.to_path_buf());
    }
}
