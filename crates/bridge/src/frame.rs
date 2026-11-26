//! Length-prefixed frames over any byte stream (TCP now, an iroh QUIC stream
//! later).
//!
//! ```text
//! [u32 big-endian: length of kind + payload] [u8 kind] [payload]
//! kind 1: a JSON message (protocol::Envelope or protocol::Message)
//! kind 2: data: [u64 big-endian request id] [bytes]
//! ```
//!
//! [`FrameReader`] keeps a partial frame across read timeouts, so a socket
//! with a read timeout can be polled without losing bytes.

use std::io::{self, Read, Write};

/// A JSON message.
pub const KIND_JSON: u8 = 1;
/// Bytes that belong to a request (a package being uploaded).
pub const KIND_DATA: u8 = 2;

/// Largest JSON message.
pub const MAX_JSON: usize = 4 * 1024 * 1024;
/// Largest data frame; uploads are cut into frames of [`DATA_CHUNK`].
pub const MAX_DATA: usize = 4 * 1024 * 1024;
/// What clients put in one data frame.
pub const DATA_CHUNK: usize = 256 * 1024;

/// One frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    Json(Vec<u8>),
    Data { id: u64, bytes: Vec<u8> },
}

/// Writes a JSON frame (one `write_all`, so record-based transports send it
/// whole).
///
/// # Errors
///
/// When the stream fails.
pub fn write_json(w: &mut impl Write, json: &[u8]) -> io::Result<()> {
    write_frame(w, KIND_JSON, &[], json)
}

/// Writes a data frame for request `id`.
///
/// # Errors
///
/// When the stream fails.
pub fn write_data(w: &mut impl Write, id: u64, bytes: &[u8]) -> io::Result<()> {
    write_frame(w, KIND_DATA, &id.to_be_bytes(), bytes)
}

fn write_frame(w: &mut impl Write, kind: u8, head: &[u8], body: &[u8]) -> io::Result<()> {
    let len = u32::try_from(1 + head.len() + body.len()).map_err(|_| io::Error::other("frame too large"))?;
    let mut out = Vec::with_capacity(5 + head.len() + body.len());
    out.extend_from_slice(&len.to_be_bytes());
    out.push(kind);
    out.extend_from_slice(head);
    out.extend_from_slice(body);
    w.write_all(&out)?;
    w.flush()
}

/// What [`FrameReader::poll`] got.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Frame(Frame),
    /// The read timed out before a whole frame came (nothing is lost).
    Timeout,
    /// The peer closed the stream between frames.
    Closed,
}

/// Reads frames, keeping a partial one across timeouts.
#[derive(Debug)]
pub struct FrameReader<R> {
    inner: R,
    buf: Vec<u8>,
}

impl<R: Read> FrameReader<R> {
    pub fn new(inner: R) -> Self {
        Self { inner, buf: Vec::new() }
    }

    /// The stream (to set its read timeout).
    pub fn get_ref(&self) -> &R {
        &self.inner
    }

    /// The next frame. A read timeout of the stream gives [`Next::Timeout`].
    ///
    /// # Errors
    ///
    /// When the stream fails, closes in the middle of a frame, or sends a
    /// frame that is too large or of an unknown kind.
    pub fn poll(&mut self) -> io::Result<Next> {
        let mut chunk = [0_u8; 64 * 1024];
        loop {
            if let Some(frame) = self.take()? {
                return Ok(Next::Frame(frame));
            }
            match self.inner.read(&mut chunk) {
                Ok(0) if self.buf.is_empty() => return Ok(Next::Closed),
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    return Ok(Next::Timeout);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn take(&mut self) -> io::Result<Option<Frame>> {
        let Some(head) = self.buf.get(..5) else {
            return Ok(None);
        };
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let kind = head[4];
        let limit = match kind {
            KIND_JSON => MAX_JSON + 1,
            KIND_DATA => MAX_DATA + 9,
            k => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unknown frame kind {k}"))),
        };
        if len == 0 || len > limit {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("bad frame length {len}")));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let body: Vec<u8> = self.buf.drain(..4 + len).skip(5).collect();
        Ok(Some(match kind {
            KIND_JSON => Frame::Json(body),
            _ => {
                let Some(id) = body.get(..8) else {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "data frame without an id"));
                };
                let id = u64::from_be_bytes(id.try_into().unwrap_or_default());
                Frame::Data {
                    id,
                    bytes: body[8..].to_vec(),
                }
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gives its bytes a few at a time, with a timeout between pieces.
    struct Trickle {
        data: Vec<u8>,
        at: usize,
        tick: bool,
    }

    impl Read for Trickle {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.tick = !self.tick;
            if self.tick {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let n = buf.len().min(3).min(self.data.len() - self.at);
            buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    #[test]
    fn frames_survive_timeouts() {
        let mut data = Vec::new();
        write_json(&mut data, br#"{"v":1}"#).unwrap();
        write_data(&mut data, 9, &[1, 2, 3, 4, 5]).unwrap();
        let mut r = FrameReader::new(Trickle { data, at: 0, tick: false });
        let mut got = Vec::new();
        loop {
            match r.poll().unwrap() {
                Next::Frame(f) => got.push(f),
                Next::Timeout => {}
                Next::Closed => break,
            }
        }
        assert_eq!(
            got,
            [
                Frame::Json(br#"{"v":1}"#.to_vec()),
                Frame::Data {
                    id: 9,
                    bytes: vec![1, 2, 3, 4, 5]
                }
            ]
        );
    }

    #[test]
    fn refuses_garbage() {
        // An HTTP request (a browser poking at the port) is not a frame.
        let mut r = FrameReader::new(&b"GET / HTTP/1.1\r\nHost: x\r\n\r\n"[..]);
        assert!(r.poll().is_err());
        let mut r = FrameReader::new(&[0_u8, 0, 0, 3, 1, b'{'][..]);
        assert!(r.poll().is_err(), "closed in the middle of a frame");
    }
}
