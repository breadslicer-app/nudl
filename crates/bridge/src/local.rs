//! The local transport: TCP on `127.0.0.1` only. The LAN and the outside
//! reach the daemon only through iroh (#21), never through this port.
//!
//! On start the daemon writes `%APPDATA%\nudl\bridge.json` with its port
//! and a fresh random token; clients read it and send the token in
//! `hello`. The file is in the user's profile, so other users of the PC
//! (and web pages, which cannot read files) cannot talk to the daemon even
//! though they can reach the port. It is removed on a clean exit.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::daemon::Bridge;
use crate::session::{self, Auth, Peer};

/// The port the daemon listens on unless told otherwise.
pub const DEFAULT_PORT: u16 = 47_118;

/// `bridge.json`: how local clients find and prove themselves to the
/// daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub port: u16,
    pub token: String,
    pub pid: u32,
    /// The protocol version the daemon speaks.
    pub protocol: u32,
}

impl Endpoint {
    /// Reads `path`; `None` when there is no such file (no daemon).
    ///
    /// # Errors
    ///
    /// When the file exists but cannot be read.
    pub fn load(path: &Path) -> io::Result<Option<Self>> {
        match std::fs::read(path) {
            Ok(b) => serde_json::from_slice(&b).map(Some).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Where `bridge.json` goes: beside the saved printers.
#[must_use]
pub fn default_endpoint_path() -> PathBuf {
    nudl_dir().join("bridge.json")
}

/// The daemon's log: beside the saved printers.
#[must_use]
pub fn default_log_path() -> PathBuf {
    nudl_dir().join("bridge.log")
}

/// `%APPDATA%\nudl`: where the daemon keeps its files.
#[must_use]
pub fn nudl_dir() -> PathBuf {
    let store = nudl_send::store::default_path();
    store.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// A running local listener.
#[derive(Debug)]
pub struct LocalServer {
    addr: SocketAddr,
    endpoint_path: Option<PathBuf>,
    endpoint: Endpoint,
    open: Arc<Mutex<Vec<TcpStream>>>,
    thread: Option<JoinHandle<()>>,
}

impl LocalServer {
    /// Listens on `127.0.0.1:port` (0: any free port) and writes the
    /// endpoint file (none: tests).
    ///
    /// # Errors
    ///
    /// When the port is taken (another daemon is running?) or the file
    /// cannot be written.
    pub fn start(bridge: &Bridge, port: u16, endpoint_path: Option<PathBuf>) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let endpoint = Endpoint {
            port: addr.port(),
            token: random_token()?,
            pid: std::process::id(),
            protocol: crate::protocol::VERSION,
        };
        if let Some(path) = &endpoint_path {
            write_endpoint(path, &endpoint)?;
        }
        let open = Arc::new(Mutex::new(Vec::new()));
        let (b, o, token) = (bridge.clone(), Arc::clone(&open), endpoint.token.clone());
        let thread = std::thread::Builder::new()
            .name("nudl-bridge-local".into())
            .spawn(move || accept(&listener, &b, &o, &token))?;
        bridge.log().info(&format!("listening on {addr} (local only)"));
        Ok(Self {
            addr,
            endpoint_path,
            endpoint,
            open,
            thread: Some(thread),
        })
    }

    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// What `bridge.json` says (the token, for tests).
    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Waits for the daemon to stop (a `shutdown` request, or
    /// [`Bridge::shutdown`]), then closes every connection.
    pub fn wait(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        // The accept loop ends when the bridge stops; whoever drops the
        // server stops the connections and removes the endpoint file.
        for s in self.open.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        if let Some(path) = &self.endpoint_path
            && Endpoint::load(path).ok().flatten().is_some_and(|e| e.token == self.endpoint.token)
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn accept(listener: &TcpListener, bridge: &Bridge, open: &Arc<Mutex<Vec<TcpStream>>>, token: &str) {
    while !bridge.stopped() {
        match listener.accept() {
            Ok((stream, peer)) => {
                // Bound to 127.0.0.1, but say it plainly.
                if !peer.ip().is_loopback() {
                    continue;
                }
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_nodelay(true);
                // A client that stops reading must not hold a session forever.
                let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                let (Ok(reader), Ok(closer), Ok(ender)) = (stream.try_clone(), stream.try_clone(), stream.try_clone())
                else {
                    continue;
                };
                {
                    let mut o = open.lock().unwrap_or_else(PoisonError::into_inner);
                    o.retain(|s| s.peer_addr().is_ok());
                    o.push(closer);
                }
                let (b, auth) = (bridge.clone(), Auth::Token(token.to_owned()));
                let _ = std::thread::Builder::new()
                    .name("nudl-bridge-session".into())
                    .spawn(move || {
                        session::serve(&b, reader, stream, &Peer::Local, &auth);
                        // The server keeps a handle (to close it on stop):
                        // close the connection now.
                        let _ = ender.shutdown(std::net::Shutdown::Both);
                    });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(25)),
            Err(e) => {
                bridge.log().warn(&format!("accept failed: {e}"));
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
    for s in open.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
}

fn write_endpoint(path: &Path, e: &Endpoint) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(e).map_err(io::Error::other)?)?;
    std::fs::rename(&tmp, path)
}

/// 32 random bytes, hex.
fn random_token() -> io::Result<String> {
    use ring::rand::{SecureRandom as _, SystemRandom};
    let mut bytes = [0_u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("no random numbers"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
