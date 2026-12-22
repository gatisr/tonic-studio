//! Errors of a synthesis backend and the scheduler.

#[derive(Debug, thiserror::Error)]
pub enum SynthError {
    #[error("cancelled")]
    Cancelled,
    #[error("unknown voice '{0}'")]
    UnknownVoice(String),
    /// The engine is turned off in Settings (the message names it).
    #[error("{0}")]
    EngineDisabled(String),
    #[error("model is still loading")]
    NotReady,
    #[error("{0}")]
    InvalidInput(String),
    #[error("timed out")]
    Timeout,
    #[error("inference failed: {0}")]
    Backend(String),
    /// The backend lost its model (e.g. a worker process died): the scheduler unloads it, loads
    /// it again and re-runs the same job once; only a failed reload is stored (with the usual
    /// retry backoff), and a second loss reaches the caller.
    #[error("model lost: {0}")]
    ModelLost(String),
    #[error("not supported by this engine")]
    Unsupported,
}

impl From<ort::Error> for SynthError {
    fn from(e: ort::Error) -> Self {
        SynthError::Backend(e.to_string())
    }
}
