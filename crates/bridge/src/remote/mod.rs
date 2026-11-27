//! The remote transport (#21): iroh QUIC between a paired device (the
//! phone) and the daemon, from anywhere, end-to-end encrypted. This module
//! is the device's side, which builds for Android (feature `remote`); the
//! daemon's is [`server`] (feature `daemon`).
//!
//! # Identities and pairing
//!
//! Every side is an iroh key pair; its public key (the endpoint id) is
//! what QUIC's TLS authenticates. The daemon accepts the bridge protocol
//! ([`ALPN`]) only from the keys in `bridge-peers.json` and refuses any
//! other right after the handshake. A device gets in by pairing once:
//!
//! 1. `nudl bridge pair` asks the running daemon for a [`Ticket`] and shows
//!    it as a QR code: the daemon's endpoint id, its relay and direct
//!    addresses, the PC's name and a random single-use secret (128 bits)
//!    good for 10 minutes.
//! 2. The device connects with [`PAIR_ALPN`] (accepted from any key, only
//!    while a ticket is open), sends the secret and its name; the daemon
//!    stores the device's key and closes. Five wrong secrets cancel the
//!    ticket.
//! 3. From then on [`connect`] with the [`PairedDaemon`] it got.
//!
//! # Finding the daemon
//!
//! No discovery service: the ticket says where the daemon is. Both sides
//! use one relay, the ticket's (default [`DEFAULT_RELAY`], one of n0's
//! public relays; `nudl bridge relay URL` for our own, #22). The daemon
//! is always registered there, so the device reaches it through the relay
//! from any network, and iroh then punches a direct path when the NATs
//! allow (the relay only ever sees encrypted QUIC). The direct addresses
//! of the ticket help on the same LAN. `Welcome` tells a remote device the
//! daemon's current relay, to keep its [`PairedDaemon`] up to date.

#[cfg(feature = "daemon")]
pub mod server;

use std::cell::Cell;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iroh::endpoint::{Connection, ConnectionError, RecvStream, SendStream, VarInt, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey, TransportAddr};
use serde::{Deserialize, Serialize};
use tokio::runtime::{Handle, Runtime};

use crate::client::{Client, ClientError, ReadTimeout};
use crate::protocol::{Answer, ErrorCode, Failure};

/// The bridge protocol over iroh (paired devices only).
pub const ALPN: &[u8] = b"nudl/bridge/1";
/// Pairing (any key, only while a ticket is open).
pub const PAIR_ALPN: &[u8] = b"nudl/pair/1";
/// n0's public relay the daemon uses unless told otherwise (North America
/// east; n0 has no relay in South America, and one relay is what makes the
/// ticket enough to find the daemon).
pub const DEFAULT_RELAY: &str = "https://use1-1.relay.n0.iroh.link./";

/// Close codes (QUIC application errors).
pub(crate) const CLOSE_BYE: u32 = 0;
pub(crate) const CLOSE_NOT_PAIRED: u32 = 403;
pub(crate) const CLOSE_NO_PAIRING: u32 = 404;
pub(crate) const CLOSE_REVOKED: u32 = 410;
pub(crate) const CLOSE_STOPPING: u32 = 503;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// A write the peer does not take in this long fails (a client that stops
/// reading must not hold a session forever, as the local transport).
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// A device's own key (the phone keeps it in its private storage; whoever
/// has it is that device).
#[derive(Clone)]
pub struct DeviceKey(SecretKey);

impl DeviceKey {
    #[must_use]
    pub fn generate() -> Self {
        Self(SecretKey::generate())
    }

    /// From [`DeviceKey::to_hex`].
    ///
    /// # Errors
    ///
    /// When it is not 64 hex digits.
    pub fn from_hex(hex: &str) -> Result<Self, String> {
        let bytes = from_hex(hex.trim()).ok_or("not a device key")?;
        let bytes: [u8; 32] = bytes.try_into().map_err(|_| "not a device key")?;
        Ok(Self(SecretKey::from_bytes(&bytes)))
    }

    /// The secret, to store (never log it).
    #[must_use]
    pub fn to_hex(&self) -> String {
        to_hex(&self.0.to_bytes())
    }

    /// The public key: what the daemon lists in `nudl bridge devices`.
    #[must_use]
    pub fn id(&self) -> String {
        self.0.public().to_string()
    }
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceKey({})", self.0.public().fmt_short())
    }
}

