//! Remote control of a bot fleet.
//!
//! The fleet implements [`Backend`]: one method per tool (`spawn_bot`, `set_goal`, `status`,
//! …, see [`tools`]) taking and returning JSON, plus a stream of log events. This crate puts
//! transports in front of it:
//!
//! - [`tcp`]: JSON lines over TCP (`{"id":1,"method":"status","params":{}}`), used by
//!   `soulbot ctl`; the method `subscribe` turns the connection into an event stream.
//! - [`http`]: `POST /rpc` (one call), `GET /events` (server-sent events), and the MCP
//!   streamable HTTP endpoint `POST /mcp` / `GET /mcp`.
//! - [`mcp`]: the Model Context Protocol (JSON-RPC 2.0) over stdio or HTTP; every method is
//!   an MCP tool.
//!
//! The listeners bind where they are told; the command line defaults to loopback addresses,
//! since the API can make bots run commands on a server.

pub mod http;
pub mod mcp;
pub mod tcp;
mod tools;

use std::future::Future;
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::broadcast;

pub use tools::{Tool, tools};

/// Most bytes of one request (line or HTTP body).
pub const MAX_REQUEST: usize = 1024 * 1024;

/// What the transports call.
pub trait Backend: Send + Sync + 'static {
    /// Runs a method (a tool name) with its parameters.
    fn call(
        &self,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value, String>> + Send;

    /// Log events of all bots (JSON objects with at least `bot`, `kind` and `text`).
    fn subscribe(&self) -> broadcast::Receiver<Arc<Value>>;
}

/// Whether a log event passes a subscription filter (`bot`, `kinds`, `contains`).
pub fn event_matches(event: &Value, filter: &Value) -> bool {
    if let Some(bot) = filter.get("bot").and_then(Value::as_str)
        && bot != "*"
        && event.get("bot").and_then(Value::as_str) != Some(bot)
    {
        return false;
    }
    if let Some(kinds) = filter.get("kinds").and_then(Value::as_array) {
        let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
        if !kinds.iter().any(|k| k.as_str() == Some(kind)) {
            return false;
        }
    }
    if let Some(text) = filter.get("contains").and_then(Value::as_str) {
        let t = event.get("text").and_then(Value::as_str).unwrap_or("");
        if !t.to_lowercase().contains(&text.to_lowercase()) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests;
