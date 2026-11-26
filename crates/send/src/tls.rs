//! TLS to the printer: its certificate is self-signed, so it is pinned on
//! first use (SHA-256 of the leaf) instead of checked against a CA.
//! Handshake signatures are still verified.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::{CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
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

    // The A1's certificates are X.509 v1, which webpki refuses to parse
    // (`UnsupportedCertVersion`), so the handshake signature is checked
    // against the certificate's public key alone, as for a raw public key.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let spki = cert_spki(cert)?;
        let key = webpki::RawPublicKeyEntity::try_from(&spki).map_err(|_| bad_cert())?;
        // TLS 1.2: every algorithm mapped to the scheme is tried, as rustls does.
        let mut tried = false;
        for (_, algs) in self.algorithms.mapping.iter().filter(|(s, _)| *s == dss.scheme) {
            for alg in *algs {
                tried = true;
                match key.verify_signature(*alg, message, dss.signature()) {
                    Ok(()) => return Ok(HandshakeSignatureValid::assertion()),
                    Err(webpki::Error::UnsupportedSignatureAlgorithmForPublicKeyContext(_)) => {}
                    Err(_) => return Err(rustls::Error::InvalidCertificate(CertificateError::BadSignature)),
                }
            }
        }
        Err(if tried {
            rustls::Error::InvalidCertificate(CertificateError::BadSignature)
        } else {
            rustls::Error::PeerMisbehaved(rustls::PeerMisbehaved::SignedHandshakeWithUnadvertisedSigScheme)
        })
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let spki = cert_spki(cert)?;
        rustls::crypto::verify_tls13_signature_with_raw_key(message, &spki, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

fn bad_cert() -> rustls::Error {
    rustls::Error::InvalidCertificate(CertificateError::BadEncoding)
}

/// The certificate's SubjectPublicKeyInfo (whole DER element), read with a
/// minimal DER walk that accepts X.509 v1, v2 and v3.
fn cert_spki(cert: &[u8]) -> Result<SubjectPublicKeyInfoDer<'static>, rustls::Error> {
    spki(cert).map(|s| SubjectPublicKeyInfoDer::from(s.to_vec())).ok_or_else(bad_cert)
}

/// One DER element: (tag, content, whole element, what follows).
type DerElement<'a> = (u8, &'a [u8], &'a [u8], &'a [u8]);

/// The DER element at the start of `der`.
fn der_element(der: &[u8]) -> Option<DerElement<'_>> {
    let (&tag, rest) = der.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        (rest[..n].iter().fold(0usize, |acc, &b| (acc << 8) | usize::from(b)), &rest[n..])
    };
    if rest.len() < len {
        return None;
    }
    let header = der.len() - rest.len();
    Some((tag, &rest[..len], &der[..header + len], &rest[len..]))
}

