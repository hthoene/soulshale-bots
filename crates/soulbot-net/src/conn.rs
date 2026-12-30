//! The connection: framing, compression, login and configuration.

use std::time::Duration;

use soulshale_protocol::codec::{Reader, write_varint};
use soulshale_protocol::frame::{FrameDecoder, FrameEncoder};
use soulshale_protocol::ids;
use soulshale_protocol::packets::common::{ClientInfo, ResourcePackAction};
use soulshale_protocol::packets::configuration::serverbound as csb;
use soulshale_protocol::packets::handshake::{Intent, Intention};
use soulshale_protocol::packets::login::{
    CookieResponse, CustomQueryAnswer, Hello, Key, LoginAcknowledged, OptionsApplied, options,
};
use soulshale_protocol::packets::play::serverbound as psb;
use soulshale_protocol::session::Exchange;
use soulshale_protocol::sets::{ClientboundConfiguration, ClientboundLogin};
use soulshale_protocol::types::{Identifier, RawBytes, Uuid};
use soulshale_protocol::{Packet, State};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

use crate::NetResult;

/// Bytes read per `read` call.
const READ_CHUNK: usize = 16 * 1024;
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
    /// Decline the server's resource packs instead of taking them.
    pub decline_resource_packs: bool,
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
    decline_resource_packs: bool,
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
    let mut conn = Connection::new(stream, opts.decline_resource_packs);
    let session = tokio::time::timeout(LOGIN_TIMEOUT, conn.login(opts))
        .await
        .map_err(|_| "login timed out".to_owned())??;
    Ok((conn, session))
}

/// What a client answers to a pushed resource pack. Bots load no pack, so one they take counts
/// as loaded at once.
fn pack_answers(url: &str, decline: bool) -> &'static [ResourcePackAction] {
    use ResourcePackAction as A;
    let scheme = url.split_once(':').map_or("", |(s, _)| s);
    if !["http", "https"]
        .iter()
        .any(|s| s.eq_ignore_ascii_case(scheme))
    {
        &[A::InvalidUrl]
    } else if decline {
        &[A::Declined]
    } else {
        &[A::Accepted, A::Downloaded, A::SuccessfullyLoaded]
    }
}

impl Connection {
    fn new(stream: TcpStream, decline_resource_packs: bool) -> Self {
        let mut decoder = FrameDecoder::new();
        decoder.set_limits(State::Play.limits());
        Self {
            stream,
            decoder,
            encoder: FrameEncoder::new(),
            out: Vec::new(),
            decline_resource_packs,
            bytes_in: 0,
            bytes_out: 0,
        }
    }

    /// Answers a resource pack pushed in play.
    pub fn answer_resource_pack(&mut self, id: Uuid, url: &str) -> NetResult<()> {
        for &action in pack_answers(url, self.decline_resource_packs) {
            self.queue(&psb::ResourcePack { id, action })?;
        }
        Ok(())
    }

