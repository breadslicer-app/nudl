//! The daemon's iroh endpoint (#21): accepts paired devices on [`ALPN`],
//! pairs new ones on [`PAIR_ALPN`], watches `bridge-peers.json` and closes
//! a revoked device's connections at once.
//!
//! iroh is async; the daemon is not. The endpoint runs on a small Tokio
//! runtime of its own; every bridge stream becomes a blocking session
//! ([`crate::session::serve_with`]) on a `spawn_blocking` thread, over the
//! stream's halves ([`StreamReader`], [`StreamWriter`]).
//!
//! The endpoint's secret key is `%APPDATA%\nudl\bridge-key` (user-only):
//! it is the daemon's identity, the id in every pairing ticket; deleting it
//! unpairs every device.

use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use iroh::endpoint::{AfterHandshakeOutcome, Connection, EndpointHooks, VarInt, presets};
use iroh::{Endpoint, EndpointId, RelayMode, SecretKey, Watcher as _};
use serde::{Deserialize, Serialize};
use tokio::runtime::{Handle, Runtime};

use super::{
    ALPN, CLOSE_NO_PAIRING, CLOSE_NOT_PAIRED, CLOSE_REVOKED, CLOSE_STOPPING, DEFAULT_RELAY, PAIR_ALPN, PairReply,
    PairRequest, StreamReader, StreamWriter, Ticket, parse_relay, relayed, to_hex, unix_now,
};
use crate::daemon::Bridge;
use crate::log::Log;
use crate::peers::{Device, Peers, clean_name};
use crate::protocol::{Body, DeviceInfo, ErrorCode, Event, Failure, PAIRING_TTL_SECS, RemoteStatus};
use crate::session::{self, Auth, Out, Peer};

/// Wrong secrets a ticket survives.
const MAX_FAILURES: u32 = 5;

/// `bridge-settings.json`: what the user chose for the remote side
/// (`nudl bridge remote on|off`, `nudl bridge relay URL|default|none`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `Some(false)`: no remote access at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<bool>,
    /// The relay; none: [`DEFAULT_RELAY`]; `"none"`: no relay (LAN only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
}

impl Settings {
    #[must_use]
    pub fn default_path() -> PathBuf {
        crate::nudl_dir().join("bridge-settings.json")
    }

    /// The saved settings (the defaults when there is no file or it is bad).
    #[must_use]
    pub fn load_default() -> Self {
        Self::load(&Self::default_path()).unwrap_or_default()
    }

    /// # Errors
    ///
    /// When the file exists but cannot be read.
    pub fn load(path: &Path) -> io::Result<Self> {
        match std::fs::read(path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// # Errors
    ///
    /// When it cannot be written.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self).map_err(io::Error::other)?)
    }

    /// The relay URL to use (none: no relay).
    #[must_use]
    pub fn relay_url(&self) -> Option<String> {
        match self.relay.as_deref().map(str::trim) {
            None | Some("" | "default") => Some(DEFAULT_RELAY.to_owned()),
            Some(r) if r.eq_ignore_ascii_case("none") || r.eq_ignore_ascii_case("off") => None,
            Some(r) => Some(r.to_owned()),
        }
    }
}

/// How the remote transport runs.
#[derive(Clone, Debug)]
pub struct RemoteOptions {
    /// The endpoint's secret key (created on first start).
    pub key_path: PathBuf,
    /// The paired devices.
    pub peers_path: PathBuf,
    /// The relay (none: direct connections only, tests and LAN).
    pub relay: Option<String>,
    /// Bind the UDP socket here (tests: `127.0.0.1:0`); none: any address.
    pub bind: Option<SocketAddr>,
    /// The PC's name, in the tickets.
    pub name: String,
    /// How long a pairing ticket is good for.
    pub pairing_ttl: Duration,
}

impl RemoteOptions {
    /// The files in `%APPDATA%\nudl\` and the settings' relay.
    #[must_use]
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            key_path: crate::nudl_dir().join("bridge-key"),
            peers_path: crate::peers::default_path(),
            relay: settings.relay_url(),
            bind: None,
            name: std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .unwrap_or_else(|_| "PC".into()),
            pairing_ttl: Duration::from_secs(PAIRING_TTL_SECS),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A ticket waiting for its device.
struct Pending {
    secret: String,
    expires: Instant,
    /// The session that asked: it gets [`Event::Paired`].
    tx: SyncSender<Out>,
    failures: u32,
}

/// The paired keys, re-read when the file changes.
struct PeerCache {
    peers: Peers,
    seen: Option<(SystemTime, u64)>,
}

/// What the handshake hook and the daemon share.
struct Gate {
    peers_path: PathBuf,
    peers: Mutex<PeerCache>,
    pending: Mutex<Option<Pending>>,
    log: Arc<Log>,
}

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gate").field("peers_path", &self.peers_path).finish_non_exhaustive()
    }
}

