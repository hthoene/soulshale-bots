//! The connection: framing, compression, login and configuration.

use std::time::Duration;

use soulshale_protocol::codec::{Reader, write_varint};
use soulshale_protocol::frame::{FrameDecoder, FrameEncoder};
use soulshale_protocol::ids;
use soulshale_protocol::packets::common::ClientInfo;
use soulshale_protocol::packets::configuration::serverbound as csb;
use soulshale_protocol::packets::handshake::{Intent, Intention};
use soulshale_protocol::packets::login::{
    CookieRequest, CookieResponse, CustomQuery, CustomQueryAnswer, Hello, LoginAcknowledged,
    LoginDisconnect,
};
use soulshale_protocol::sets::ClientboundConfiguration;
use soulshale_protocol::types::{GameProfile, Uuid};
use soulshale_protocol::{Decode, Packet, State};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

use crate::NetResult;

/// Bytes read per `read` call.
const READ_CHUNK: usize = 16 * 1024;
/// `login_finished` option flag: compression (`ConnectionOptionsPacket.FLAG_COMPRESSION`).
const OPTION_COMPRESSION: u8 = 2;
/// Most time a login and configuration may take.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(60);

/// How to connect.
#[derive(Debug, Clone)]
pub struct ConnectOptions {
    pub host: String,
    pub port: u16,
    pub name: String,
    /// Chunk radius the client asks for (2..=32).
    pub view_distance: i8,
}

/// What the configuration phase told the client: the entry names of the synchronised
/// registries in network id order (data-driven registries such as `dimension_type`,
/// `damage_type`, `chat_type`, `worldgen/biome`).
#[derive(Debug, Default, Clone)]
pub struct Session {
    pub registries: Vec<(String, Vec<String>)>,
    pub uuid: u128,
}

impl Session {
    /// The entries of `registry` (full name, `minecraft:dimension_type`).
    pub fn registry(&self, registry: &str) -> &[String] {
        self.registries
            .iter()
            .find(|(r, _)| r == registry)
            .map_or(&[], |(_, e)| e.as_slice())
    }

    /// Entry name of `id` in `registry`.
    pub fn entry(&self, registry: &str, id: i32) -> Option<&str> {
        let i = usize::try_from(id).ok()?;
        self.registry(registry).get(i).map(String::as_str)
    }
}

/// An open connection in the play state.
#[derive(Debug)]
pub struct Connection {
    stream: TcpStream,
    decoder: FrameDecoder,
    encoder: FrameEncoder,
    out: Vec<u8>,
    pub bytes_in: u64,
    pub bytes_out: u64,
}

/// Connects, logs in (offline mode) and finishes the configuration phase.
pub async fn connect(opts: &ConnectOptions) -> NetResult<(Connection, Session)> {
    let stream = tokio::time::timeout(
        Duration::from_secs(10),
        TcpStream::connect((opts.host.as_str(), opts.port)),
    )
    .await
    .map_err(|_| format!("connect {}:{}: timed out", opts.host, opts.port))?
    .map_err(|e| format!("connect {}:{}: {e}", opts.host, opts.port))?;
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    let mut decoder = FrameDecoder::new();
    decoder.set_limits(State::Play.limits());
    let mut conn = Connection {
        stream,
        decoder,
        encoder: FrameEncoder::new(),
        out: Vec::new(),
        bytes_in: 0,
        bytes_out: 0,
    };
    let session = tokio::time::timeout(LOGIN_TIMEOUT, conn.login(opts))
        .await
        .map_err(|_| "login timed out".to_owned())??;
    Ok((conn, session))
}

impl Connection {
    /// Queues a typed packet.
    pub fn queue<P: Packet>(&mut self, packet: &P) -> NetResult<()> {
        self.encoder
            .packet(packet, &mut self.out)
            .map_err(|e| format!("encode {}: {e}", P::NAME))
    }

