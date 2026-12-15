//! Optional, local-only MCP bridge for the native Studio.
//!
//! Nothing listens until the application explicitly calls [`serve`]. The default
//! server exposes metadata only; use [`serve_with_options`] for separately opted-in
//! text/control permissions. See the crate README for handler contracts and the
//! `reader-mcp` stdio adapter. This crate never opens books, databases or arbitrary
//! paths, starts Studio, sends network requests, or retries a handler invocation.

#[cfg(windows)]
pub mod maintenance;
mod protocol;
#[cfg(windows)]
mod windows;

use anyhow::Result;
use serde_json::Value;
#[cfg(windows)]
use std::sync::Arc;

pub use protocol::{Adapter, Permissions, tool_definitions};
#[cfg(windows)]
pub use windows::{Client, Server, pipe_name};

/// Maximum UTF-8 bytes per JSON line, excluding the newline.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
#[cfg(windows)]
pub(crate) type Handler = Arc<dyn Fn(&str, Value) -> Result<Value> + Send + Sync + 'static>;

/// An explicit call is the opt-in. Metadata permissions are the default.
/// Keep the returned server alive for as long as the bridge should be available.
#[cfg(windows)]
pub fn serve(
    handler: impl Fn(&str, Value) -> Result<Value> + Send + Sync + 'static,
) -> Result<Server> {
    serve_with_options(Permissions::default(), handler)
}

/// Opt in to text/control independently. The host must still enforce consent,
/// fresh scope, active edition, revision checks and uncertain-request policy.
#[cfg(windows)]
pub fn serve_with_options(
    permissions: Permissions,
    handler: impl Fn(&str, Value) -> Result<Value> + Send + Sync + 'static,
) -> Result<Server> {
    windows::start(permissions, Arc::new(handler))
}

#[cfg(not(windows))]
/// Windows named pipes are required. No fallback network listener is created.
pub struct Server;

#[cfg(not(windows))]
pub fn serve(
    _handler: impl Fn(&str, Value) -> Result<Value> + Send + Sync + 'static,
) -> Result<Server> {
    anyhow::bail!("The native MCP bridge requires Windows")
}

#[cfg(not(windows))]
pub fn serve_with_options(
    _permissions: Permissions,
    handler: impl Fn(&str, Value) -> Result<Value> + Send + Sync + 'static,
) -> Result<Server> {
    serve(handler)
}

#[cfg(windows)]
pub(crate) fn dispatch(
    permissions: Permissions,
    handler: &Handler,
    method: &str,
    params: Value,
) -> Result<Value> {
    let params = protocol::validate(permissions, method, params)?;
    handler(method, params)
}