/// What the pairing QR code holds, as a `nudl://pair?...` URI.
#[derive(Clone, PartialEq, Eq)]
pub struct Ticket {
    /// The daemon's endpoint id.
    pub endpoint_id: String,
    /// The relay it is registered at.
    pub relay: Option<String>,
    /// Its direct addresses when the ticket was made.
    pub addrs: Vec<SocketAddr>,
    /// The single-use secret (32 hex digits).
    pub secret: String,
    /// The PC's name.
    pub name: String,
    /// Unix seconds after which the daemon refuses it.
    pub expires: u64,
}

/// The secret stays out of logs.
impl fmt::Debug for Ticket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ticket")
            .field("endpoint_id", &self.endpoint_id)
            .field("relay", &self.relay)
            .field("addrs", &self.addrs)
            .field("secret", &"<hidden>")
            .field("name", &self.name)
            .field("expires", &self.expires)
            .finish()
    }
}

impl Ticket {
    const PREFIX: &'static str = "nudl://pair?";

    /// `nudl://pair?v=1&id=...&s=...&e=...&n=...&r=...&a=ip:port,...`
    #[must_use]
    pub fn to_uri(&self) -> String {
        let mut out = format!(
            "{}v=1&id={}&s={}&e={}",
            Self::PREFIX,
            self.endpoint_id,
            self.secret,
            self.expires
        );
        if !self.name.is_empty() {
            out.push_str("&n=");
            out.push_str(&encode(&self.name));
        }
        if let Some(r) = &self.relay {
            out.push_str("&r=");
            out.push_str(&encode(r));
        }
        if !self.addrs.is_empty() {
            let a: Vec<String> = self.addrs.iter().map(SocketAddr::to_string).collect();
            out.push_str("&a=");
            out.push_str(&encode(&a.join(",")));
        }
        out
    }

    /// Reads a ticket (what the QR code says).
    ///
    /// # Errors
    ///
    /// When it is not a nudl pairing ticket of a version this build reads.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let query = text
            .get(..Self::PREFIX.len())
            .filter(|p| p.eq_ignore_ascii_case(Self::PREFIX))
            .map(|_| &text[Self::PREFIX.len()..])
            .ok_or("not a nudl pairing code")?;
        let mut t = Self {
            endpoint_id: String::new(),
            relay: None,
            addrs: Vec::new(),
            secret: String::new(),
            name: String::new(),
            expires: 0,
        };
        let mut version = None;
        for pair in query.split('&') {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let v = decode(v).ok_or("bad pairing code")?;
            match k {
                "v" => version = Some(v),
                "id" => t.endpoint_id = v,
                "s" => t.secret = v.to_ascii_lowercase(),
                "e" => t.expires = v.parse().map_err(|_| "bad pairing code")?,
                "n" => t.name = v,
                "r" => t.relay = Some(v).filter(|r| !r.is_empty()),
                "a" => {
                    t.addrs = v
                        .split(',')
                        .filter(|a| !a.is_empty())
                        .map(str::parse)
                        .collect::<Result<_, _>>()
                        .map_err(|_| "bad address in the pairing code")?;
                }
                // Later fields are additions: ignore them.
                _ => {}
            }
        }
        if version.as_deref() != Some("1") {
            return Err("a pairing code of another nudl version: update the app".into());
        }
        parse_id(&t.endpoint_id).ok_or("the pairing code has no valid daemon id")?;
        if t.secret.len() != 32 || from_hex(&t.secret).is_none() {
            return Err("the pairing code has no valid secret".into());
        }
        Ok(t)
    }

    /// The daemon no longer takes it.
    #[must_use]
    pub fn expired(&self) -> bool {
        unix_now() >= self.expires
    }
}

/// What a device keeps after pairing, to connect again (serde: store it
/// as JSON).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDaemon {
    pub endpoint_id: String,
    #[serde(default)]
    pub relay: Option<String>,
    /// Direct addresses seen when pairing (a hint; the relay is the way).
    #[serde(default)]
    pub addrs: Vec<SocketAddr>,
    /// The PC's name.
    #[serde(default)]
    pub name: String,
}

impl PairedDaemon {
    fn addr(&self) -> Result<EndpointAddr, ClientError> {
        let id = parse_id(&self.endpoint_id).ok_or_else(|| ClientError::Protocol("bad daemon id".into()))?;
        let mut addrs: Vec<TransportAddr> = self.addrs.iter().map(|a| TransportAddr::Ip(*a)).collect();
        if let Some(r) = &self.relay {
            addrs.push(TransportAddr::Relay(parse_relay(r).map_err(ClientError::Protocol)?));
        }
        Ok(EndpointAddr::from_parts(id, addrs))
    }

