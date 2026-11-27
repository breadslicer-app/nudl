//! The camera of the A1 (and A1 mini, P1) on the LAN (#20): TLS on port
//! 6000, an 80-byte login with the access code, then JPEG frames, each
//! behind a 16-byte header (OpenBambuAPI's `video.md`; Bambu Studio's
//! printer config calls it `liveview: local`). The X1 uses RTSP instead.
//!
//! ```text
//! login   [u32 LE 0x40][u32 LE 0x3000][u32 0][u32 0][32 bytes "bblp"][32 bytes access code]
//! frame   [u32 LE size][u32 itrack][u32 flags][u32 0][size bytes of JPEG]
//! ```

use std::io::Write as _;
use std::time::{Duration, Instant};

use crate::tls::{TlsClient, TlsStream, close, read_some, set_read_timeout};
use crate::{Error, Printer, USER};

/// The camera's port.
pub const CAMERA_PORT: u16 = 6000;
/// A frame larger than this is not a frame (the A1's are ~100 KB at 720p).
const MAX_FRAME: usize = 8 * 1024 * 1024;

/// An open camera stream.
#[derive(Debug)]
pub struct Camera {
    stream: TlsStream,
    fingerprint: Option<String>,
    buf: Vec<u8>,
}

impl Camera {
    /// Connects and logs in. The certificate is checked against the
    /// printer's camera pin (accepted and returned on first use).
    ///
    /// # Errors
    ///
    /// See [`Error`]; a printer whose LAN liveview is off refuses the TCP
    /// connection or closes it after the login.
    pub fn connect(printer: &Printer, timeout: Duration) -> Result<Self, Error> {
        let tls = TlsClient::new("camera", printer.pins.camera.as_deref());
        let mut stream = tls.connect(&printer.ip, printer.camera_port(), timeout)?;
        stream.write_all(&login(USER, &printer.access_code))?;
        stream.flush()?;
        Ok(Self {
            stream,
            fingerprint: tls.seen(),
            buf: Vec::new(),
        })
    }

    /// The fingerprint of the camera's certificate.
    #[must_use]
    pub fn fingerprint(&self) -> Option<&str> {
        self.fingerprint.as_deref()
    }

    /// The next JPEG, or `None` when none came within `timeout`.
    ///
    /// # Errors
    ///
    /// When the stream breaks or sends something that is not a frame.
    pub fn next_frame(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, Error> {
        let deadline = Instant::now() + timeout;
        let mut chunk = vec![0_u8; 64 * 1024];
        loop {
            if let Some(frame) = take_frame(&mut self.buf)? {
                return Ok(Some(frame));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            set_read_timeout(&self.stream, left)?;
            match read_some(&mut self.stream, &mut chunk) {
                Ok(Some(0)) => return Err(Error::Io(std::io::Error::new(
                    std::io::ErrorKind::ConnectionAborted,
                    "the camera closed the connection (is LAN liveview on?)",
                ))),
                Ok(Some(n)) => self.buf.extend_from_slice(&chunk[..n]),
                Ok(None) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Err(Error::Io(std::io::Error::new(
                        std::io::ErrorKind::ConnectionAborted,
                        "the camera closed the connection (is LAN liveview on?)",
                    )));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Closes the stream.
    pub fn close(self) {
        close(self.stream);
    }
}

/// The 80-byte login.
fn login(user: &str, code: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(80);
    out.extend_from_slice(&0x40_u32.to_le_bytes());
    out.extend_from_slice(&0x3000_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    for field in [user, code] {
        let mut f = [0_u8; 32];
        let b = field.as_bytes();
        let n = b.len().min(32);
        f[..n].copy_from_slice(&b[..n]);
        out.extend_from_slice(&f);
    }
    out
}

/// One frame off the front of `buf`.
fn take_frame(buf: &mut Vec<u8>) -> Result<Option<Vec<u8>>, Error> {
    let Some(head) = buf.get(..16) else {
        return Ok(None);
    };
    let size = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
    if size == 0 || size > MAX_FRAME {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("the camera sent a frame of {size} bytes"),
        )));
    }
    if buf.len() < 16 + size {
        return Ok(None);
    }
    let frame: Vec<u8> = buf.drain(..16 + size).skip(16).collect();
    if !frame.starts_with(&[0xFF, 0xD8]) {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the camera sent something that is not a JPEG",
        )));
    }
    Ok(Some(frame))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_is_80_bytes() {
        let l = login("bblp", "12345678");
        assert_eq!(l.len(), 80);
        assert_eq!(&l[..8], &[0x40, 0, 0, 0, 0, 0x30, 0, 0]);
        assert_eq!(&l[16..20], b"bblp");
        assert_eq!(&l[48..56], b"12345678");
        assert!(l[56..].iter().all(|&b| b == 0));
    }

    #[test]
    fn frames_come_whole() {
        let jpeg = [0xFF, 0xD8, 1, 2, 3, 0xFF, 0xD9];
        let mut wire = Vec::new();
        wire.extend_from_slice(&(jpeg.len() as u32).to_le_bytes());
        wire.extend_from_slice(&[0; 12]);
        wire.extend_from_slice(&jpeg);
        let mut buf = wire[..10].to_vec();
        assert_eq!(take_frame(&mut buf).unwrap(), None);
        buf.extend_from_slice(&wire[10..]);
        assert_eq!(take_frame(&mut buf).unwrap().unwrap(), jpeg);
        assert!(buf.is_empty());
        let mut bad = vec![0xFF; 16];
        assert!(take_frame(&mut bad).is_err());
    }
}
