//! A minimal RCON client (the Source RCON protocol Minecraft servers speak): log in once,
//! then run commands and read their replies. The task runner uses it to read the bot's state
//! from the server itself, independently of what the bot reports.

use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

/// Packet types.
const LOGIN: i32 = 3;
const COMMAND: i32 = 2;
/// The largest reply body a server sends in one packet; a full one may be followed by more.
const FRAGMENT: usize = 4096;
/// How long a reply may take.
const TIMEOUT: Duration = Duration::from_secs(5);
/// How long to wait for a further fragment after a full one.
const MORE: Duration = Duration::from_millis(300);

/// A connection that is made (again) when needed.
#[derive(Debug)]
pub struct Rcon {
    addr: String,
    password: String,
    conn: Option<TcpStream>,
    next_id: i32,
}

impl Rcon {
    pub fn new(addr: String, password: String) -> Self {
        Self {
            addr,
            password,
            conn: None,
            next_id: 1,
        }
    }

    /// Runs `command` and returns the server's reply; a broken connection is dropped (the
    /// next command connects again).
    pub async fn command(&mut self, command: &str) -> Result<String, String> {
        let r = tokio::time::timeout(TIMEOUT * 2, self.exchange(command)).await;
        match r {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(e)) => {
                self.conn = None;
                Err(e)
            }
            Err(_) => {
                self.conn = None;
                Err("rcon: no reply in time".to_owned())
            }
        }
    }

    async fn exchange(&mut self, command: &str) -> Result<String, String> {
        if self.conn.is_none() {
            let mut s = TcpStream::connect(&self.addr)
                .await
                .map_err(|e| format!("rcon {}: {e}", self.addr))?;
            let id = self.id();
            send(&mut s, id, LOGIN, &self.password).await?;
            let (got, _) = recv(&mut s).await?;
            if got != id {
                return Err("rcon: login refused".to_owned());
            }
            self.conn = Some(s);
        }
        let id = self.id();
        let s = self.conn.as_mut().ok_or("rcon: not connected")?;
        send(s, id, COMMAND, command).await?;
        let (got, mut body) = recv(s).await?;
        if got != id {
            return Err(format!("rcon: reply to request {got}, expected {id}"));
        }
        let mut last = body.len();
        while last >= FRAGMENT {
            match tokio::time::timeout(MORE, recv(s)).await {
                Ok(Ok((_, more))) => {
                    last = more.len();
                    body.push_str(&more);
                }
                Ok(Err(e)) => return Err(e),
                Err(_) => break,
            }
        }
        Ok(body)
    }

    /// Closes the connection (servers may limit how many one address holds open).
    pub fn close(&mut self) {
        self.conn = None;
    }

    fn id(&mut self) -> i32 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }
}

async fn send(s: &mut TcpStream, id: i32, kind: i32, body: &str) -> Result<(), String> {
    let len = i32::try_from(body.len() + 10).map_err(|_| "rcon: command too long")?;
    let mut p = Vec::with_capacity(body.len() + 14);
    p.extend_from_slice(&len.to_le_bytes());
    p.extend_from_slice(&id.to_le_bytes());
    p.extend_from_slice(&kind.to_le_bytes());
    p.extend_from_slice(body.as_bytes());
    p.extend_from_slice(&[0, 0]);
    s.write_all(&p).await.map_err(|e| format!("rcon: {e}"))
}

/// One packet: its request id and body.
async fn recv(s: &mut TcpStream) -> Result<(i32, String), String> {
    let mut head = [0u8; 4];
    tokio::time::timeout(TIMEOUT, s.read_exact(&mut head))
        .await
        .map_err(|_| "rcon: no reply in time".to_owned())?
        .map_err(|e| format!("rcon: {e}"))?;
    let len = usize::try_from(i32::from_le_bytes(head)).map_err(|_| "rcon: bad length")?;
    if !(10..=1 << 20).contains(&len) {
        return Err(format!("rcon: bad packet length {len}"));
    }
    let mut p = vec![0u8; len];
    s.read_exact(&mut p)
        .await
        .map_err(|e| format!("rcon: {e}"))?;
    let id = i32::from_le_bytes([p[0], p[1], p[2], p[3]]);
    let body = String::from_utf8_lossy(&p[8..len - 2]).into_owned();
    Ok((id, body))
}
