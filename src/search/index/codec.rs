//! Compact on-disk snapshot format.
//!
//! The cache is a per-file snapshot of chunks and embeddings: large (hundreds
//! of megabytes on a big repository) and read on every start, so it is stored
//! as length-prefixed little-endian records instead of JSON. Nothing here is
//! self-describing; `FORMAT_VERSION` and the trailing checksum guard against
//! reading a snapshot written by a different build.
//!
//! Layout: magic, format version, configuration hash, root path, then one
//! record per file (key, size, mtime, chunks, embeddings), then a body hash.
//! `Chunk.file_path` is not stored: it always equals the file key.

use super::bm25::Bm25Snapshot;
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// The first eight bytes of every snapshot: a **signature, not a version**.
///
/// It answers "is this file one of ours?" for a person running `head -c 8` on a
/// 276 MB blob, and for `decode` before it reads anything as a length. The
/// format version is the separate `FORMAT_VERSION` field behind it, and is the
/// only thing that decides compatibility — an earlier value ended in `001`,
/// which read like a version beside a version field that said something else.
pub const MAGIC: &[u8; 8] = b"ONSEARCH";
/// Bump whenever the record layout or the meaning of a stored field changes.
pub const FORMAT_VERSION: u32 = 3;
pub const EMBEDDING_DIM: usize = 256;
const CHECKSUM_BYTES: usize = 32;

#[derive(Debug, Clone, Default)]
pub struct FileEntry {
    pub size: u64,
    pub mtime_ns: u128,
    pub chunks: Vec<StoredChunk>,
    /// Flat `chunks.len() * EMBEDDING_DIM` row-major, which avoids one heap
    /// allocation per chunk.
    pub vectors: Vec<f32>,
}

#[derive(Debug, Clone, Default)]
pub struct StoredChunk {
    pub content: String,
    pub start_line: u32,
    pub end_line: u32,
    pub language: Option<String>,
    /// Set for a chunk that came from a `#[cfg(test)]` block; see [`crate::search::types::Chunk`].
    pub is_test: bool,
}

#[derive(Debug, Default)]
pub struct Snapshot {
    pub config_hash: u64,
    pub root: PathBuf,
    pub files: BTreeMap<String, FileEntry>,
    /// The lexical index, when the snapshot carries one. `policy` names the
    /// settings it was built under, because those change which terms exist and
    /// so cannot be recovered from the chunks; a policy mismatch means rebuild.
    pub lexical: Option<LexicalRecord>,
}

#[derive(Debug, Default, Clone)]
pub struct LexicalRecord {
    pub policy: String,
    pub index: Bm25Snapshot,
}

impl FileEntry {
    pub fn vector_count(&self) -> usize {
        if self.vectors.is_empty() {
            0
        } else {
            self.vectors.len() / EMBEDDING_DIM
        }
    }

    pub fn is_consistent(&self) -> bool {
        self.chunks.len() == self.vector_count()
    }

    pub fn vector(&self, index: usize) -> &[f32] {
        let start = index * EMBEDDING_DIM;
        &self.vectors[start..start + EMBEDDING_DIM]
    }
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put_u32(out, bytes.len() as u32);
    out.extend_from_slice(bytes);
}

fn put_str(out: &mut Vec<u8>, value: &str) {
    put_bytes(out, value.as_bytes());
}

fn put_option_str(out: &mut Vec<u8>, value: Option<&str>) {
    match value {
        Some(value) => {
            out.push(1);
            put_str(out, value);
        }
        None => out.push(0),
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self
            .position
            .checked_add(count)
            .context("snapshot offset overflow")?;
        if end > self.bytes.len() {
            bail!("snapshot is truncated");
        }
        let slice = &self.bytes[self.position..end];
        self.position = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.position
    }

    /// Reject a declared record count unless even its smallest possible
    /// encoding fits in the unconsumed snapshot body. This check must happen
    /// before using the count for allocation or iteration.
    fn ensure_count_fits(&self, count: usize, minimum_record_bytes: usize) -> Result<()> {
        let required = count
            .checked_mul(minimum_record_bytes)
            .context("snapshot record count overflow")?;
        if required > self.remaining() {
            bail!("snapshot record count exceeds remaining data");
        }
        Ok(())
    }

    fn u32(&mut self) -> Result<u32> {
        let bytes: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid snapshot u32"))?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn u64(&mut self) -> Result<u64> {
        let bytes: [u8; 8] = self
            .take(8)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid snapshot u64"))?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn u128(&mut self) -> Result<u128> {
        let bytes: [u8; 16] = self
            .take(16)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid snapshot u128"))?;
        Ok(u128::from_le_bytes(bytes))
    }

    fn string(&mut self) -> Result<String> {
        let length = self.u32()? as usize;
        let bytes = self.take(length)?;
        String::from_utf8(bytes.to_vec()).context("snapshot string is not UTF-8")
    }

    fn option_string(&mut self) -> Result<Option<String>> {
        Ok(if self.u8()? == 0 {
            None
        } else {
            Some(self.string()?)
        })
    }
}

