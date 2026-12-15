//! Pure script-analysis contracts shared by request builders and receipt validators.

pub mod analysis;
pub mod identities;
pub mod prompt;
pub mod reading;
pub mod reconcile;
pub mod segmentation;
pub mod translation;

mod boundaries;
pub use boundaries::disputed_sentences;
mod unicode;

pub use serde_json::{Map, Value};
/// Unicode case folding used by Python for persisted alias keys.
pub use unicode::casefold;
pub type Payload = Map<String, Value>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptError {
    pub code: &'static str,
    pub path: Option<String>,
    pub message: String,
}

impl ScriptError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            path: None,
            message: message.into(),
        }
    }

    pub(crate) fn at(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }
}

impl std::fmt::Display for ScriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(path) = &self.path {
            write!(f, "{path}: ")?;
        }
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for ScriptError {}

pub(crate) fn schema_error(error: serde_json::Error) -> ScriptError {
    ScriptError::new("schema", error.to_string())
}

// A required field whose value may explicitly be JSON null. `Option<T>` alone
// would also accept a missing field when deserializing a struct.
fn nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    serde::Deserialize::deserialize(deserializer)
}
