//! Typed errors for `reader-runtime`.

use std::path::PathBuf;
use thiserror::Error;

/// Result alias using [`RuntimeError`].
pub type Result<T> = std::result::Result<T, RuntimeError>;

/// Actionable error raised by runtime inspection, download, verification, or repair.
#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("Unsupported TTS engine {0:?}")]
    UnsupportedEngine(String),

    #[error("Unsupported device {device:?} for engine {engine:?}: {reason}")]
    UnsupportedDevice {
        engine: String,
        device: String,
        reason: String,
    },

    #[error("Unsupported platform for {engine}: {reason}")]
    UnsupportedPlatform { engine: String, reason: String },

    #[error("Invalid manifest: {0}")]
    InvalidManifest(String),

    #[error("Untrusted download or redirect URL rejected: {0}")]
    UntrustedUrl(String),

    #[error("Unsafe path rejected: {0}")]
    UnsafePath(String),

    #[error(
        "Insufficient disk space at {path}: need {required_bytes} bytes, only {available_bytes} bytes available"
    )]
    InsufficientDiskSpace {
        path: PathBuf,
        required_bytes: u64,
        available_bytes: u64,
    },

    #[error("Download failed for {artifact}: {reason}")]
    DownloadFailed { artifact: String, reason: String },

    #[error(
        "Downloaded size mismatch for {artifact}: expected {expected} bytes, got {actual} bytes"
    )]
    SizeMismatch {
        artifact: String,
        expected: u64,
        actual: u64,
    },

    #[error("SHA-256 mismatch for {artifact}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        artifact: String,
        expected: String,
        actual: String,
    },

    #[error("Unsafe or corrupted archive ({archive}): {reason}")]
    ArchiveUnsafe { archive: String, reason: String },

    #[error("Runtime or model lock busy for {engine}: another install/repair is active")]
    LockBusy { engine: String },

    #[error("Runtime installation/repair cancelled")]
    Cancelled,

    #[error("Python runtime probe failed for {engine}: {reason}")]
    RuntimeProbeFailed { engine: String, reason: String },

    #[error("Offline worker validation failed for {engine}: {reason}")]
    WorkerValidationFailed { engine: String, reason: String },

    #[error("Repair failed for {engine}: {reason}")]
    RepairFailed { engine: String, reason: String },

    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl RuntimeError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}