    /// Queues a packet body (id + fields).
    pub fn queue_body(&mut self, body: &[u8]) -> NetResult<()> {
        self.encoder
            .body(body, &mut self.out)
            .map_err(|e| format!("encode: {e}"))
    }

    /// Writes everything queued.
    pub async fn flush(&mut self) -> NetResult<()> {
        if self.out.is_empty() {
            return Ok(());
        }
        self.stream
            .write_all(&self.out)
            .await
            .map_err(|e| format!("write: {e}"))?;
        self.bytes_out += u64::try_from(self.out.len()).unwrap_or(0);
        self.out.clear();
        // Keep the buffer from growing without bound after a burst.
        if self.out.capacity() > 256 * 1024 {
            self.out.shrink_to(16 * 1024);
        }
        Ok(())
    }

    /// Waits until the socket has data.
    pub async fn readable(&self) -> NetResult<()> {
        self.stream
            .readable()
            .await
            .map_err(|e| format!("read: {e}"))
    }

    /// Reads what the socket has without waiting.
    pub fn fill(&mut self) -> NetResult<()> {
        loop {
            let spare = self.decoder.spare(READ_CHUNK);
            match self.stream.try_read(spare) {
                Ok(0) => {
                    self.decoder.commit(READ_CHUNK, 0);
                    return Err("connection closed".into());
                }
                Ok(n) => {
                    self.decoder.commit(READ_CHUNK, n);
                    self.bytes_in += u64::try_from(n).unwrap_or(0);
                    if n < READ_CHUNK {
                        return Ok(());
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    self.decoder.commit(READ_CHUNK, 0);
                    return Ok(());
                }
                Err(e) => {
                    self.decoder.commit(READ_CHUNK, 0);
                    return Err(format!("read: {e}"));
                }
            }
        }
    }

    /// The next buffered frame (decompressed), if a whole one is there.
    pub fn next_frame(&mut self) -> NetResult<Option<&[u8]>> {
        self.decoder.next_frame().map_err(|e| format!("frame: {e}"))
    }

    async fn wait_frame(&mut self) -> NetResult<Vec<u8>> {
        loop {
            if let Some(frame) = self.next_frame()? {
                return Ok(frame.to_vec());
            }
            self.readable().await?;
            self.fill()?;
        }
    }

    async fn login(&mut self, opts: &ConnectOptions) -> NetResult<Session> {
        self.queue(&Intention {
            protocol_version: soulshale_protocol::PROTOCOL_VERSION,
            host: opts.host.clone(),
            port: opts.port,
            intent: Intent::Login,
        })?;
        let uuid = Uuid::offline(&opts.name);
        self.queue(&Hello {
            name: opts.name.clone(),
            profile_id: uuid,
        })?;
        self.flush().await?;
        // Since 26.4 `setup_compression` only names the threshold; `login_finished` switches
        // compression on (option flag 2) after the client's `login_acknowledged`.
        let mut threshold = None;
        loop {
            let frame = self.wait_frame().await?;
            if let Some(options) = self.login_packet(&frame, &mut threshold)? {
                self.queue(&LoginAcknowledged)?;
                self.flush().await?;
                if let Some(t) = threshold.filter(|_| options & OPTION_COMPRESSION != 0) {
                    self.encoder.set_compression(t);
                    self.decoder.set_compression(t);
                }
                break;
            }
            self.flush().await?;
        }
        self.queue(&csb::ClientInformation(ClientInfo {
            view_distance: opts.view_distance,
            ..ClientInfo::default()
        }))?;
        self.flush().await?;
        let mut session = self.configure().await?;
        session.uuid = uuid.0;
        Ok(session)
    }

    /// Handles one login packet; `Some(options)` once `login_finished` arrived. Decoded by
    /// packet id, so the bots follow the generated ids of the pinned version.
    fn login_packet(&mut self, frame: &[u8], threshold: &mut Option<i32>) -> NetResult<Option<u8>> {
        use ids::login::clientbound as id;
        let mut r = Reader::new(frame);
        let err = |e: soulshale_protocol::Error| format!("login: {e}");
        match r.varint().map_err(err)? {
            id::SETUP_COMPRESSION => *threshold = Some(r.varint().map_err(err)?),
            id::LOGIN_FINISHED => {
                GameProfile::decode(&mut r).map_err(err)?;
                Uuid::decode(&mut r).map_err(err)?;
                return Ok(Some(u8::decode(&mut r).map_err(err)?));
            }
            id::LOGIN_DISCONNECT => {
                let d = LoginDisconnect::decode(&mut r).map_err(err)?;
                return Err(format!("login refused: {}", d.reason.0.plain()));
            }
            id::KEY | id::APPLY_OPTIONS => {
                return Err("the server is in online mode; bots need offline mode".into());
            }
            id::CUSTOM_QUERY => {
                let q = CustomQuery::decode(&mut r).map_err(err)?;
                self.queue(&CustomQueryAnswer {
                    transaction_id: q.transaction_id,
                    payload: None,
                })?;
            }
            id::COOKIE_REQUEST => {
                let c = CookieRequest::decode(&mut r).map_err(err)?;
                self.queue(&CookieResponse {
                    key: c.key,
                    payload: None,
                })?;
            }
            other => return Err(format!("login: unexpected packet {other}")),
        }
        Ok(None)
    }

    /// The configuration phase (also after `start_configuration` in play); ends in play.
    pub async fn configure(&mut self) -> NetResult<Session> {
        use ids::configuration::clientbound as id;
        let mut session = Session::default();
        loop {
            let frame = self.wait_frame().await?;
            let packet_id = Reader::new(&frame)
                .varint()
                .map_err(|e| format!("id: {e}"))?;
            if !matches!(
                packet_id,
                id::SELECT_KNOWN_PACKS
                    | id::KEEP_ALIVE
                    | id::PING
                    | id::CODE_OF_CONDUCT
                    | id::DISCONNECT
                    | id::FINISH_CONFIGURATION
                    | id::COOKIE_REQUEST
                    | id::REGISTRY_DATA
            ) {
                continue;
            }
            match ClientboundConfiguration::decode(&frame)
                .map_err(|e| format!("configuration: {e}"))?
            {
                ClientboundConfiguration::RegistryData(r) => session.registries.push((
                    r.registry.to_string(),
                    r.entries.iter().map(|e| e.id.to_string()).collect(),
                )),
                ClientboundConfiguration::SelectKnownPacks(p) => {
                    self.queue(&csb::SelectKnownPacks { packs: p.packs })?;
                }
                ClientboundConfiguration::KeepAlive(k) => {
                    self.queue(&csb::KeepAlive { id: k.id })?;
                }
                ClientboundConfiguration::Ping(p) => self.queue(&csb::Pong { id: p.id })?,
                ClientboundConfiguration::CodeOfConduct(_) => {
                    self.queue(&csb::AcceptCodeOfConduct)?;
                }
                ClientboundConfiguration::CookieRequest(c) => {
                    self.queue(&csb::CookieResponse {
                        key: c.key,
                        payload: None,
                    })?;
                }
                ClientboundConfiguration::Disconnect(d) => {
                    return Err(format!("configuration refused: {}", d.reason.plain()));
                }
                ClientboundConfiguration::FinishConfiguration(_) => {
                    self.queue(&csb::FinishConfiguration)?;
                    self.flush().await?;
                    return Ok(session);
                }
                _ => {}
            }
            self.flush().await?;
        }
    }

    /// Acknowledges `start_configuration` and runs the configuration phase again.
    pub async fn reconfigure(&mut self) -> NetResult<Session> {
        let mut b = Vec::new();
        write_varint(&mut b, ids::play::serverbound::CONFIGURATION_ACKNOWLEDGED);
        self.queue_body(&b)?;
        self.flush().await?;
        self.configure().await
    }
}
