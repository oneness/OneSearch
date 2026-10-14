use anyhow::{ensure, Result};
use model2vec_rs::model::StaticModel;
use std::sync::OnceLock;

pub const MODEL_NAME: &str = "minishlab/potion-code-16M-v2";
static MODEL: OnceLock<StaticModel> = OnceLock::new();

pub fn model() -> Result<&'static StaticModel> {
    if let Some(model) = MODEL.get() {
        return Ok(model);
    }
    let loaded = StaticModel::from_pretrained(MODEL_NAME, None, None, None)?;
    let _ = MODEL.set(loaded);
    let Some(model) = MODEL.get() else {
        anyhow::bail!("embedding model initialization failed");
    };
    Ok(model)
}

pub fn encode(texts: &[String]) -> Result<Vec<Vec<f32>>> {
    let vectors = model()?.encode(texts);
    for vec in &vectors {
        ensure!(
            vec.len() == 256,
            "unexpected embedding dimension: {}",
            vec.len()
        );
    }
    Ok(vectors)
}