    /// Takes the relay a `Welcome` reports (the daemon's may change).
    pub fn update_from(&mut self, welcome: &Answer) {
        if let Answer::Welcome { relay: Some(r), .. } = welcome {
            self.relay = Some(r.clone());
        }
    }
}

/// The pairing request, device to daemon (JSON, one stream each way).
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PairRequest {
    pub(crate) v: u32,
    pub(crate) secret: String,
    pub(crate) name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct PairReply {
    pub(crate) ok: bool,
    #[serde(default)]
    pub(crate) error: String,
    /// The PC's name.
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) relay: Option<String>,
}

/// A client over iroh.
pub type RemoteClient = Client<StreamReader, StreamWriter>;

/// The device's iroh endpoint and its connection, kept alive by the two
/// halves of the client.
#[derive(Debug)]
struct Link {
    rt: Option<Runtime>,
    endpoint: Endpoint,
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            let ep = self.endpoint.clone();
            // Close politely, so the daemon sees it at once.
            rt.block_on(async {
                let _ = tokio::time::timeout(Duration::from_secs(1), ep.close()).await;
            });
            rt.shutdown_background();
        }
    }
}

impl Link {
    fn open(key: &DeviceKey, relay: Option<&str>) -> Result<Arc<Self>, ClientError> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("nudl-remote")
            .enable_all()
            .build()?;
        let mode = match relay {
            Some(r) => RelayMode::custom([parse_relay(r).map_err(ClientError::Protocol)?]),
            None => RelayMode::Disabled,
        };
        let builder = Endpoint::builder(presets::Minimal)
            .secret_key(key.0.clone())
            .relay_mode(mode);
        let endpoint = rt
            .block_on(builder.bind())
            .map_err(|e| ClientError::Io(io::Error::other(format!("cannot open the network: {e}"))))?;
        Ok(Arc::new(Self { rt: Some(rt), endpoint }))
    }

    fn handle(&self) -> Handle {
        self.rt.as_ref().map_or_else(Handle::current, |r| r.handle().clone())
    }

    fn connect(&self, addr: EndpointAddr, alpn: &[u8]) -> Result<Connection, ClientError> {
        let ep = self.endpoint.clone();
        let alpn = alpn.to_vec();
        self.handle()
            .block_on(async move { tokio::time::timeout(CONNECT_TIMEOUT, ep.connect(addr, &alpn)).await })
            .map_err(|_| ClientError::Timeout)?
            .map_err(|e| {
                let text = e.to_string();
                ClientError::Io(io::Error::new(
                    io::ErrorKind::ConnectionRefused,
                    format!("cannot reach the bridge: {text}"),
                ))
            })
    }
}

/// Pairs this device with the daemon of `ticket`; `device_name` is what
/// `nudl bridge devices` will show.
///
/// # Errors
///
/// [`ClientError::Refused`] (`unauthorized`) when the daemon refuses the
/// ticket (expired, used, wrong); other errors when it cannot be reached.
pub fn pair(key: &DeviceKey, ticket: &Ticket, device_name: &str) -> Result<PairedDaemon, ClientError> {
    if ticket.expired() {
        return Err(refused("the pairing code expired: show a new one with `nudl bridge pair`"));
    }
    let daemon = PairedDaemon {
        endpoint_id: ticket.endpoint_id.clone(),
        relay: ticket.relay.clone(),
        addrs: ticket.addrs.clone(),
        name: ticket.name.clone(),
    };
    let link = Link::open(key, ticket.relay.as_deref())?;
    let conn = link.connect(daemon.addr()?, PAIR_ALPN)?;
    let request = serde_json::to_vec(&PairRequest {
        v: 1,
        secret: ticket.secret.clone(),
        name: device_name.to_owned(),
    })
    .map_err(|e| ClientError::Protocol(e.to_string()))?;
    let c = conn.clone();
    let reply = link.handle().block_on(async move {
        tokio::time::timeout(CONNECT_TIMEOUT, async move {
            let (mut send, mut recv) = c.open_bi().await.map_err(|e| e.to_string())?;
            send.write_all(&request).await.map_err(|e| e.to_string())?;
            send.finish().map_err(|e| e.to_string())?;
            recv.read_to_end(64 * 1024).await.map_err(|e| e.to_string())
        })
        .await
    });
    let bytes = match reply {
        Ok(Ok(b)) => b,
        Ok(Err(e)) => return Err(refusal(&conn).unwrap_or_else(|| ClientError::Io(io::Error::other(e)))),
        Err(_) => return Err(ClientError::Timeout),
    };
    conn.close(VarInt::from_u32(CLOSE_BYE), b"bye");
    let reply: PairReply = serde_json::from_slice(&bytes).map_err(|e| ClientError::Protocol(e.to_string()))?;
    if !reply.ok {
        return Err(refused(&reply.error));
    }
    Ok(PairedDaemon {
        relay: reply.relay.or(daemon.relay),
        name: if reply.name.is_empty() { daemon.name } else { reply.name },
        ..daemon
    })
}