impl Gate {
    /// Re-reads the peers when the file changed; true when it did.
    fn refresh(&self) -> bool {
        let seen = std::fs::metadata(&self.peers_path)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        let mut cache = lock(&self.peers);
        if seen == cache.seen {
            return false;
        }
        match Peers::load(&self.peers_path) {
            Ok(p) => {
                cache.peers = p;
                cache.seen = seen;
                true
            }
            Err(e) => {
                // A half-written file: keep the old list, try again later.
                self.log.warn(&format!("cannot read the paired devices: {e}"));
                false
            }
        }
    }

    fn device(&self, key: &str) -> Option<Device> {
        self.refresh();
        lock(&self.peers).peers.get(key).cloned()
    }

    fn pairing_open(&self) -> bool {
        let mut p = lock(&self.pending);
        if p.as_ref().is_some_and(|p| Instant::now() >= p.expires) {
            *p = None;
        }
        p.is_some()
    }
}

/// Refuses unpaired keys right after the handshake, before any stream.
#[derive(Debug)]
struct Hook {
    gate: Arc<Gate>,
}

impl EndpointHooks for Hook {
    async fn after_handshake<'a>(&'a self, conn: &'a Connection) -> AfterHandshakeOutcome {
        let reject = |code: u32, reason: &[u8]| AfterHandshakeOutcome::Reject {
            error_code: VarInt::from_u32(code),
            reason: reason.to_vec(),
        };
        let key = conn.remote_id().to_string();
        match conn.alpn() {
            a if a == ALPN => {
                if self.gate.device(&key).is_some() {
                    AfterHandshakeOutcome::Accept
                } else {
                    self.gate.log.warn(&format!("refused an unpaired device ({})", short(&key)));
                    reject(CLOSE_NOT_PAIRED, b"not paired")
                }
            }
            a if a == PAIR_ALPN => {
                if self.gate.pairing_open() {
                    AfterHandshakeOutcome::Accept
                } else {
                    reject(CLOSE_NO_PAIRING, b"no pairing open")
                }
            }
            _ => reject(CLOSE_NOT_PAIRED, b"unknown protocol"),
        }
    }
}

/// An open device connection.
struct Open {
    key: String,
    name: String,
    conn: Connection,
    since: Instant,
}

/// A device connected now ([`RemoteShared::connections`]).
#[derive(Clone, Debug)]
pub(crate) struct Connected {
    pub(crate) name: String,
    pub(crate) key: String,
    pub(crate) relayed: bool,
    pub(crate) rtt: Option<Duration>,
    pub(crate) since: Instant,
}

/// What the daemon's core reaches of the remote side.
pub(crate) struct RemoteShared {
    gate: Arc<Gate>,
    endpoint: Endpoint,
    relay: Option<String>,
    name: String,
    ttl: Duration,
    open: Mutex<Vec<Open>>,
}

impl std::fmt::Debug for RemoteShared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteShared")
            .field("id", &self.endpoint.id().fmt_short().to_string())
            .field("relay", &self.relay)
            .finish_non_exhaustive()
    }
}

impl RemoteShared {
    pub(crate) fn relay(&self) -> Option<String> {
        self.relay.clone()
    }

    /// A new single-use ticket (it replaces an open one).
    pub(crate) fn start_pairing(&self, tx: SyncSender<Out>) -> Result<(String, u64), Failure> {
        let secret = random_secret().map_err(|e| Failure::new(ErrorCode::Unavailable, e.to_string()))?;
        let ticket = Ticket {
            endpoint_id: self.endpoint.id().to_z32(),
            relay: self.relay.clone(),
            addrs: ticket_addrs(&self.endpoint),
            secret: secret.clone(),
            name: self.name.clone(),
            expires: unix_now() + self.ttl.as_secs().max(1),
        };
        *lock(&self.gate.pending) = Some(Pending {
            secret,
            expires: Instant::now() + self.ttl,
            tx,
            failures: 0,
        });
        self.gate.log.info(&format!("pairing code shown (good once, for {} s)", self.ttl.as_secs()));
        Ok((ticket.to_uri(), self.ttl.as_secs()))
    }

