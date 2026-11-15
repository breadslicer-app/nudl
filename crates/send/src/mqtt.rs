//! A minimal MQTT 3.1.1 client over a blocking stream: CONNECT, SUBSCRIBE,
//! PUBLISH (QoS 0 and 1), PUBACK, PING and DISCONNECT, which is all the
//! printer's broker is used for.
//!
//! Reads go through a buffer, so a read timeout in the middle of a packet
//! loses nothing: the rest arrives on the next poll.

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use crate::Error;
use crate::tls::{TlsStream, read_some, set_read_timeout};

/// A stream the client can set read timeouts on.
pub(crate) trait Transport: Read + Write {
    fn set_timeout(&mut self, d: Duration) -> io::Result<()>;
}

impl Transport for TlsStream {
    fn set_timeout(&mut self, d: Duration) -> io::Result<()> {
        set_read_timeout(self, d)
    }
}

/// A packet from the broker.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Packet {
    ConnAck { code: u8 },
    SubAck { id: u16, codes: Vec<u8> },
    Publish { topic: String, payload: Vec<u8> },
    PubAck { id: u16 },
    PingResp,
    /// Anything else: its packet type.
    Other(u8),
}

/// A connected client.
#[derive(Debug)]
pub(crate) struct Client<S: Transport> {
    stream: S,
    buf: Vec<u8>,
    next_id: u16,
}

impl<S: Transport> Client<S> {
    /// Sends CONNECT and waits for the CONNACK.
    pub(crate) fn connect(
        stream: S,
        client_id: &str,
        user: &str,
        password: &str,
        keepalive: Duration,
        timeout: Duration,
    ) -> Result<Self, Error> {
        let mut c = Self {
            stream,
            buf: Vec::new(),
            next_id: 1,
        };
        let mut body = Vec::new();
        put_str(&mut body, "MQTT");
        body.push(4); // protocol level 3.1.1
        body.push(0x80 | 0x40 | 0x02); // user name, password, clean session
        body.extend_from_slice(&u16::try_from(keepalive.as_secs()).unwrap_or(u16::MAX).to_be_bytes());
        put_str(&mut body, client_id);
        put_str(&mut body, user);
        put_str(&mut body, password);
        c.send(0x10, &body)?;
        match c.wait(timeout, |p| matches!(p, Packet::ConnAck { .. }))? {
            Some(Packet::ConnAck { code: 0 }) => Ok(c),
            Some(Packet::ConnAck { code: 4 | 5 }) => Err(Error::AccessDenied),
            Some(Packet::ConnAck { code }) => Err(Error::Mqtt(format!("connection refused (code {code})"))),
            _ => Err(Error::Timeout("the MQTT connection")),
        }
    }

    /// Subscribes to `topic` (QoS 0) and waits for the SUBACK.
    pub(crate) fn subscribe(&mut self, topic: &str, timeout: Duration) -> Result<(), Error> {
        let id = self.packet_id();
        let mut body = id.to_be_bytes().to_vec();
        put_str(&mut body, topic);
        body.push(0);
        self.send(0x82, &body)?;
        match self.wait(timeout, |p| matches!(p, Packet::SubAck { id: i, .. } if *i == id))? {
            Some(Packet::SubAck { codes, .. }) if codes.iter().all(|&c| c < 0x80) => Ok(()),
            Some(_) => Err(Error::Mqtt(format!("subscription to {topic} refused"))),
            None => Err(Error::Timeout("the MQTT subscription")),
        }
    }

    /// Publishes `payload`; with `qos1` the broker acknowledges it (the
    /// PUBACK is read by [`Self::poll`] like any packet).
    pub(crate) fn publish(&mut self, topic: &str, payload: &[u8], qos1: bool) -> Result<(), Error> {
        let mut body = Vec::with_capacity(topic.len() + payload.len() + 4);
        put_str(&mut body, topic);
        if qos1 {
            let id = self.packet_id();
            body.extend_from_slice(&id.to_be_bytes());
        }
        body.extend_from_slice(payload);
        self.send(if qos1 { 0x32 } else { 0x30 }, &body)
    }

    pub(crate) fn ping(&mut self) -> Result<(), Error> {
        self.send(0xC0, &[])
    }

    /// Sends DISCONNECT and gives the stream back.
    pub(crate) fn disconnect(mut self) -> S {
        let _ = self.send(0xE0, &[]);
        self.stream
    }

    /// Waits up to `timeout` for the next packet. Incoming QoS 1 publishes
    /// are acknowledged here.
    pub(crate) fn poll(&mut self, timeout: Duration) -> Result<Option<Packet>, Error> {
        let deadline = Instant::now() + timeout;
        let mut chunk = [0_u8; 16 * 1024];
        loop {
            if let Some((packet, ack)) = parse(&mut self.buf)? {
                if let Some(id) = ack {
                    self.send(0x40, &id.to_be_bytes())?;
                }
                return Ok(Some(packet));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            self.stream.set_timeout(left)?;
            match read_some(&mut self.stream, &mut chunk)? {
                Some(0) => return Err(Error::Mqtt("the printer closed the connection".into())),
                Some(n) => self.buf.extend_from_slice(&chunk[..n]),
                None => {}
            }
        }
    }

    /// Polls until a packet matching `want` arrives or `timeout` passes;
    /// others are dropped.
    fn wait(&mut self, timeout: Duration, want: impl Fn(&Packet) -> bool) -> Result<Option<Packet>, Error> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            match self.poll(left)? {
                Some(p) if want(&p) => return Ok(Some(p)),
                Some(_) => {}
                None => return Ok(None),
            }
        }
    }

    fn packet_id(&mut self) -> u16 {
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        id
    }

    fn send(&mut self, header: u8, body: &[u8]) -> Result<(), Error> {
        let mut packet = Vec::with_capacity(body.len() + 5);
        packet.push(header);
        put_len(&mut packet, body.len());
        packet.extend_from_slice(body);
        self.stream.write_all(&packet)?;
        self.stream.flush()?;
        Ok(())
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    let len = u16::try_from(s.len()).unwrap_or(u16::MAX);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&s.as_bytes()[..usize::from(len)]);
}

