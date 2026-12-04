use thiserror::Error;

#[derive(Debug, Error)]
pub enum ShellError {
    #[error("syntax error: {0}")]
    Syntax(String),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("{path}: {source}")]
    Redirect {
        path: String,
        source: std::io::Error,
    },

    #[error("command not found: {0}")]
    CommandNotFound(String),

    #[error("{cmd}: {msg}")]
    Builtin { cmd: &'static str, msg: String },

    #[error("{0}")]
    Exec(String),
}

impl ShellError {
    /// Conventional shell exit status for this error.
    pub fn exit_status(&self) -> i32 {
        match self {
            ShellError::CommandNotFound(_) => 127,
            ShellError::Syntax(_) => 2,
            _ => 1,
        }
    }
}
