//! Build the project map and validate the citations in the mental model.
//!
//! The driver owns the module graph, the output format and the check. It links
//! the `onesearch` library so every fact it records is the constant the code
//! runs, not a regex over the source. The page itself is authored; this tool
//! never invents a sentence.
//!
//! `./project-map/generate` writes the artifact. `./project-map/generate --check`
//! validates `<!-- module/edge/fact -->` citations against a fresh map without
//! writing anything.

mod args;
mod artifact;
mod check;
mod graph;
mod model;

use args::parse_args;
use artifact::artifact_json;
use check::check_doc;
use graph::map;
use model::ROOT;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

fn run() -> Result<i32> {
    let args = parse_args()?;
    let map = map()?;
    let artifact = artifact_json(&map.modules, &map.edges, &map.facts, &map.settings);
    let doc_path = args
        .doc
        .map(|path| Path::new(ROOT).join(path))
        .unwrap_or_else(|| Path::new(ROOT).join(&map.settings.doc));

    if args.check {
        return Ok(
            if check_doc(&doc_path, &map.modules, &map.edges, &map.facts)? {
                0
            } else {
                1
            },
        );
    }
    if args.stdout {
        print!("{artifact}");
        return Ok(0);
    }

    let out = args
        .out
        .map(|path| Path::new(ROOT).join(path))
        .unwrap_or_else(|| Path::new(ROOT).join(&map.settings.artifact));
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    fs::write(&out, &artifact).with_context(|| format!("writing {}", out.display()))?;
    println!("wrote {}", out.strip_prefix(ROOT).unwrap_or(&out).display());
    println!(
        "{} modules, {} edges, {} facts",
        map.modules.len(),
        map.edges.len(),
        map.facts.len()
    );

    Ok(0)
}

fn main() -> Result<()> {
    std::process::exit(run()?);
}
