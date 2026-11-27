//! A minimal FTPS client (implicit TLS, passive mode, binary upload): what
//! the printer's FTP server needs to take a file, and nothing else.
//!
//! The data connection follows Python's `ftplib` order, which Bambu's server
//! is known to accept: open the passive TCP connection, send `STOR`, wait
//! for the `150`, and only then do the TLS handshake on it (resuming the
//! control connection's session).

use std::io::Write as _;
use std::time::Duration;

use crate::Error;
use crate::tls::{TlsClient, TlsStream, close, finish_sending};

/// Upload chunk size: also how often `progress` is called.
const CHUNK: usize = 64 * 1024;

/// A logged-in FTPS session.
#[derive(Debug)]
pub(crate) struct Ftps {
    tls: TlsClient,
    ctrl: TlsStream,
    host: String,
    timeout: Duration,
    /// Bytes read from the control connection after the last full line.
    pending: Vec<u8>,
}

impl Ftps {
    /// Connects to `host:port` and logs in.
    pub(crate) fn login(
        tls: TlsClient,
        host: &str,
        port: u16,
        user: &str,
        password: &str,
        timeout: Duration,
    ) -> Result<Self, Error> {
        let ctrl = tls.connect(host, port, timeout)?;
        let mut s = Self {
            tls,
            ctrl,
            host: host.to_owned(),
            timeout,
            pending: Vec::new(),
        };
        s.expect_reply(&[220])?;
        let (code, msg) = s.command(&format!("USER {user}"))?;
        match code {
            230 => {}
            331 | 332 => {
                let (code, msg) = s.command(&format!("PASS {password}"))?;
                match code {
                    230 | 202 => {}
                    530 => return Err(Error::AccessDenied),
                    _ => return Err(Error::Ftp { code, message: msg }),
                }
            }
            530 => return Err(Error::AccessDenied),
            _ => return Err(Error::Ftp { code, message: msg }),
        }
        s.command_ok("PBSZ 0", &[200])?;
        s.command_ok("PROT P", &[200])?;
        s.command_ok("TYPE I", &[200])?;
        Ok(s)
    }

    /// The fingerprint of the server's certificate.
    pub(crate) fn fingerprint(&self) -> Option<String> {
        self.tls.seen()
    }

    /// Stores `data` as `path` (relative to the FTP root, the SD card).
    pub(crate) fn store(&mut self, path: &str, data: &[u8], progress: &mut dyn FnMut(u64, u64)) -> Result<(), Error> {
        let (code, msg) = self.command("PASV")?;
        if code != 227 {
            return Err(Error::Ftp { code, message: msg });
        }
        let port = passive_port(&msg).ok_or_else(|| Error::Ftp {
            code,
            message: format!("cannot read the passive address in {msg:?}"),
        })?;
        // The address in the reply is ignored: it can be the printer's
        // address on another interface. The port is what matters.
        let tcp = TlsClient::tcp(&self.host, port, self.timeout)?;
        let (code, msg) = self.command(&format!("STOR {path}"))?;
        if !matches!(code, 125 | 150) {
            return Err(Error::Ftp { code, message: msg });
        }
        let mut data_conn = self.tls.wrap(&self.host, tcp)?;
        let total = data.len() as u64;
        let mut sent = 0_u64;
        progress(0, total);
        for chunk in data.chunks(CHUNK) {
            data_conn.write_all(chunk)?;
            sent += chunk.len() as u64;
            progress(sent, total);
        }
        data_conn.flush()?;
        finish_sending(&mut data_conn)?;
        let (code, msg) = self.read_reply()?;
        drop(data_conn);
        if !matches!(code, 226 | 250) {
            return Err(Error::Ftp { code, message: msg });
        }
        Ok(())
    }

    /// `LIST dir` (the root when empty): the raw listing lines.
    pub(crate) fn list(&mut self, dir: &str) -> Result<Vec<String>, Error> {
        let line = if dir.is_empty() { "LIST".to_owned() } else { format!("LIST {dir}") };
        let mut raw = Vec::new();
        self.download(&line, &mut |chunk| {
            raw.extend_from_slice(chunk);
            Ok(())
        })?;
        Ok(String::from_utf8_lossy(&raw)
            .lines()
            .map(|l| l.trim_end().to_owned())
            .filter(|l| !l.is_empty())
            .collect())
    }

    /// `RETR path`, handing each piece to `sink`; returns the size.
    pub(crate) fn retrieve(
        &mut self,
        path: &str,
        sink: &mut dyn FnMut(&[u8]) -> std::io::Result<()>,
    ) -> Result<u64, Error> {
        self.download(&format!("RETR {path}"), sink)
    }

    /// `DELE path`.
    pub(crate) fn delete(&mut self, path: &str) -> Result<(), Error> {
        self.command_ok(&format!("DELE {path}"), &[250, 200])
    }