/// Connects to a paired daemon and says hello as `client`.
///
/// # Errors
///
/// [`ClientError::Refused`] (`unauthorized`) when this device is not
/// paired (or was revoked); other errors when the daemon cannot be reached.
pub fn connect(key: &DeviceKey, daemon: &PairedDaemon, client: &str) -> Result<RemoteClient, ClientError> {
    let link = Link::open(key, daemon.relay.as_deref())?;
    let conn = link.connect(daemon.addr()?, ALPN)?;
    let c = conn.clone();
    let streams = link
        .handle()
        .block_on(async move { tokio::time::timeout(CONNECT_TIMEOUT, c.open_bi()).await });
    let (send, recv) = match streams {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return Err(refusal(&conn).unwrap_or_else(|| ClientError::Io(io::Error::other(e.to_string())))),
        Err(_) => return Err(ClientError::Timeout),
    };
    let handle = link.handle();
    let reader = StreamReader::new(handle.clone(), recv, conn.clone(), Some(Arc::clone(&link)));
    let writer = StreamWriter::new(handle, send, conn.clone(), Some(link));
    let mut client_conn = Client::new(reader, writer);
    match client_conn.hello(client, None) {
        Ok(_) => Ok(client_conn),
        Err(e) => Err(refusal(&conn).unwrap_or(e)),
    }
}

fn refused(message: &str) -> ClientError {
    ClientError::Refused(Box::new(Failure::new(ErrorCode::Unauthorized, message)))
}

/// What the daemon said when it closed the connection, as a refusal.
fn refusal(conn: &Connection) -> Option<ClientError> {
    let Some(ConnectionError::ApplicationClosed(close)) = conn.close_reason() else {
        return None;
    };
    let code = u32::try_from(close.error_code.into_inner()).unwrap_or(0);
    let message = match code {
        CLOSE_NOT_PAIRED => "this device is not paired with the bridge (pair it again with `nudl bridge pair`)",
        CLOSE_REVOKED => "this device was removed from the bridge (pair it again with `nudl bridge pair`)",
        CLOSE_NO_PAIRING => "the bridge has no pairing code open (show one with `nudl bridge pair`)",
        CLOSE_STOPPING => "the bridge is stopping",
        _ => return None,
    };
    Some(refused(message))
}

/// The reading half of a QUIC stream as a blocking reader with a timeout.
#[derive(Debug)]
pub struct StreamReader {
    handle: Handle,
    recv: RecvStream,
    conn: Connection,
    timeout: Cell<Option<Duration>>,
    _link: Option<Arc<Link>>,
}

impl StreamReader {
    #[allow(private_interfaces)]
    pub(crate) fn new(handle: Handle, recv: RecvStream, conn: Connection, link: Option<Arc<Link>>) -> Self {
        Self {
            handle,
            recv,
            conn,
            timeout: Cell::new(None),
            _link: link,
        }
    }

    /// The traffic goes through the relay right now (no direct path).
    #[must_use]
    pub fn relayed(&self) -> bool {
        relayed(&self.conn)
    }

    /// The round-trip time of the path in use.
    #[must_use]
    pub fn rtt(&self) -> Option<Duration> {
        self.conn.paths().iter().find(iroh::endpoint::Path::is_selected).map(|p| p.rtt())
    }
}

/// The connection's selected path is the relay.
pub(crate) fn relayed(conn: &Connection) -> bool {
    conn.paths()
        .iter()
        .find(iroh::endpoint::Path::is_selected)
        .is_some_and(|p| p.is_relay())
}

