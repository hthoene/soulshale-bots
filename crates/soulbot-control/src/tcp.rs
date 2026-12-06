//! JSON lines over TCP.

use std::net::SocketAddr;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::{Backend, MAX_REQUEST, event_matches};

/// Serves until the listener fails.
pub async fn serve<B: Backend>(addr: SocketAddr, backend: Arc<B>) -> Result<(), String> {
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind {addr}: {e}"))?;
    loop {
        let (stream, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let backend = Arc::clone(&backend);
        tokio::spawn(async move {
            let (r, w) = stream.into_split();
            // A broken client only ends its own connection.
            let _ = handle(BufReader::new(r), w, backend).await;
        });
    }
}

/// Answers request lines until the client closes or subscribes.
pub async fn handle<B: Backend>(
    mut reader: impl AsyncBufReadExt + AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
    backend: Arc<B>,
) -> std::io::Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = (&mut reader)
            .take(MAX_REQUEST as u64)
            .read_line(&mut line)
            .await?;
        if n == 0 {
            return Ok(());
        }
        if line.trim().is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                write_line(&mut writer, &json!({"error": format!("bad request: {e}")})).await?;
                continue;
            }
        };
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
        if method == "subscribe" {
            write_line(&mut writer, &json!({"id": id, "result": "subscribed"})).await?;
            return stream_events(&mut writer, &*backend, &params).await;
        }
        let reply = match backend.call(method, params).await {
            Ok(result) => json!({"id": id, "result": result}),
            Err(error) => json!({"id": id, "error": error}),
        };
        write_line(&mut writer, &reply).await?;
    }
}

async fn stream_events<B: Backend>(
    writer: &mut (impl AsyncWrite + Unpin),
    backend: &B,
    filter: &Value,
) -> std::io::Result<()> {
    let mut rx = backend.subscribe();
    loop {
        match rx.recv().await {
            Ok(event) => {
                if event_matches(&event, filter) {
                    write_line(writer, &event).await?;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                write_line(
                    writer,
                    &json!({"kind": "lagged", "text": format!("{n} events dropped")}),
                )
                .await?;
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return Ok(()),
        }
    }
}

async fn write_line(w: &mut (impl AsyncWrite + Unpin), v: &Value) -> std::io::Result<()> {
    let mut s = v.to_string();
    s.push('\n');
    w.write_all(s.as_bytes()).await?;
    w.flush().await
}

/// One call against a running `soulbot serve`.
pub async fn call(addr: &str, method: &str, params: Value) -> Result<Value, String> {
    let stream = TcpStream::connect(addr)
        .await
        .map_err(|e| format!("connect {addr}: {e}"))?;
    let (r, mut w) = stream.into_split();
    write_line(
        &mut w,
        &json!({"id": 1, "method": method, "params": params}),
    )
    .await
    .map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(r);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .await
        .map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&line).map_err(|e| format!("bad reply: {e}"))?;
    match v.get("error") {
        Some(e) => Err(e.as_str().map_or_else(|| e.to_string(), str::to_owned)),
        None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
    }
}

/// Prints the event stream of a running `soulbot serve` until it closes.
pub async fn follow(addr: &str, filter: Value, mut each: impl FnMut(&Value)) -> Result<(), String> {
    let stream = TcpStream::connect(addr)
        .await
        .map_err(|e| format!("connect {addr}: {e}"))?;
    let (r, mut w) = stream.into_split();
    write_line(
        &mut w,
        &json!({"id": 1, "method": "subscribe", "params": filter}),
    )
    .await
    .map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(r).lines();
    while let Some(line) = lines.next_line().await.map_err(|e| e.to_string())? {
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            each(&v);
        }
    }
    Ok(())
}
