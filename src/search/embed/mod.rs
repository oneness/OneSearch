//! The Model2Vec wrapper: model name, revision pin, and encoding.

use crate::search::index::codec::EMBEDDING_DIM;
use anyhow::{anyhow, ensure, Result};
use model2vec_rs::model::StaticModel;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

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
static LOAD: Mutex<()> = Mutex::new(());

/// The model, loaded once per process.
///
/// `local` is `Config::model_path`: a directory to load instead of the Hub
/// repository. It is a parameter rather than an environment read because the
/// path is also part of the cache identity, and one knob read in two places is
/// one place to get it wrong.
///
/// The **first** successful load wins for the life of the process, whatever a
/// later call asks for: a static embedding model is a table lookup, and a
/// process that re-loaded it per index would pay the model for every corpus.
pub fn model(local: Option<&Path>) -> Result<&'static StaticModel> {
    if let Some(model) = MODEL.get() {
        return Ok(model);
    }
    // A cold Hub cache rejects concurrent downloads of the same blob, and
    // several tests (or queries) can reach this line at once.
    let _guard = LOAD
        .lock()
        .map_err(|_| anyhow!("model load lock poisoned"))?;
    if let Some(model) = MODEL.get() {
        return Ok(model);
    }
    let loaded = match local {
        Some(path) => StaticModel::from_pretrained(path, None, None, None)?,
        None => StaticModel::from_pretrained(MODEL_NAME, None, None, None)?,
    };
    let _ = MODEL.set(loaded);
    let Some(model) = MODEL.get() else {
        anyhow::bail!("embedding model initialization failed");
    };
    Ok(model)
}

pub fn encode(texts: &[String], local: Option<&Path>) -> Result<Vec<Vec<f32>>> {
    let vectors = model(local)?.encode(texts);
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

/// One encoder a search or build can carry, so tests can inject vectors without
/// loading the model. Production uses [`encode`] through [`encoder`].
pub type Encoder = Arc<dyn Fn(&[String]) -> Result<Vec<Vec<f32>>> + Send + Sync>;

/// The production encoder, bound to this configuration's model path.
pub fn encoder(local: Option<PathBuf>) -> Encoder {
    Arc::new(move |texts: &[String]| encode(texts, local.as_deref()))
}