impl Read for StreamReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let recv = &mut self.recv;
        let res = match self.timeout.get() {
            // `RecvStream::read` is cancel-safe: a timeout loses nothing.
            Some(d) => match self.handle.block_on(async { tokio::time::timeout(d, recv.read(buf)).await }) {
                Ok(r) => r,
                Err(_) => return Err(io::ErrorKind::TimedOut.into()),
            },
            None => self.handle.block_on(recv.read(buf)),
        };
        match res {
            Ok(Some(n)) => Ok(n),
            Ok(None) => Ok(0),
            // Say why the daemon closed it (revoked, stopping) when it did.
            Err(e) => Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                refusal(&self.conn).map_or_else(|| e.to_string(), |r| r.to_string()),
            )),
        }
    }
}

impl ReadTimeout for StreamReader {
    fn set_read_timeout(&self, d: Option<Duration>) -> io::Result<()> {
        self.timeout.set(d);
        Ok(())
    }
}

/// The writing half of a QUIC stream as a blocking writer.
#[derive(Debug)]
pub struct StreamWriter {
    handle: Handle,
    send: SendStream,
    conn: Connection,
    _link: Option<Arc<Link>>,
}

impl StreamWriter {
    #[allow(private_interfaces)]
    pub(crate) fn new(handle: Handle, send: SendStream, conn: Connection, link: Option<Arc<Link>>) -> Self {
        Self {
            handle,
            send,
            conn,
            _link: link,
        }
    }
}

impl Write for StreamWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let send = &mut self.send;
        match self.handle.block_on(async { tokio::time::timeout(WRITE_TIMEOUT, send.write(buf)).await }) {
            Ok(Ok(n)) => Ok(n),
            Ok(Err(e)) => Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                refusal(&self.conn).map_or_else(|| e.to_string(), |r| r.to_string()),
            )),
            Err(_) => Err(io::ErrorKind::TimedOut.into()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        // QUIC sends what it has without being asked.
        Ok(())
    }
}

impl Drop for StreamWriter {
    fn drop(&mut self) {
        let _ = self.send.finish();
    }
}

/// An endpoint id in hex or z-base-32 (what tickets carry).
fn parse_id(s: &str) -> Option<EndpointId> {
    s.parse::<EndpointId>().ok().or_else(|| EndpointId::from_z32(s).ok())
}

pub(crate) fn parse_relay(url: &str) -> Result<RelayUrl, String> {
    url.parse::<RelayUrl>().map_err(|e| format!("bad relay URL {url:?}: {e}"))
}

pub(crate) fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub(crate) fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Percent-encodes all but unreserved characters and `:/[]`.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~:/[]".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket() -> Ticket {
        Ticket {
            endpoint_id: SecretKey::generate().public().to_z32(),
            relay: Some(DEFAULT_RELAY.into()),
            addrs: vec!["192.168.1.20:52000".parse().unwrap(), "[fe80::1]:52000".parse().unwrap()],
            secret: "00112233445566778899aabbccddeeff".into(),
            name: "PC de casa & taller".into(),
            expires: unix_now() + 600,
        }
    }

    #[test]
    fn tickets_round_trip() {
        let t = ticket();
        let uri = t.to_uri();
        assert!(uri.starts_with("nudl://pair?v=1&"), "{uri}");
        assert!(!uri.contains(' ') && !uri.contains("& "), "{uri}");
        assert_eq!(Ticket::parse(&uri).unwrap(), t);
        assert!(!format!("{t:?}").contains(&t.secret), "Debug hides the secret");
        // Short enough for a QR code a phone reads from a terminal.
        assert!(uri.len() < 300, "{} characters", uri.len());
    }

    #[test]
    fn refuses_other_tickets() {
        let uri = ticket().to_uri();
        assert!(Ticket::parse("https://example.com").is_err());
        assert!(Ticket::parse(&uri.replace("v=1", "v=2")).is_err());
        assert!(Ticket::parse(&uri.replace("&s=0011", "&s=zz11")).is_err());
        // Unknown fields are additions.
        assert!(Ticket::parse(&format!("{uri}&later=1")).is_ok());
        let mut old = ticket();
        old.expires = 1;
        assert!(Ticket::parse(&old.to_uri()).unwrap().expired());
    }

    #[test]
    fn device_keys_round_trip() {
        let k = DeviceKey::generate();
        let back = DeviceKey::from_hex(&k.to_hex()).unwrap();
        assert_eq!(back.id(), k.id());
        assert!(!format!("{k:?}").contains(&k.to_hex()));
        assert!(DeviceKey::from_hex("abc").is_err());
    }
}