/// Certificate ::= SEQUENCE { tbsCertificate SEQUENCE { [0] version OPTIONAL,
/// serialNumber, signature, issuer, validity, subject, subjectPublicKeyInfo, ... } }
fn spki(cert: &[u8]) -> Option<&[u8]> {
    const SEQUENCE: u8 = 0x30;
    let (SEQUENCE, outer, _, _) = der_element(cert)? else { return None };
    let (SEQUENCE, mut tbs, _, _) = der_element(outer)? else { return None };
    if tbs.first() == Some(&0xa0) {
        tbs = der_element(tbs)?.3;
    }
    for _ in 0..5 {
        tbs = der_element(tbs)?.3; // serialNumber, signature, issuer, validity, subject
    }
    match der_element(tbs)? {
        (SEQUENCE, _, whole, _) => Some(whole),
        _ => None,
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
            // Measured on the A1: it takes 4 MQTT clients at once; a fifth
            // gets its TCP connection but never an answer to its handshake.
            None if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                Error::Timeout(if self.service == "mqtt" {
                    "the TLS handshake (the printer takes 4 LAN clients at once: is Bambu Studio,                      Bambu Handy or another tool connected? `nudl bridge` shares one connection)"
                } else {
                    "the TLS handshake"
                })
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

/// Ends the sending side only: close_notify, then the TCP FIN, without
/// waiting for the peer's close_notify (the A1's FTP data connection never
/// sends one: waiting cost a whole read timeout per upload). Keep the stream
/// until the server confirms the transfer: dropping it with unread bytes
/// makes Windows reset the connection, which can lose data the server has
/// not read yet.
pub(crate) fn finish_sending(s: &mut TlsStream) -> io::Result<()> {
    s.conn.send_close_notify();
    while s.conn.wants_write() {
        s.conn.write_tls(&mut s.sock)?;
    }
    s.sock.shutdown(std::net::Shutdown::Write)
}

/// Reads whatever is available, mapping a timeout to `Ok(None)`.
pub(crate) fn read_some(s: &mut impl Read, buf: &mut [u8]) -> io::Result<Option<usize>> {
    match s.read(buf) {
        Ok(n) => Ok(Some(n)),
        Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use rcgen::PublicKeyData as _;
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    use rustls::server::{ClientHello, ResolvesServerCert};
    use rustls::sign::CertifiedKey;
    use rustls::{ServerConfig, ServerConnection};

    use super::*;

    fn der_header(tag: u8, len: usize) -> Vec<u8> {
        let mut out = vec![tag];
        if len < 0x80 {
            out.push(len as u8);
        } else {
            let bytes: Vec<u8> = len.to_be_bytes().into_iter().skip_while(|&b| b == 0).collect();
            out.push(0x80 | bytes.len() as u8);
            out.extend(bytes);
        }
        out
    }

    fn der_seq(parts: &[&[u8]]) -> Vec<u8> {
        let body: Vec<u8> = parts.concat();
        let mut out = der_header(0x30, body.len());
        out.extend(body);
        out
    }

    /// An rcgen certificate rewritten as X.509 v1 (no version, no
    /// extensions), like the A1's. Its own signature no longer matches,
    /// which a pinned certificate never looks at.
    fn v1_certificate() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let ck = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
        let v3 = ck.cert.der().to_vec();
        let (_, outer, _, _) = der_element(&v3).unwrap();
        let (_, tbs, tbs_whole, after_tbs) = der_element(outer).unwrap();
        assert_eq!(tbs_whole[0], 0x30);
        let mut kept = Vec::new();
        let mut rest = tbs;
        while let Some((tag, _, whole, next)) = der_element(rest) {
            if tag != 0xa0 && tag != 0xa3 {
                kept.push(whole);
            }
            rest = next;
        }
        let tbs_v1 = der_seq(&kept);
        let cert = der_seq(&[&tbs_v1, after_tbs]);
        (cert, ck.signing_key.serialize_der(), ck.signing_key.subject_public_key_info())
    }

    #[derive(Debug)]
    struct Fixed(Arc<CertifiedKey>);

    impl ResolvesServerCert for Fixed {
        fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
            Some(Arc::clone(&self.0))
        }
    }

    #[test]
    fn spki_of_v1_and_v3_certificates() {
        let (v1, _, public) = v1_certificate();
        assert!(webpki::EndEntityCert::try_from(&CertificateDer::from(v1.clone())).is_err(), "webpki refuses v1");
        assert_eq!(spki(&v1), Some(public.as_slice()));
        let ck = rcgen::generate_simple_self_signed(vec!["x".to_owned()]).unwrap();
        assert_eq!(spki(ck.cert.der()), Some(ck.signing_key.subject_public_key_info().as_slice()));
        assert_eq!(spki(&v1[..v1.len() / 2]), None);
        assert_eq!(spki(b"\x30\x00"), None);
    }

    /// The A1 presents an X.509 v1 certificate over TLS 1.2: the handshake
    /// must succeed and pin it (webpki alone refuses v1 certificates).
    #[test]
    fn handshake_with_v1_certificate() {
        for version in [&rustls::version::TLS12, &rustls::version::TLS13] {
            let (cert, key, _) = v1_certificate();
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let signing = provider
                .key_provider
                .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)))
                .unwrap();
            let certified = Arc::new(CertifiedKey::new(vec![CertificateDer::from(cert.clone())], signing));
            let config = Arc::new(
                ServerConfig::builder_with_provider(provider)
                    .with_protocol_versions(&[version])
                    .unwrap()
                    .with_no_client_auth()
                    .with_cert_resolver(Arc::new(Fixed(certified))),
            );
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = thread::spawn(move || {
                let (tcp, _) = listener.accept().unwrap();
                let mut tls = StreamOwned::new(ServerConnection::new(config).unwrap(), tcp);
                let mut byte = [0u8; 1];
                tls.read_exact(&mut byte).unwrap();
                tls.write_all(&byte).unwrap();
                tls.flush().unwrap();
            });
            let client = TlsClient::new("test", None);
            let mut s = client.connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
            s.write_all(b"x").unwrap();
            s.flush().unwrap();
            let mut byte = [0u8; 1];
            s.read_exact(&mut byte).unwrap();
            assert_eq!(&byte, b"x");
            assert_eq!(client.seen(), Some(fingerprint(&cert)));
            server.join().unwrap();
        }
    }
}
