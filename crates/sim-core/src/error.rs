pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("yaml error: {0}")]
    Yaml(#[from] serde_yaml::Error),
    #[error("{0}")]
    Validation(#[from] ValidationError),
    #[error("runtime error: {0}")]
    Runtime(String),
    #[error("source error: {0}")]
    Source(String),
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{pointer}: {message}")]
pub struct ValidationError {
    pub pointer: String,
    pub message: String,
}

impl ValidationError {
    pub fn new(pointer: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            pointer: pointer.into(),
            message: message.into(),
        }
    }
}
