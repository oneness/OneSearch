//! JSON lines on stdin, embeddings on stdout; for vector-level comparison.
use std::io::{self, BufRead};

fn main() -> anyhow::Result<()> {
    for line in io::stdin().lock().lines() {
        let text: String = serde_json::from_str(&line?)?;
        let vector = onesearch::search::embed::encode(&[text])?.remove(0);
        println!("{}", serde_json::to_string(&vector)?);
    }
    Ok(())
}