/// Serialize a snapshot into `out`, appending a checksum of everything before
/// it. Takes the parts rather than an owned `Snapshot` so callers can write and
/// then hand the entries to the in-memory index without copying.
pub fn encode(
    config_hash: u64,
    root: &Path,
    files: &BTreeMap<String, FileEntry>,
    lexical: Option<&LexicalRecord>,
    out: &mut Vec<u8>,
) {
    out.extend_from_slice(MAGIC);
    put_u32(out, FORMAT_VERSION);
    put_u64(out, config_hash);
    put_str(out, &root.to_string_lossy());
    put_u32(out, files.len() as u32);
    for (key, entry) in files {
        put_str(out, key);
        put_u64(out, entry.size);
        out.extend_from_slice(&entry.mtime_ns.to_le_bytes());
        put_u32(out, entry.chunks.len() as u32);
        for chunk in &entry.chunks {
            put_u32(out, chunk.start_line);
            put_u32(out, chunk.end_line);
            put_option_str(out, chunk.language.as_deref());
            out.push(u8::from(chunk.is_test));
            put_str(out, &chunk.content);
        }
        put_u32(out, (entry.vectors.len() / EMBEDDING_DIM) as u32);
        for value in &entry.vectors {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
    match lexical {
        Some(record) => {
            put_u32(out, 1);
            put_str(out, &record.policy);
            let index = &record.index;
            put_u32(out, index.terms.len() as u32);
            for term in &index.terms {
                put_str(out, term);
            }
            put_u32(out, index.postings.len() as u32);
            for (document, frequency) in &index.postings {
                put_u32(out, *document);
                put_u32(out, *frequency);
            }
            put_u32(out, index.starts.len() as u32);
            for start in &index.starts {
                put_u32(out, *start);
            }
            put_u32(out, index.lengths.len() as u32);
            for length in &index.lengths {
                put_u32(out, *length);
            }
            put_u64(out, index.total_length);
        }
        None => put_u32(out, 0),
    }
    let checksum = blake3::hash(out);
    out.extend_from_slice(checksum.as_bytes());
}

pub fn decode(bytes: &[u8]) -> Result<Snapshot> {
    if bytes.len() < CHECKSUM_BYTES + MAGIC.len() {
        bail!("snapshot is too small to be valid");
    }
    // The signature is checked before the checksum so that a file which is not
    // ours at all — a stray copy, a wrong format — is reported as exactly that.
    // Checking the checksum first made every foreign file look corrupted, which
    // sends a reader looking for the wrong problem.
    if &bytes[..MAGIC.len()] != MAGIC {
        bail!("not an OneSearch snapshot");
    }
    let (body, checksum) = bytes.split_at(bytes.len() - CHECKSUM_BYTES);
    if blake3::hash(body).as_bytes() != checksum {
        bail!("snapshot checksum mismatch");
    }
    let mut cursor = Cursor::new(body);
    cursor.take(MAGIC.len())?;
    let version = cursor.u32()?;
    if version != FORMAT_VERSION {
        bail!("snapshot format version {version} != {FORMAT_VERSION}");
    }
    let config_hash = cursor.u64()?;
    let root = PathBuf::from(cursor.string()?);
    let file_count = cursor.u32()? as usize;
    // A file record needs at least a zero-length key, size, mtime, and chunk
    // count (4 + 8 + 16 + 4 bytes). Bound before iterating the declared count.
    cursor.ensure_count_fits(file_count, 32)?;
    let mut files = BTreeMap::new();
    for _ in 0..file_count {
        let key = cursor.string()?;
        let size = cursor.u64()?;
        let mtime_ns = cursor.u128()?;
        let chunk_count = cursor.u32()? as usize;
        // Each chunk requires two line numbers, an option tag, a flag, and an
        // empty content-length prefix at minimum. Avoid reserving from unchecked
        // data.
        cursor.ensure_count_fits(chunk_count, 14)?;
        let mut chunks = Vec::with_capacity(chunk_count);
        for _ in 0..chunk_count {
            let start_line = cursor.u32()?;
            let end_line = cursor.u32()?;
            let language = cursor.option_string()?;
            let is_test = cursor.u8()? != 0;
            let content = cursor.string()?;
            chunks.push(StoredChunk {
                content,
                start_line,
                end_line,
                language,
                is_test,
            });
        }
        let vector_count = cursor.u32()? as usize;
        let vector_values = vector_count
            .checked_mul(EMBEDDING_DIM)
            .context("snapshot vector count overflow")?;
        let vector_bytes = vector_values
            .checked_mul(std::mem::size_of::<f32>())
            .context("snapshot vector byte count overflow")?;
        if vector_bytes > cursor.remaining() {
            bail!("snapshot vector count exceeds remaining data");
        }
        let mut vectors = Vec::with_capacity(vector_values);
        for _ in 0..vector_values {
            let value: [u8; 4] = cursor
                .take(4)?
                .try_into()
                .map_err(|_| anyhow::anyhow!("invalid snapshot f32"))?;
            vectors.push(f32::from_le_bytes(value));
        }
        let entry = FileEntry {
            size,
            mtime_ns,
            chunks,
            vectors,
        };
        // The index is built by zipping chunks onto vector rows, so a stored
        // count that disagrees with the chunk count silently misaligns every
        // later chunk. `reusable` checks this too, but only for entries it is
        // offered — the read path must not hand out an inconsistent entry at all.
        if !entry.is_consistent() {
            bail!(
                "snapshot entry {key:?} has {} chunks but {} vectors",
                entry.chunks.len(),
                entry.vector_count()
            );
        }
        files.insert(key, entry);
    }
    let lexical = match cursor.u32()? {
        0 => None,
        _ => Some(decode_lexical(&mut cursor)?),
    };
    Ok(Snapshot {
        config_hash,
        root,
        files,
        lexical,
    })
}

/// The lexical section: term text, grouped postings, ranges, and lengths.
fn decode_lexical(cursor: &mut Cursor<'_>) -> Result<LexicalRecord> {
    let policy = cursor.string()?;
    let term_count = cursor.u32()? as usize;
    cursor.ensure_count_fits(term_count, 4)?;
    let mut terms = Vec::with_capacity(term_count);
    for _ in 0..term_count {
        terms.push(cursor.string()?);
    }
    let posting_count = cursor.u32()? as usize;
    cursor.ensure_count_fits(posting_count, 8)?;
    let mut postings = Vec::with_capacity(posting_count);
    for _ in 0..posting_count {
        let document = cursor.u32()?;
        let frequency = cursor.u32()?;
        postings.push((document, frequency));
    }
    let start_count = cursor.u32()? as usize;
    cursor.ensure_count_fits(start_count, 4)?;
    let mut starts = Vec::with_capacity(start_count);
    for _ in 0..start_count {
        starts.push(cursor.u32()?);
    }
    let length_count = cursor.u32()? as usize;
    cursor.ensure_count_fits(length_count, 4)?;
    let mut lengths = Vec::with_capacity(length_count);
    for _ in 0..length_count {
        lengths.push(cursor.u32()?);
    }
    let total_length = cursor.u64()?;
    Ok(LexicalRecord {
        policy,
        index: Bm25Snapshot {
            terms,
            starts,
            postings,
            lengths,
            total_length,
        },
    })
}

/// Write a snapshot atomically: a unique temporary file, then a rename.
///
/// The file holds indexed source text and session conversation, so it is made
/// owner-only, and so is the directory it lands in: a cache every account on the
/// machine can read would expose conversations the log showed to one. The modes
/// are best effort — a filesystem that will not take them still gets the file.
pub fn write(
    path: &Path,
    config_hash: u64,
    root: &Path,
    files: &BTreeMap<String, FileEntry>,
    lexical: Option<&LexicalRecord>,
) -> Result<()> {
    let mut bytes = Vec::with_capacity(1 << 20);
    encode(config_hash, root, files, lexical, &mut bytes);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        owner_only(parent);
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let tmp = path.with_extension(format!("{}.{}.tmp", std::process::id(), nonce));
    let result = (|| -> Result<()> {
        let mut file =
            std::fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
        // Best effort, deliberately: a filesystem that will not take the mode
        // must not cost the index its cache. The bytes are the same either way.
        let _ = file.set_permissions(owner_only_mode());
        file.write_all(&bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// The mode a snapshot gets: read and write by the owner alone.
#[cfg(unix)]
fn owner_only_mode() -> std::fs::Permissions {
    use std::os::unix::fs::PermissionsExt;
    std::fs::Permissions::from_mode(0o600)
}

#[cfg(not(unix))]
fn owner_only_mode() -> std::fs::Permissions {
    std::fs::Permissions::default()
}

/// Tighten a directory to owner-only, ignoring a platform that cannot.
fn owner_only(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = dir;
}

pub fn read(path: &Path) -> Result<Snapshot> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .read_to_end(&mut bytes)?;
    decode(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::index::bm25::Bm25Index;

    fn sample() -> (u64, PathBuf, BTreeMap<String, FileEntry>) {
        let mut files = BTreeMap::new();
        files.insert(
            "src/lib.rs".to_string(),
            FileEntry {
                size: 42,
                mtime_ns: 1_700_000_000_000_000_001,
                chunks: vec![StoredChunk {
                    content: "fn main() {}".into(),
                    start_line: 1,
                    end_line: 1,
                    language: Some("rs".into()),
                    is_test: false,
                }],
                vectors: vec![0.5; EMBEDDING_DIM],
            },
        );
        files.insert(
            "session/day.jsonl".to_string(),
            FileEntry {
                size: 7,
                mtime_ns: 1,
                chunks: vec![StoredChunk {
                    content: "User: hi".into(),
                    start_line: 3,
                    end_line: 3,
                    language: None,
                    is_test: false,
                }],
                vectors: vec![0.25; EMBEDDING_DIM],
            },
        );
        (99, PathBuf::from("/tmp/repo"), files)
    }

    fn rewrite_checksum(bytes: &mut [u8]) {
        let body_len = bytes.len() - CHECKSUM_BYTES;
        let checksum = blake3::hash(&bytes[..body_len]);
        bytes[body_len..].copy_from_slice(checksum.as_bytes());
    }

    fn write_u32_at(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn rejects_implausible_counts_before_allocating() {
        // Keep the deliberately malformed count from being interpreted as a
        // plausible empty-vector file record after consuming the next fields.
        let (config_hash, root, mut files) = sample();
        files.remove("session/day.jsonl");
        let mut bytes = Vec::new();
        encode(config_hash, &root, &files, None, &mut bytes);
        let root_len = root.to_string_lossy().len();
        let file_count_offset = 8 + 4 + 8 + 4 + root_len;
        let mut bad_file_count = bytes.clone();
        write_u32_at(&mut bad_file_count, file_count_offset, u32::MAX);
        rewrite_checksum(&mut bad_file_count);
        assert!(decode(&bad_file_count).is_err());

        let key_len = "src/lib.rs".len();
        let chunk_count_offset = file_count_offset + 4 + 4 + key_len + 8 + 16;
        let mut bad_chunk_count = bytes.clone();
        write_u32_at(&mut bad_chunk_count, chunk_count_offset, u32::MAX);
        rewrite_checksum(&mut bad_chunk_count);
        assert!(decode(&bad_chunk_count).is_err());

        let chunk_content = "fn main() {}";
        let vector_count_offset = chunk_count_offset
            + 4
            + 4 // start and end line
            + 1
            + 4
            + 2 // Some("rs")
            + 4
            + chunk_content.len();
        let mut bad_vector_count = bytes;
        write_u32_at(&mut bad_vector_count, vector_count_offset, u32::MAX);
        rewrite_checksum(&mut bad_vector_count);
        assert!(decode(&bad_vector_count).is_err());
    }

    #[test]
    fn the_lexical_section_survives_a_round_trip() {
        let (hash, root, files) = sample();
        let mut index = Bm25Index::default();
        index.add(0, "fn first() { to_camel() }");
        let record = LexicalRecord {
            policy: "path_terms=true|emphasis=3".to_owned(),
            index: index.snapshot(),
        };
        let mut bytes = Vec::new();
        encode(hash, &root, &files, Some(&record), &mut bytes);
        let decoded = decode(&bytes).unwrap();
        let stored = decoded.lexical.expect("the lexical section was written");
        assert_eq!(stored.policy, record.policy);
        assert_eq!(stored.index.terms, record.index.terms);
        assert_eq!(stored.index.starts, record.index.starts);
        assert_eq!(stored.index.postings, record.index.postings);
        assert_eq!(stored.index.lengths, record.index.lengths);
        assert_eq!(stored.index.total_length, record.index.total_length);
    }

    #[test]
    fn round_trips() {
        let (config_hash, root, files) = sample();
        let mut bytes = Vec::new();
        encode(config_hash, &root, &files, None, &mut bytes);
        let decoded = decode(&bytes).unwrap();
        assert_eq!(decoded.config_hash, 99);
        assert_eq!(decoded.root, PathBuf::from("/tmp/repo"));
        let entry = &decoded.files["src/lib.rs"];
        assert_eq!(entry.size, 42);
        assert_eq!(entry.mtime_ns, 1_700_000_000_000_000_001);
        assert_eq!(entry.chunks[0].content, "fn main() {}");
        assert_eq!(entry.chunks[0].language.as_deref(), Some("rs"));
        assert_eq!(entry.vector(0).len(), EMBEDDING_DIM);
        assert!(entry.is_consistent());
        let session = &decoded.files["session/day.jsonl"];
        assert!(session.chunks[0].language.is_none());
        assert_eq!(session.vector_count(), 1);
        assert!(session.is_consistent());
    }

    #[test]
    fn rejects_an_entry_whose_vector_count_does_not_match_its_chunks() {
        // Misaligned rows are not corruption the checksum can see: encode writes
        // whatever counts it is given, and every later chunk would shift by one.
        for vectors in [EMBEDDING_DIM * 2, EMBEDDING_DIM / 2] {
            let (config_hash, root, _) = sample();
            let mut files = BTreeMap::new();
            files.insert(
                "src/lib.rs".to_string(),
                FileEntry {
                    size: 1,
                    mtime_ns: 1,
                    chunks: vec![StoredChunk {
                        content: "fn main() {}".into(),
                        start_line: 1,
                        end_line: 1,
                        language: Some("rs".into()),
                        is_test: false,
                    }],
                    vectors: vec![0.5; vectors],
                },
            );
            let mut bytes = Vec::new();
            encode(config_hash, &root, &files, None, &mut bytes);
            assert!(decode(&bytes).is_err(), "{vectors} values for 1 chunk");
        }
    }

    /// A file that is not ours should be reported as not ours. Checking the
    /// checksum first made every foreign file look corrupted instead.
    #[test]
    fn a_foreign_file_is_named_as_such_rather_than_as_corruption() {
        let foreign =
            b"{\"version\":\"x\",\"note\":\"not a snapshot, but long enough to have a header\"}";
        assert!(foreign.len() > CHECKSUM_BYTES + MAGIC.len());
        let error = decode(foreign).unwrap_err().to_string();
        assert!(error.contains("not an OneSearch snapshot"), "{error}");

        let (config_hash, root, files) = sample();
        let mut wrong_signature = Vec::new();
        encode(config_hash, &root, &files, None, &mut wrong_signature);
        wrong_signature[0] ^= 0xff;
        let error = decode(&wrong_signature).unwrap_err().to_string();
        assert!(error.contains("not an OneSearch snapshot"), "{error}");

        // Corruption after the signature is still reported as corruption.
        let mut corrupted = Vec::new();
        encode(config_hash, &root, &files, None, &mut corrupted);
        let middle = corrupted.len() / 2;
        corrupted[middle] ^= 0xff;
        let error = decode(&corrupted).unwrap_err().to_string();
        assert!(error.contains("checksum mismatch"), "{error}");
    }

    #[test]
    fn rejects_corruption_and_other_formats() {
        let (config_hash, root, files) = sample();
        let mut bytes = Vec::new();
        encode(config_hash, &root, &files, None, &mut bytes);
        let mut flipped = bytes.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 0xff;
        assert!(decode(&flipped).is_err());
        assert!(decode(b"{\"version\":\"x\"}").is_err());
        assert!(decode(&bytes[..bytes.len() / 2]).is_err());
    }

    /// The snapshot holds indexed source text and session conversation, so it is
    /// the owner's: a cache the rest of the machine can read would expose a
    /// conversation the log showed to one person.
    #[cfg(unix)]
    #[test]
    fn a_written_snapshot_and_its_directory_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache").join("snapshot.osb");
        let (config_hash, root, files) = sample();
        write(&path, config_hash, &root, &files, None).unwrap();

        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600, "the snapshot");
        assert_eq!(mode(path.parent().unwrap()), 0o700, "its directory");
    }
}
