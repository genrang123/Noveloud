//! Consent-checked chat completions and durable per-unit results for the native reader.

pub mod direct;
mod journal;
mod prompt;
mod repair;
mod schema;
mod syntax;
mod translation;
mod transport;

pub use journal::*;
pub use prompt::*;
pub use syntax::decode as decode_saved_json;
pub use translation::*;
pub use transport::*;
