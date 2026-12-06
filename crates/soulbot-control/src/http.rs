//! A small HTTP/1.1 server: `POST /rpc`, `GET /events`, `POST /mcp`, `GET /mcp`, `GET /health`.
//! One request per connection (`Connection: close`).

use std::net::SocketAddr;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use crate::{Backend, MAX_REQUEST, event_matches, mcp};

/// Most bytes of the request line and headers.
const MAX_HEAD: usize = 16 * 1024;

/// A parsed request.
#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub origin: Option<String>,
    pub body: Vec<u8>,
}

/// Serves until the listener fails.
pub async fn serve<B: Backend>(addr: SocketAddr, backend: Arc<B>) -> Result<(), String> {
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind {addr}: {e}"))?;
    loop {
        let (stream, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let backend = Arc::clone(&backend);
        tokio::spawn(async move {
            let _ = connection(stream, backend).await;
        });
    }
}

async fn connection<B: Backend>(stream: TcpStream, backend: Arc<B>) -> std::io::Result<()> {
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r);
    let req = match read_request(&mut reader).await {
        Ok(r) => r,
        Err(e) => return respond(&mut w, 400, "text/plain", e.as_bytes()).await,
    };
    if !origin_allowed(req.origin.as_deref()) {
        return respond(&mut w, 403, "text/plain", b"origin not allowed").await;
    }
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/health") => respond(&mut w, 200, "text/plain", b"ok").await,
        ("POST", "/rpc") => {
            let reply = match serde_json::from_slice::<Value>(&req.body) {
                Ok(v) => {
                    let method = v
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let params = v.get("params").cloned().unwrap_or_else(|| json!({}));
                    match backend.call(&method, params).await {
                        Ok(r) => json!({"result": r}),
                        Err(e) => json!({"error": e}),
                    }
                }
                Err(e) => json!({"error": format!("bad request: {e}")}),
            };
            respond(
                &mut w,
                200,
                "application/json",
                reply.to_string().as_bytes(),
            )
            .await
        }
        ("GET", "/events") => {
            let filter = query_filter(&req.query);
            events(&mut w, &backend, &filter, false).await
        }
        ("POST", "/mcp") => {
            let Ok(msg) = serde_json::from_slice::<Value>(&req.body) else {
                return respond(&mut w, 400, "text/plain", b"bad json").await;
            };
            match mcp::handle(&backend, &msg, None).await {
                Some(reply) => {
                    respond(
                        &mut w,
                        200,
                        "application/json",
                        reply.to_string().as_bytes(),
                    )
                    .await
                }
                None => respond(&mut w, 202, "text/plain", b"").await,
            }
        }
        ("GET", "/mcp") => events(&mut w, &backend, &query_filter(&req.query), true).await,
        _ => respond(&mut w, 404, "text/plain", b"not found").await,
    }
}

/// Browsers may only call from local pages (DNS rebinding protection).
fn origin_allowed(origin: Option<&str>) -> bool {
    let Some(o) = origin else {
        return true;
    };
    let host = o
        .split("://")
        .nth(1)
        .unwrap_or(o)
        .split('/')
        .next()
        .unwrap_or("");
    let host = host.rsplit_once(':').map_or(host, |(h, p)| {
        if p.chars().all(|c| c.is_ascii_digit()) {
            h
        } else {
            host
        }
    });
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

fn query_filter(query: &[(String, String)]) -> Value {
    let mut f = json!({});
    for (k, v) in query {
        match k.as_str() {
            "bot" | "contains" => f[k.as_str()] = json!(v),
            "kinds" => f["kinds"] = json!(v.split(',').collect::<Vec<_>>()),
            _ => {}
        }
    }
    f
}

/// Server-sent events until the client goes away. `mcp`: wrapped as MCP notifications.
async fn events<B: Backend>(
    w: &mut (impl AsyncWrite + Unpin),
    backend: &Arc<B>,
    filter: &Value,
    mcp: bool,
) -> std::io::Result<()> {
    w.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")
        .await?;
    w.flush().await?;
    if mcp {
        let (tx, mut rx) = mpsc::unbounded_channel();
        mcp::forward_events(backend, filter.clone(), tx);
        while let Some(v) = rx.recv().await {
            w.write_all(format!("data: {v}\n\n").as_bytes()).await?;
            w.flush().await?;
        }
        return Ok(());
    }
    let mut rx = backend.subscribe();
    loop {
        match rx.recv().await {
            Ok(e) if event_matches(&e, filter) => {
                w.write_all(format!("data: {e}\n\n").as_bytes()).await?;
                w.flush().await?;
            }
            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return Ok(()),
        }
    }
}

/// Reads one request (head and body by `Content-Length`).
pub async fn read_request(reader: &mut (impl AsyncBufReadExt + Unpin)) -> Result<Request, String> {
    let mut head = Vec::new();
    loop {
        let before = head.len();
        let n = (&mut *reader)
            .take((MAX_HEAD - before.min(MAX_HEAD)) as u64)
            .read_until(b'\n', &mut head)
            .await
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("incomplete request".into());
        }
        if head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") {
            break;
        }
        if head.len() >= MAX_HEAD {
            return Err("request head too large".into());
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.lines();
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("").to_owned();
    let target = first.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut req = Request {
        method,
        path: path.to_owned(),
        query: query
            .split('&')
            .filter_map(|p| p.split_once('='))
            .map(|(k, v)| (decode(k), decode(v)))
            .collect(),
        ..Request::default()
    };
    let mut length = 0usize;
    for line in lines {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        match k.trim().to_ascii_lowercase().as_str() {
            "content-length" => length = v.trim().parse().map_err(|_| "bad content-length")?,
            "origin" => req.origin = Some(v.trim().to_owned()),
            _ => {}
        }
    }
    if length > MAX_REQUEST {
        return Err("body too large".into());
    }
    req.body = vec![0; length];
    reader
        .read_exact(&mut req.body)
        .await
        .map_err(|e| e.to_string())?;
    Ok(req)
}

/// Percent-decoding of query parts (`+` is a space).
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        match c {
            b'+' => out.push(b' '),
            b'%' => match s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                Some(v) => {
                    out.push(v);
                    i += 2;
                }
                None => out.push(b'%'),
            },
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn respond(
    w: &mut (impl AsyncWrite + Unpin),
    status: u16,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        403 => "Forbidden",
        _ => "Not Found",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    w.write_all(head.as_bytes()).await?;
    w.write_all(body).await?;
    w.flush().await
}