/// MQTT's variable-length "remaining length".
pub(crate) fn put_len(out: &mut Vec<u8>, mut len: usize) {
    loop {
        let mut byte = (len % 128) as u8;
        len /= 128;
        if len > 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if len == 0 {
            break;
        }
    }
}

/// Takes one full packet off the front of `buf`, with the id to acknowledge
/// for a QoS 1 publish. `None` while the packet is incomplete.
pub(crate) fn parse(buf: &mut Vec<u8>) -> Result<Option<(Packet, Option<u16>)>, Error> {
    let Some(&header) = buf.first() else {
        return Ok(None);
    };
    let mut len = 0_usize;
    let mut i = 1;
    loop {
        let Some(&b) = buf.get(i) else {
            return Ok(None);
        };
        len += usize::from(b & 0x7F) << (7 * (i - 1));
        i += 1;
        if b & 0x80 == 0 {
            break;
        }
        if i > 4 {
            return Err(Error::Mqtt("bad packet length".into()));
        }
    }
    if buf.len() < i + len {
        return Ok(None);
    }
    let body: Vec<u8> = buf.drain(..i + len).skip(i).collect();
    let short = || Error::Mqtt("truncated packet".into());
    let u16_at = |at: usize| -> Result<u16, Error> {
        Ok(u16::from_be_bytes([*body.get(at).ok_or_else(short)?, *body.get(at + 1).ok_or_else(short)?]))
    };
    let packet = match header >> 4 {
        2 => (Packet::ConnAck { code: *body.get(1).ok_or_else(short)? }, None),
        3 => {
            let qos = (header >> 1) & 3;
            let topic_len = usize::from(u16_at(0)?);
            let topic_end = 2 + topic_len;
            let topic = String::from_utf8_lossy(body.get(2..topic_end).ok_or_else(short)?).into_owned();
            let (ack, start) = if qos > 0 { (Some(u16_at(topic_end)?), topic_end + 2) } else { (None, topic_end) };
            let payload = body.get(start..).ok_or_else(short)?.to_vec();
            (Packet::Publish { topic, payload }, ack)
        }
        4 => (Packet::PubAck { id: u16_at(0)? }, None),
        9 => (
            Packet::SubAck {
                id: u16_at(0)?,
                codes: body.get(2..).unwrap_or_default().to_vec(),
            },
            None,
        ),
        13 => (Packet::PingResp, None),
        t => (Packet::Other(t), None),
    };
    Ok(Some(packet))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaining_length_round_trips() {
        for len in [0, 1, 127, 128, 16_383, 16_384, 2_097_151, 2_097_152] {
            let mut buf = vec![0x30];
            put_len(&mut buf, len);
            let topic_and_payload = len;
            buf.resize(buf.len() + topic_and_payload, 0);
            // A publish whose topic length is 0: the body is all payload.
            if len >= 2 {
                let at = buf.len() - len;
                buf[at] = 0;
                buf[at + 1] = 0;
                let Some((Packet::Publish { payload, .. }, None)) = parse(&mut buf).unwrap() else {
                    panic!("not a publish");
                };
                assert_eq!(payload.len(), len - 2);
                assert!(buf.is_empty());
            }
        }
    }

    #[test]
    fn waits_for_the_whole_packet() {
        let mut full = vec![0x32];
        let mut body = Vec::new();
        put_str(&mut body, "device/X/report");
        body.extend_from_slice(&7_u16.to_be_bytes());
        body.extend_from_slice(br#"{"print":{}}"#);
        put_len(&mut full, body.len());
        full.extend_from_slice(&body);
        let mut buf = full[..full.len() - 3].to_vec();
        assert!(parse(&mut buf).unwrap().is_none());
        buf.extend_from_slice(&full[full.len() - 3..]);
        let (p, ack) = parse(&mut buf).unwrap().unwrap();
        assert_eq!(ack, Some(7));
        assert_eq!(
            p,
            Packet::Publish {
                topic: "device/X/report".into(),
                payload: br#"{"print":{}}"#.to_vec()
            }
        );
    }

    #[test]
    fn reads_acks() {
        let mut buf = vec![0x20, 2, 0, 5, 0x90, 3, 0, 1, 0, 0x40, 2, 0, 9, 0xD0, 0];
        assert_eq!(parse(&mut buf).unwrap().unwrap().0, Packet::ConnAck { code: 5 });
        assert_eq!(
            parse(&mut buf).unwrap().unwrap().0,
            Packet::SubAck { id: 1, codes: vec![0] }
        );
        assert_eq!(parse(&mut buf).unwrap().unwrap().0, Packet::PubAck { id: 9 });
        assert_eq!(parse(&mut buf).unwrap().unwrap().0, Packet::PingResp);
        assert!(buf.is_empty());
    }
}
