//! TLS to the printer: its certificate is self-signed, so it is pinned on
//! first use (SHA-256 of the leaf) instead of checked against a CA.
//! Handshake signatures are still verified.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use sha2::{Digest as _, Sha256};

use crate::Error;

/// A TLS stream to the printer.
pub(crate) type TlsStream = StreamOwned<ClientConnection, TcpStream>;

/// Accepts the certificate whose fingerprint is `expected`, or any one when
/// there is none yet; remembers the one seen.
#[derive(Debug)]
struct Tofu {
    expected: Option<String>,
    seen: Mutex<Option<String>>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Tofu {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let found = fingerprint(end_entity);
        let matches = self.expected.as_ref().is_none_or(|e| e.eq_ignore_ascii_case(&found));
        if let Ok(mut seen) = self.seen.lock() {
            *seen = Some(found);
        }
        if matches {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("certificate changed".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// SHA-256 of a certificate, lower-case hex.
pub(crate) fn fingerprint(cert: &[u8]) -> String {
    Sha256::digest(cert).iter().map(|b| format!("{b:02x}")).collect()
}

/// TLS connections to one service of one printer. Every connection made
/// through it shares one session cache, so the FTP data connection resumes
/// the control connection's session, as FTP servers usually require.
#[derive(Debug)]
pub(crate) struct TlsClient {
    config: Arc<ClientConfig>,
    verifier: Arc<Tofu>,
    service: &'static str,
}

impl TlsClient {
    /// `expected`: the pinned fingerprint, if any.
    pub(crate) fn new(service: &'static str, expected: Option<&str>) -> Self {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier = Arc::new(Tofu {
            expected: expected.map(str::to_owned),
            seen: Mutex::new(None),
            algorithms: provider.signature_verification_algorithms,
        });
        let config = ClientConfig::builder_with_provider(Arc::<CryptoProvider>::clone(&provider))
            .with_safe_default_protocol_versions()
            .expect("ring supports TLS 1.2 and 1.3")
            .dangerous()
            .with_custom_certificate_verifier(Arc::<Tofu>::clone(&verifier))
            .with_no_client_auth();
        Self {
            config: Arc::new(config),
            verifier,
            service,
        }
    }

    /// The fingerprint of the certificate seen last.
    pub(crate) fn seen(&self) -> Option<String> {
        self.verifier.seen.lock().ok().and_then(|s| s.clone())
    }

    /// Opens a TCP connection with timeouts.
    pub(crate) fn tcp(host: &str, port: u16, timeout: Duration) -> Result<TcpStream, Error> {
        let addrs = (host, port).to_socket_addrs()?;
        let mut last = io::Error::new(io::ErrorKind::NotFound, format!("cannot resolve {host}"));
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, timeout) {
                Ok(s) => {
                    s.set_read_timeout(Some(timeout))?;
                    s.set_write_timeout(Some(timeout))?;
                    s.set_nodelay(true)?;
                    return Ok(s);
                }
                Err(e) => last = e,
            }
        }
        Err(Error::Io(last))
    }

    /// TCP connect and TLS handshake.
    pub(crate) fn connect(&self, host: &str, port: u16, timeout: Duration) -> Result<TlsStream, Error> {
        let tcp = Self::tcp(host, port, timeout)?;
        self.wrap(host, tcp)
    }

    /// TLS handshake on an open connection.
    pub(crate) fn wrap(&self, host: &str, mut tcp: TcpStream) -> Result<TlsStream, Error> {
        let name = ServerName::try_from(host.to_owned())
            .map_err(|e| Error::Tls(format!("bad host name {host:?}: {e}")))?;
        let mut conn = ClientConnection::new(Arc::<ClientConfig>::clone(&self.config), name)
            .map_err(|e| Error::Tls(e.to_string()))?;
        while conn.is_handshaking() {
            if let Err(e) = conn.complete_io(&mut tcp) {
                return Err(self.handshake_error(e));
            }
        }
        Ok(StreamOwned::new(conn, tcp))
    }

    fn handshake_error(&self, e: io::Error) -> Error {
        let changed = self
            .verifier
            .expected
            .as_ref()
            .zip(self.seen())
            .filter(|(expected, found)| !expected.eq_ignore_ascii_case(found));
        match changed {
            Some((expected, found)) => Error::CertificateChanged {
                service: self.service,
                expected: expected.clone(),
                found,
            },
            None if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                Error::Timeout("the TLS handshake")
            }
            None if e.kind() == io::ErrorKind::InvalidData => Error::Tls(e.to_string()),
            None => Error::Io(e),
        }
    }
}

/// Sets the read timeout of the socket under a TLS stream.
pub(crate) fn set_read_timeout(s: &TlsStream, d: Duration) -> io::Result<()> {
    s.sock.set_read_timeout(Some(d.max(Duration::from_millis(1))))
}

/// Ends a TLS stream cleanly (close_notify, then TCP shutdown).
pub(crate) fn close(mut s: TlsStream) {
    s.conn.send_close_notify();
    let _ = s.flush();
    let _ = s.conn.complete_io(&mut s.sock);
    let _ = s.sock.shutdown(std::net::Shutdown::Both);
}

/// Reads whatever is available, mapping a timeout to `Ok(None)`.
pub(crate) fn read_some(s: &mut impl Read, buf: &mut [u8]) -> io::Result<Option<usize>> {
    match s.read(buf) {
        Ok(n) => Ok(Some(n)),
        Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(None),
        Err(e) => Err(e),
    }
}