    /// Answers a cookie request in play: bots keep no cookies.
    pub fn answer_cookie_request(&mut self, key: Identifier) -> NetResult<()> {
        self.queue(&psb::CookieResponse { key, payload: None })
    }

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
        let mut keys = None;
        let mut threshold = -1;
        loop {
            let frame = self.wait_frame().await?;
            match ClientboundLogin::decode(&frame).map_err(|e| format!("login: {e}"))? {
                ClientboundLogin::KeyRequest(req) => {
                    if req.should_authenticate {
                        return Err("the server is in online mode; bots need offline mode".into());
                    }
                    let exchange = Exchange::client(
                        &opts.name,
                        soulshale_protocol::PROTOCOL_VERSION,
                        req.salt,
                        false,
                    )
                    .map_err(|e| format!("key exchange: {e}"))?;
                    let client_key = exchange.public_key().to_vec();
                    let session = exchange
                        .finish(&req.server_key.0, &req.server_id)
                        .map_err(|e| format!("server key: {e}"))?;
                    self.queue(&Key {
                        client_key: RawBytes(client_key),
                        signature: RawBytes(session.integrity_digest().to_vec()),
                    })?;
                    keys = Some(session);
                }
                ClientboundLogin::ApplyOptions(o) => {
                    self.queue(&OptionsApplied)?;
                    self.flush().await?;
                    if o.options & options::ENCRYPTION != 0 {
                        let keys = keys.as_ref().ok_or("encryption without a key exchange")?;
                        let (s2c, c2s) = keys.ivs();
                        self.encoder
                            .enable_encryption_iv(keys.client_to_server(), &c2s);
                        self.decoder
                            .enable_encryption_iv(keys.server_to_client(), &s2c);
                    }
                }
                ClientboundLogin::SetupCompression(c) => threshold = c.threshold,
                ClientboundLogin::LoginFinished(f) => {
                    self.queue(&LoginAcknowledged)?;
                    self.flush().await?;
                    if f.options & options::COMPRESSION != 0 {
                        self.encoder.set_compression(threshold);
                        self.decoder.set_compression(threshold);
                    }
                    break;
                }
                ClientboundLogin::LoginDisconnect(d) => {
                    return Err(format!("login refused: {}", d.reason.0.plain()));
                }
                ClientboundLogin::CustomQuery(q) => self.queue(&CustomQueryAnswer {
                    transaction_id: q.transaction_id,
                    payload: None,
                })?,
                ClientboundLogin::CookieRequest(c) => self.queue(&CookieResponse {
                    key: c.key,
                    payload: None,
                })?,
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
                    | id::RESOURCE_PACK_PUSH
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
                ClientboundConfiguration::ResourcePackPush(p) => {
                    for &action in pack_answers(&p.url, self.decline_resource_packs) {
                        self.queue(&csb::ResourcePack { id: p.id, action })?;
                    }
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

#[cfg(test)]
mod tests {
    use soulshale_protocol::packets::configuration::clientbound as ccb;
    use soulshale_protocol::packets::play::clientbound as pcb;
    use tokio::net::TcpListener;

    use super::*;
    use crate::Event;

    const URL: &str = "https://example.com/pack.zip";

    async fn pair(decline: bool) -> (Connection, Connection) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (server, _) = listener.accept().await.unwrap();
        (
            Connection::new(stream, decline),
            Connection::new(server, false),
        )
    }

    fn body<P: Packet>(packet: &P) -> Vec<u8> {
        let mut framed = Vec::new();
        FrameEncoder::new().packet(packet, &mut framed).unwrap();
        // Short and uncompressed: one length byte.
        framed.split_off(1)
    }

    #[tokio::test]
    async fn answers_resource_packs_in_configuration_and_play() {
        use ResourcePackAction as A;
        const TAKEN: &[A] = &[A::Accepted, A::Downloaded, A::SuccessfullyLoaded];
        for (decline, url, expected) in [
            (false, URL, TAKEN),
            (true, URL, &[A::Declined]),
            (false, "file:///pack.zip", &[A::InvalidUrl]),
        ] {
            let (mut client, mut server) = pair(decline).await;
            let packs = [Uuid(1), Uuid(2)];
            for id in packs {
                server
                    .queue(&ccb::ResourcePackPush {
                        id,
                        url: url.to_owned(),
                        hash: String::new(),
                        required: true,
                        prompt: None,
                    })
                    .unwrap();
            }
            server
                .queue(&ccb::ResourcePackPop { id: Some(Uuid(1)) })
                .unwrap();
            server.queue(&ccb::FinishConfiguration).unwrap();
            server.flush().await.unwrap();
            client.configure().await.unwrap();
            for id in packs {
                for &action in expected {
                    assert_eq!(
                        server.wait_frame().await.unwrap(),
                        body(&csb::ResourcePack { id, action })
                    );
                }
            }
            assert_eq!(
                server.wait_frame().await.unwrap(),
                body(&csb::FinishConfiguration)
            );

            let push = body(&pcb::ResourcePackPush {
                id: Uuid(3),
                url: url.to_owned(),
                hash: String::new(),
                required: false,
                prompt: None,
            });
            let Some(Event::ResourcePackPush { id, url }) = crate::event::decode(&push).unwrap()
            else {
                panic!("not decoded as a resource pack");
            };
            client.answer_resource_pack(id, &url).unwrap();
            client.flush().await.unwrap();
            for &action in expected {
                assert_eq!(
                    server.wait_frame().await.unwrap(),
                    body(&psb::ResourcePack { id, action })
                );
            }
        }
    }
}
