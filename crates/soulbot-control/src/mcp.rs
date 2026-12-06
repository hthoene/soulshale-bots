//! The Model Context Protocol: JSON-RPC 2.0 with `initialize`, `tools/list`, `tools/call` and
//! `ping`. Log events are sent as `notifications/message` after a `subscribe` call (stdio)
//! or on the `GET /mcp` stream (HTTP).

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::{Backend, MAX_REQUEST, event_matches, tools};

/// The protocol revision answered when the client asks for an unknown one.
pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// Answers one JSON-RPC message; `None` for notifications. `subscribe` calls forward events
/// into `notify` when the transport has a channel for them.
pub async fn handle<B: Backend>(
    backend: &Arc<B>,
    msg: &Value,
    notify: Option<&mpsc::UnboundedSender<Value>>,
) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = match method {
        "initialize" => Ok(initialize(&params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools().iter().map(|t| json!({
            "name": t.name,
            "description": t.description,
            "inputSchema": t.schema,
        })).collect::<Vec<_>>()})),
        "tools/call" => Ok(call_tool(backend, &params, notify).await),
        "logging/setLevel" | "resources/list" | "prompts/list" => Ok(empty_list(method)),
        other => Err(json!({"code": -32601, "message": format!("method not found: {other}")})),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
    })
}

fn empty_list(method: &str) -> Value {
    match method {
        "resources/list" => json!({"resources": []}),
        "prompts/list" => json!({"prompts": []}),
        _ => json!({}),
    }
}

fn initialize(params: &Value) -> Value {
    let version = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .filter(|v| ["2024-11-05", "2025-03-26", "2025-06-18"].contains(v))
        .unwrap_or(PROTOCOL_VERSION);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}, "logging": {}},
        "serverInfo": {"name": "soulbot", "version": env!("CARGO_PKG_VERSION")},
        "instructions": "Seeded Minecraft Java test bots. spawn_bot connects bots, set_goal gives them goals (see goals), status/inventory/where/nearby/block_at/scan/line_of_sight/read_chat observe them, direct actions (walk_to, move, attack, use_item, place_block, break_block, click_slot, craft, …) control them step by step, wait_ticks/wait_until synchronise scripts with their ticks, set_reflexes switches reflexes, send_chat/run_command talk, run_compare checks two servers against each other. For full control: goal idle and reflexes off.",
    })
}

async fn call_tool<B: Backend>(
    backend: &Arc<B>,
    params: &Value,
    notify: Option<&mpsc::UnboundedSender<Value>>,
) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let result = if name == "subscribe" {
        match notify {
            Some(tx) => {
                forward_events(backend, args, tx.clone());
                Ok(json!("subscribed: events arrive as notifications/message"))
            }
            None => Ok(json!(
                "open GET /mcp (server-sent events) to receive events"
            )),
        }
    } else {
        backend.call(name, args).await
    };
    match result {
        Ok(v) => {
            let text = serde_json::to_string_pretty(&v).unwrap_or_default();
            let mut out = json!({"content": [{"type": "text", "text": text}], "isError": false});
            if v.is_object() {
                out["structuredContent"] = v;
            }
            out
        }
        Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
    }
}

/// Sends matching log events as `notifications/message` until the receiver is gone.
pub fn forward_events<B: Backend>(
    backend: &Arc<B>,
    filter: Value,
    tx: mpsc::UnboundedSender<Value>,
) {
    let mut rx = backend.subscribe();
    tokio::spawn(async move {
        loop {
            let event = match rx.recv().await {
                Ok(e) => e,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            if !event_matches(&event, &filter) {
                continue;
            }
            let n = json!({
                "jsonrpc": "2.0",
                "method": "notifications/message",
                "params": {"level": "info", "logger": "soulbot", "data": *event},
            });
            if tx.send(n).is_err() {
                return;
            }
        }
    });
}

/// MCP over stdin/stdout until stdin closes. Calls run concurrently; answers may come out
/// of order (they carry their ids).
pub async fn serve_stdio<B: Backend>(backend: Arc<B>) -> Result<(), String> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut out = tokio::io::stdout();
        while let Some(v) = rx.recv().await {
            let mut s = v.to_string();
            s.push('\n');
            if out.write_all(s.as_bytes()).await.is_err() || out.flush().await.is_err() {
                return;
            }
        }
    });
    let mut stdin = BufReader::new(tokio::io::stdin());
    let mut line = String::new();
    loop {
        line.clear();
        let n = (&mut stdin)
            .take(MAX_REQUEST as u64)
            .read_line(&mut line)
            .await
            .map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            let _ = tx.send(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}}));
            continue;
        };
        let backend = Arc::clone(&backend);
        let tx = tx.clone();
        tokio::spawn(async move {
            if let Some(reply) = handle(&backend, &msg, Some(&tx)).await {
                let _ = tx.send(reply);
            }
        });
    }
    drop(tx);
    let _ = writer.await;
    Ok(())
}
