use crate::search::index::codec::EMBEDDING_DIM;
use anyhow::{ensure, Result};
use model2vec_rs::model::StaticModel;
use std::path::Path;
use std::sync::OnceLock;

pub const MODEL_NAME: &str = "minishlab/potion-code-16M-v2";

/// The Hub revision the retrieval baseline was recorded against.
///
/// `model2vec-rs` 0.3 takes no revision argument, so a repository name resolves
/// to whatever `main` points at today: a re-published model would silently
/// change every stored vector. This constant is the pin the baseline intends to
/// measure against, and `ONESEARCH_MODEL_PATH` is what makes it enforceable by
/// loading a local copy of that revision.
pub const MODEL_REVISION: &str = "e9d2a44ca6a05ac6685f3b23709ea57eb7352d5b";

/// `NAME@REVISION`, the model identity folded into the snapshot key.
pub fn identity() -> String {
    format!("{MODEL_NAME}@{MODEL_REVISION}")
}

static MODEL: OnceLock<StaticModel> = OnceLock::new();

/// Where the model comes from: a local directory when `ONESEARCH_MODEL_PATH` is
/// set, otherwise the Hub repository. An empty value is ignored, as for the
/// cache directory.
fn source() -> Option<std::ffi::OsString> {
    std::env::var_os("ONESEARCH_MODEL_PATH").filter(|path| !path.is_empty())
}

pub fn model() -> Result<&'static StaticModel> {
    if let Some(model) = MODEL.get() {
        return Ok(model);
    }
    let loaded = match source() {
        Some(path) => StaticModel::from_pretrained(Path::new(&path), None, None, None)?,
        None => StaticModel::from_pretrained(MODEL_NAME, None, None, None)?,
    };
    let _ = MODEL.set(loaded);
    let Some(model) = MODEL.get() else {
        anyhow::bail!("embedding model initialization failed");
    };
    Ok(model)
}

pub fn encode(texts: &[String]) -> Result<Vec<Vec<f32>>> {
    let vectors = model()?.encode(texts);
    for vec in &vectors {
        // The same constant the snapshot format stores rows by, so a model whose
        // width changed fails here instead of writing rows the reader cannot
        // align.
        ensure!(
            vec.len() == EMBEDDING_DIM,
            "unexpected embedding dimension: {} (snapshot rows are {EMBEDDING_DIM})",
            vec.len()
        );
    }
    Ok(vectors)
}
