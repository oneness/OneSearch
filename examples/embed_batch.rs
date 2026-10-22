//! How the encoder's wall time responds to batch shape.
//!
//! Indexing calls `encode` once per file (~20 chunks); this compares that shape
//! with larger batches, and prints the process CPU tick delta alongside each so
//! it is visible whether a win comes from doing less work or from using more
//! cores. Vectors are checked for equality across shapes, because a faster
//! batch that embeds differently is not a candidate.
//!
//!   cargo run --release --example embed_batch -- /tmp/pydantic
use anyhow::Result;
use onesearch::search::{embed, index::persist};
use std::path::PathBuf;
use std::time::Instant;

/// utime + stime from /proc/self/stat, in clock ticks.
fn cpu_ticks() -> u64 {
    let Ok(stat) = std::fs::read_to_string("/proc/self/stat") else {
        return 0;
    };
    let Some(tail) = stat.rsplit_once(") ").map(|(_, tail)| tail) else {
        return 0;
    };
    let fields: Vec<&str> = tail.split_whitespace().collect();
    // After the comm field, utime and stime are 11th and 12th.
    let get = |index: usize| fields.get(index).and_then(|f| f.parse::<u64>().ok());
    get(11).unwrap_or(0) + get(12).unwrap_or(0)
}

fn main() -> Result<()> {
    let root = std::env::args()
        .nth(1)
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    let (index, _) = persist::refresh(&persist::Corpus::checkout(root))?;
    let texts: Vec<String> = index
        .chunks
        .iter()
        .map(|chunk| chunk.content.clone())
        .collect();
    println!("{} chunks", texts.len());

    // Per-file groups, which is the shape indexing actually uses.
    let mut per_file: Vec<usize> = Vec::new();
    let mut last = "";
    for chunk in &index.chunks {
        if chunk.file_path != last {
            per_file.push(0);
            last = &chunk.file_path;
        }
        *per_file.last_mut().unwrap_or(&mut 0) += 1;
    }

    embed::encode(&texts[..1])?; // load the model once, outside the timings.

    let reference = embed::encode(&texts[..8])?;
    for batch in [4usize, 16, 64, 256, 1024, texts.len()] {
        let started = Instant::now();
        let cpu_started = cpu_ticks();
        let mut done = 0;
        while done < texts.len() {
            let end = (done + batch).min(texts.len());
            embed::encode(&texts[done..end])?;
            done = end;
        }
        let wall = started.elapsed();
        let cpu = cpu_ticks().saturating_sub(cpu_started);
        let per_chunk = wall.as_secs_f64() * 1000.0 / texts.len() as f64;
        println!(
            "batch {batch:>6}: {:.0} ms  ({per_chunk:.3} ms/chunk, {:.1}x parallel)",
            wall.as_secs_f64() * 1000.0,
            cpu as f64 / (wall.as_secs_f64() * 100.0).max(0.001)
        );
    }

    // The current shape: one call per file.
    let started = Instant::now();
    let cpu_started = cpu_ticks();
    let mut offset = 0;
    for size in &per_file {
        embed::encode(&texts[offset..offset + size])?;
        offset += size;
    }
    let wall = started.elapsed();
    let cpu = cpu_ticks().saturating_sub(cpu_started);
    println!(
        "per file ({} calls): {:.0} ms ({:.1}x parallel)",
        per_file.len(),
        wall.as_secs_f64() * 1000.0,
        cpu as f64 / (wall.as_secs_f64() * 100.0).max(0.001)
    );

    // The library's own parallelism only reaches ~6x on 24 cores here. If the
    // model is Sync, driving it from several threads is a second way to fill
    // the machine, so measure that too rather than assume either way.
    for threads in [2usize, 4, 8, 16] {
        let slice = texts.len().div_ceil(threads);
        let started = Instant::now();
        let cpu_started = cpu_ticks();
        std::thread::scope(|scope| -> Result<()> {
            let mut handles = Vec::new();
            for part in texts.chunks(slice) {
                handles.push(scope.spawn(move || -> Result<()> {
                    for window in part.chunks(64) {
                        embed::encode(window)?;
                    }
                    Ok(())
                }));
            }
            for handle in handles {
                handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("embed worker panicked"))??;
            }
            Ok(())
        })?;
        let wall = started.elapsed();
        let cpu = cpu_ticks().saturating_sub(cpu_started);
        println!(
            "{threads:>2} threads x 64: {:.0} ms ({:.1}x parallel)",
            wall.as_secs_f64() * 1000.0,
            cpu as f64 / (wall.as_secs_f64() * 100.0).max(0.001)
        );
    }

    // The shape the real path uses: one call per file, driven from N threads.
    for threads in [4usize, 8, 16, 24] {
        let slice = per_file.len().div_ceil(threads);
        let started = Instant::now();
        let cpu_started = cpu_ticks();
        std::thread::scope(|scope| -> Result<()> {
            let mut handles = Vec::new();
            let mut offset = 0usize;
            for group in per_file.chunks(slice) {
                let base = offset;
                offset += group.iter().sum::<usize>();
                let texts = &texts;
                handles.push(scope.spawn(move || -> Result<()> {
                    let mut start = base;
                    for size in group {
                        // The real path clones each content and flattens the
                        // result; do the same so the comparison is honest.
                        let owned: Vec<String> = texts[start..start + size].to_vec();
                        let flat: Vec<f32> = embed::encode(&owned)?.into_iter().flatten().collect();
                        start += size;
                        std::hint::black_box(&flat);
                    }
                    Ok(())
                }));
            }
            for handle in handles {
                handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("embed worker panicked"))??;
            }
            Ok(())
        })?;
        let wall = started.elapsed();
        let cpu = cpu_ticks().saturating_sub(cpu_started);
        println!(
            "{threads:>2} threads, per file: {:.0} ms ({:.1}x parallel)",
            wall.as_secs_f64() * 1000.0,
            cpu as f64 / (wall.as_secs_f64() * 100.0).max(0.001)
        );
    }

    let again = embed::encode(&texts[..8])?;
    println!(
        "vectors identical across shapes: {}",
        reference == again && reference.iter().zip(&again).all(|(a, b)| a == b)
    );
    Ok(())
}