    /// A device presents `secret`: store its key if it is the open ticket's.
    fn complete_pairing(&self, secret: &str, key: EndpointId, name: &str) -> Result<DeviceInfo, String> {
        let mut pending = lock(&self.gate.pending);
        let Some(p) = pending.as_mut() else {
            return Err("no pairing code is open: show one with `nudl bridge pair`".into());
        };
        if Instant::now() >= p.expires {
            *pending = None;
            return Err("the pairing code expired: show a new one with `nudl bridge pair`".into());
        }
        if !session::same(secret.trim().to_ascii_lowercase().as_bytes(), p.secret.as_bytes()) {
            p.failures += 1;
            self.gate.log.warn(&format!("a device sent a wrong pairing code ({})", short(&key.to_string())));
            if p.failures >= MAX_FAILURES {
                *pending = None;
                self.gate.log.warn("pairing code cancelled after too many wrong tries");
            }
            return Err("wrong pairing code".into());
        }
        let Some(p) = pending.take() else {
            return Err("no pairing code is open".into());
        };
        drop(pending);
        let device = Device {
            name: clean_name(name),
            key: key.to_string(),
            paired_at: crate::log::timestamp(),
        };
        let mut peers = Peers::load(&self.gate.peers_path).map_err(|e| format!("cannot read the paired devices: {e}"))?;
        peers.add(device.clone());
        peers
            .save(&self.gate.peers_path)
            .map_err(|e| format!("cannot save the paired devices: {e}"))?;
        self.gate.refresh();
        self.gate.log.info(&format!("paired {} ({})", device.name, short(&device.key)));
        let info = device.info(false);
        let _ = p.tx.try_send(Out::Body(Body::Event(Event::Paired { device: info.clone() })));
        Ok(info)
    }

    pub(crate) fn devices(&self) -> Vec<DeviceInfo> {
        self.gate.refresh();
        let open = lock(&self.open);
        lock(&self.gate.peers)
            .peers
            .devices
            .iter()
            .map(|d| d.info(open.iter().any(|o| o.key.eq_ignore_ascii_case(&d.key))))
            .collect()
    }

    /// The devices' open connections, with the path each uses now.
    pub(crate) fn connections(&self) -> Vec<Connected> {
        lock(&self.open)
            .iter()
            .map(|o| Connected {
                name: o.name.clone(),
                key: o.key.clone(),
                relayed: relayed(&o.conn),
                rtt: o.conn.paths().iter().find(iroh::endpoint::Path::is_selected).map(|p| p.rtt()),
                since: o.since,
            })
            .collect()
    }

    pub(crate) fn status(&self) -> RemoteStatus {
        let addr = self.endpoint.addr();
        let mut connected: Vec<String> = lock(&self.open).iter().map(|o| o.name.clone()).collect();
        connected.dedup();
        RemoteStatus {
            enabled: true,
            endpoint_id: self.endpoint.id().to_string(),
            relay: self.relay.clone(),
            relay_connected: self.endpoint.home_relay_status().get().iter().any(|s| s.is_connected()),
            addrs: addr.ip_addrs().map(SocketAddr::to_string).collect(),
            connected,
            error: None,
        }
    }

    /// Closes the connections of devices no longer paired.
    fn close_revoked(&self) {
        let cache = lock(&self.gate.peers);
        let mut open = lock(&self.open);
        open.retain(|o| {
            if cache.peers.contains(&o.key) {
                return true;
            }
            o.conn.close(VarInt::from_u32(CLOSE_REVOKED), b"revoked");
            self.gate.log.info(&format!("{} was removed: closed its connection", o.name));
            false
        });
    }
}

/// The running remote transport.
#[derive(Debug)]
pub struct RemoteServer {
    rt: Option<Runtime>,
    shared: Arc<RemoteShared>,
    bridge: Bridge,
}