    /// A command whose answer comes on a data connection (`LIST`, `RETR`):
    /// passive TCP first, the command, its `150`, then TLS on the data
    /// connection, as for `STOR`. The server may end the data connection
    /// without a close_notify (the A1 never sends one): an EOF ends it.
    fn download(&mut self, line: &str, sink: &mut dyn FnMut(&[u8]) -> std::io::Result<()>) -> Result<u64, Error> {
        use std::io::Read as _;
        let (code, msg) = self.command("PASV")?;
        if code != 227 {
            return Err(Error::Ftp { code, message: msg });
        }
        let port = passive_port(&msg).ok_or_else(|| Error::Ftp {
            code,
            message: format!("cannot read the passive address in {msg:?}"),
        })?;
        let tcp = TlsClient::tcp(&self.host, port, self.timeout)?;
        let (code, msg) = self.command(line)?;
        if !matches!(code, 125 | 150) {
            return Err(Error::Ftp { code, message: msg });
        }
        let mut data_conn = self.tls.wrap(&self.host, tcp)?;
        let mut buf = vec![0_u8; CHUNK];
        let mut total = 0_u64;
        loop {
            match data_conn.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    sink(&buf[..n])?;
                    total += n as u64;
                }
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    return Err(Error::Timeout("the FTP data connection"));
                }
                Err(e) => return Err(e.into()),
            }
        }
        let (code, msg) = self.read_reply()?;
        drop(data_conn);
        if !matches!(code, 226 | 250) {
            return Err(Error::Ftp { code, message: msg });
        }
        Ok(total)
    }

    /// Says goodbye; errors do not matter any more.
    pub(crate) fn quit(mut self) {
        let _ = self.command("QUIT");
        close(self.ctrl);
    }

    fn command_ok(&mut self, line: &str, ok: &[u16]) -> Result<(), Error> {
        let (code, message) = self.command(line)?;
        if ok.contains(&code) {
            Ok(())
        } else {
            Err(Error::Ftp { code, message })
        }
    }

    fn command(&mut self, line: &str) -> Result<(u16, String), Error> {
        // One write, so the command and its CRLF go in one TLS record: the
        // A1's server takes each record as a command, and a lone "\r\n"
        // record gets its own reply (332), which shifts every later reply.
        self.ctrl.write_all(format!("{line}\r\n").as_bytes())?;
        self.ctrl.flush()?;
        self.read_reply()
    }

    fn expect_reply(&mut self, ok: &[u16]) -> Result<(), Error> {
        let (code, message) = self.read_reply()?;
        if ok.contains(&code) {
            Ok(())
        } else {
            Err(Error::Ftp { code, message })
        }
    }

    /// One reply, joining the lines of a multi-line one (`123-...` up to
    /// `123 ...`).
    fn read_reply(&mut self) -> Result<(u16, String), Error> {
        let first = self.read_line()?;
        let code = reply_code(&first).ok_or_else(|| Error::Ftp {
            code: 0,
            message: format!("unexpected reply {first:?}"),
        })?;
        let mut text = first.get(4..).unwrap_or("").to_owned();
        if first.as_bytes().get(3) == Some(&b'-') {
            let end = format!("{code} ");
            loop {
                let line = self.read_line()?;
                text.push('\n');
                if let Some(rest) = line.strip_prefix(&end) {
                    text.push_str(rest);
                    break;
                }
                text.push_str(&line);
            }
        }
        Ok((code, text))
    }

    fn read_line(&mut self) -> Result<String, Error> {
        let mut buf = [0_u8; 1024];
        loop {
            if let Some(i) = self.pending.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=i).collect();
                let s = String::from_utf8_lossy(&line);
                return Ok(s.trim_end_matches(['\r', '\n']).to_owned());
            }
            match crate::tls::read_some(&mut self.ctrl, &mut buf)? {
                Some(0) => return Err(Error::Ftp {
                    code: 0,
                    message: "the server closed the connection".into(),
                }),
                Some(n) => self.pending.extend_from_slice(&buf[..n]),
                None => return Err(Error::Timeout("an FTP reply")),
            }
        }
    }
}

fn reply_code(line: &str) -> Option<u16> {
    line.get(..3)?.parse().ok()
}

/// The port of a `227 Entering Passive Mode (h1,h2,h3,h4,p1,p2)` reply.
fn passive_port(msg: &str) -> Option<u16> {
    let open = msg.find('(')?;
    let close = msg[open..].find(')')? + open;
    let nums: Vec<u16> = msg[open + 1..close]
        .split(',')
        .map(|n| n.trim().parse().ok())
        .collect::<Option<_>>()?;
    let [_, _, _, _, hi, lo] = nums.as_slice() else {
        return None;
    };
    if *hi > 255 || *lo > 255 {
        return None;
    }
    Some(hi * 256 + lo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_passive_port() {
        assert_eq!(passive_port("Entering Passive Mode (192,168,1,20,195,80)."), Some(50000));
        assert_eq!(passive_port("Entering Passive Mode (10,0,0,1,0,21)"), Some(21));
        assert_eq!(passive_port("Entering Passive Mode"), None);
        assert_eq!(passive_port("(1,2,3,4,300,1)"), None);
    }

    #[test]
    fn reads_reply_codes() {
        assert_eq!(reply_code("220 ready"), Some(220));
        assert_eq!(reply_code("2x"), None);
    }
}
