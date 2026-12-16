#![cfg_attr(not(windows), allow(dead_code))]

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("PowerShell failed: {0}")]
    PowerShell(String),

    #[error("{0}")]
    Message(String),

    #[error("Installer exited with code {0}")]
    InstallerFailed(i32),

    #[error("Package manager exited with code {code}: {command}")]
    PackageManagerFailed { command: String, code: i32 },

    #[error("Could not create download directory {path}: {source}")]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl AppError {
    pub fn msg(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }
}

pub type AppResult<T> = Result<T, AppError>;