impl RemoteServer {
    /// Opens the endpoint and starts accepting.
    ///
    /// # Errors
    ///
    /// When the key cannot be read or made, the relay URL is bad, or the
    /// UDP socket cannot be bound.
    pub fn start(bridge: &Bridge, opts: RemoteOptions) -> io::Result<Self> {
        let key = load_or_create_key(&opts.key_path)?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("nudl-bridge-iroh")
            .enable_all()
            .build()?;
        let log = bridge.log_arc();
        let gate = Arc::new(Gate {
            peers_path: opts.peers_path.clone(),
            peers: Mutex::new(PeerCache {
                peers: Peers::default(),
                seen: None,
            }),
            pending: Mutex::default(),
            log: Arc::clone(&log),
        });
        gate.refresh();
        let mode = match &opts.relay {
            Some(r) => RelayMode::custom([parse_relay(r).map_err(io::Error::other)?]),
            None => RelayMode::Disabled,
        };
        let mut builder = Endpoint::builder(presets::Minimal)
            .secret_key(key)
            .alpns(vec![ALPN.to_vec(), PAIR_ALPN.to_vec()])
            .relay_mode(mode)
            .hooks(Hook { gate: Arc::clone(&gate) });
        if let Some(addr) = opts.bind {
            builder = builder
                .clear_ip_transports()
                .bind_addr(addr)
                .map_err(|e| io::Error::other(e.to_string()))?;
        }
        let endpoint = rt
            .block_on(builder.bind())
            .map_err(|e| io::Error::other(format!("cannot open the iroh endpoint: {e}")))?;
        let shared = Arc::new(RemoteShared {
            gate,
            endpoint: endpoint.clone(),
            relay: opts.relay.clone(),
            name: opts.name,
            ttl: opts.pairing_ttl,
            open: Mutex::default(),
        });
        bridge.set_remote(Some(Arc::clone(&shared)));
        log.info(&format!(
            "remote access on: id {}, relay {}",
            endpoint.id().fmt_short(),
            opts.relay.as_deref().unwrap_or("none")
        ));
        let (b, s, h) = (bridge.clone(), Arc::clone(&shared), rt.handle().clone());
        rt.spawn(accept(endpoint, b, s, h));
        rt.spawn(watch(Arc::clone(&shared)));
        Ok(Self {
            rt: Some(rt),
            shared,
            bridge: bridge.clone(),
        })
    }

    /// The endpoint id (hex).
    #[must_use]
    pub fn endpoint_id(&self) -> String {
        self.shared.endpoint.id().to_string()
    }

    /// The UDP addresses bound (tests connect to these).
    #[must_use]
    pub fn bound(&self) -> Vec<SocketAddr> {
        self.shared.endpoint.bound_sockets()
    }

