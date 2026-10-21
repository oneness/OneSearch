//! Configuration for the transcription front end: a checked-in corpus for the
//! hermetic relevance suite.

/// Which transcription backend to use.
///
/// `Remote` sends audio to the configured endpoint; `Local` keeps it on the
/// machine. The choice is stored rather than derived because the two paths have
/// different failure modes, and a user may want to pin one for a whole session.
#[derive(Debug, Clone)]
pub enum TranscriptionBackendChoice {
    Local,
    Remote,
}

/// Runtime configuration for the front end.
///
/// Everything a run needs, resolved once at startup so the hot path never
/// touches the environment or the filesystem to decide how to behave. Defaults
/// come from `Config::default`; the CLI overrides them field by field.
pub struct Config {
    pub backend: TranscriptionBackendChoice,
    pub model_path: std::path::PathBuf,
    pub retries: u32,
}