    /// Closes every connection and the endpoint.
    pub fn shutdown(mut self) {
        self.bridge.set_remote(None);
        if let Some(rt) = self.rt.take() {
            let ep = self.shared.endpoint.clone();
            rt.block_on(async move {
                for o in lock(&self.shared.open).drain(..) {
                    o.conn.close(VarInt::from_u32(CLOSE_STOPPING), b"stopping");
                }
                let _ = tokio::time::timeout(Duration::from_secs(2), ep.close()).await;
            });
            rt.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

impl Drop for RemoteServer {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            self.bridge.set_remote(None);
            rt.shutdown_background();
        }
    }
}

async fn accept(endpoint: Endpoint, bridge: Bridge, shared: Arc<RemoteShared>, handle: Handle) {
    while let Some(incoming) = endpoint.accept().await {
        let (b, s, h) = (bridge.clone(), Arc::clone(&shared), handle.clone());
        tokio::spawn(async move {
            // The hook has refused unpaired keys by now.
            let Ok(conn) = incoming.await else { return };
            if conn.alpn() == PAIR_ALPN {
                pair(conn, &s).await;
            } else {
                serve(conn, b, s, h).await;
            }
        });
    }
}

/// One paired device: each bidirectional stream is a session.
async fn serve(conn: Connection, bridge: Bridge, shared: Arc<RemoteShared>, handle: Handle) {
    let key = conn.remote_id().to_string();
    let Some(device) = shared.gate.device(&key) else {
        conn.close(VarInt::from_u32(CLOSE_NOT_PAIRED), b"not paired");
        return;
    };
    let via = if relayed(&conn) { "through the relay" } else { "direct" };
    shared.gate.log.info(&format!("{} connected ({via})", device.name));
    lock(&shared.open).push(Open {
        key: key.clone(),
        name: device.name.clone(),
        conn: conn.clone(),
        since: Instant::now(),
    });
    while let Ok((send, recv)) = conn.accept_bi().await {
        let (b, h, c) = (bridge.clone(), handle.clone(), conn.clone());
        let peer = Peer::Remote { id: device.name.clone() };
        tokio::task::spawn_blocking(move || {
            let probe = c.clone();
            let options = session::Options {
                relayed: Some(Arc::new(move || relayed(&probe))),
            };
            let reader = StreamReader::new(h.clone(), recv, c.clone(), None);
            let writer = StreamWriter::new(h, send, c, None);
            session::serve_with(&b, reader, writer, &peer, &Auth::Trusted, &options);
        });
    }
    let id = conn.stable_id();
    lock(&shared.open).retain(|o| o.conn.stable_id() != id);
    shared.gate.log.info(&format!("{} disconnected", device.name));
}

/// The pairing exchange: one request, one reply.
async fn pair(conn: Connection, shared: &RemoteShared) {
    let key = conn.remote_id();
    let exchange = async {
        let (mut send, mut recv) = conn.accept_bi().await.map_err(|e| e.to_string())?;
        let bytes = recv.read_to_end(8 * 1024).await.map_err(|e| e.to_string())?;
        let reply = match serde_json::from_slice::<PairRequest>(&bytes) {
            Ok(req) if req.v == 1 => match shared.complete_pairing(&req.secret, key, &req.name) {
                Ok(_) => PairReply {
                    ok: true,
                    name: shared.name.clone(),
                    relay: shared.relay.clone(),
                    ..PairReply::default()
                },
                Err(error) => PairReply {
                    error,
                    ..PairReply::default()
                },
            },
            Ok(_) => PairReply {
                error: "a pairing request of another nudl version: update the app".into(),
                ..PairReply::default()
            },
            Err(_) => PairReply {
                error: "not a pairing request".into(),
                ..PairReply::default()
            },
        };
        let json = serde_json::to_vec(&reply).map_err(|e| e.to_string())?;
        send.write_all(&json).await.map_err(|e| e.to_string())?;
        send.finish().map_err(|e| e.to_string())?;
        // Let the device read it and close first.
        let _ = tokio::time::timeout(Duration::from_secs(5), conn.closed()).await;
        Ok::<(), String>(())
    };
    let _ = tokio::time::timeout(Duration::from_secs(30), exchange).await;
    conn.close(VarInt::from_u32(0), b"done");
}

/// Every second: revoked devices out, relay changes logged.
async fn watch(shared: Arc<RemoteShared>) {
    let mut relay_up = None;
    let started = Instant::now();
    let closed = shared.endpoint.closed();
    tokio::pin!(closed);
    loop {
        tokio::select! {
            () = &mut closed => return,
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        // Whoever reads the changed file first (this loop, a `devices`
        // request, the handshake hook), a device no longer in it goes now.
        shared.gate.refresh();
        shared.close_revoked();
        shared.gate.pairing_open();
        if shared.relay.is_some() {
            let up = shared.endpoint.home_relay_status().get().iter().any(|s| s.is_connected());
            // Not connected yet in the first seconds is normal: say so only later.
            let settled = up || relay_up.is_some() || started.elapsed() > Duration::from_secs(15);
            if settled && relay_up != Some(up) {
                relay_up = Some(up);
                shared.gate.log.info(if up {
                    "relay connected: reachable from outside"
                } else {
                    "relay not connected (no internet?): only direct connections"
                });
            }
        }
    }
}

/// The ticket's direct addresses: IPv4 first, no loopback or link-local,
/// at most 4 (the QR code stays small).
fn ticket_addrs(endpoint: &Endpoint) -> Vec<SocketAddr> {
    let mut addrs: Vec<SocketAddr> = endpoint
        .addr()
        .ip_addrs()
        .copied()
        .filter(|a| match a {
            SocketAddr::V4(v) => !v.ip().is_loopback() && !v.ip().is_link_local() && !v.ip().is_unspecified(),
            SocketAddr::V6(v) => {
                let ip = v.ip();
                !ip.is_loopback() && !ip.is_unspecified() && (ip.segments()[0] & 0xffc0) != 0xfe80
            }
        })
        .collect();
    addrs.sort_by_key(|a| a.is_ipv6());
    addrs.truncate(4);
    // Tests bind to 127.0.0.1 only: then that is the address.
    if addrs.is_empty() {
        addrs = endpoint.bound_sockets().into_iter().filter(|a| a.ip().is_loopback()).collect();
    }
    addrs
}

/// The daemon's key, made on first start (32 random bytes, hex, user-only).
fn load_or_create_key(path: &Path) -> io::Result<SecretKey> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let key = super::DeviceKey::from_hex(&text)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", path.display())))?;
            Ok(key.0)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let key = SecretKey::generate();
            crate::secret_file::write_private(path, to_hex(&key.to_bytes()).as_bytes())?;
            Ok(key)
        }
        Err(e) => Err(e),
    }
}

/// 16 random bytes, hex: a ticket's secret.
fn random_secret() -> io::Result<String> {
    use ring::rand::{SecureRandom as _, SystemRandom};
    let mut bytes = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("no random numbers"))?;
    Ok(to_hex(&bytes))
}

/// The first 10 characters of a key, for the log.
fn short(key: &str) -> &str {
    key.get(..10).unwrap_or(key)
}
