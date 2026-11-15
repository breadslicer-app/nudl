//! Finding printers on the LAN.
//!
//! Bambu printers announce themselves every ~5 s with an SSDP-style
//! `NOTIFY` (not standard SSDP: other ports). The packet alternates between
//! UDP 2021 (broadcast, what Bambu Studio listens on) and 1990 (multicast
//! 239.255.255.250). Its headers carry the IP (`Location`), serial (`USN`),
//! model (`DevModel.bambu.com`), name (`DevName.bambu.com`) and whether the
//! printer is in LAN-only mode (`DevConnect.bambu.com: lan`).

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};

use crate::{Error, Printer};

/// The ports the printers announce on.
const PORTS: [u16; 2] = [2021, 1990];
const MULTICAST: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);

/// A printer heard on the LAN.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub ip: String,
    pub serial: String,
    pub name: String,
    /// Bambu's model code (`N2S` for the A1).
    pub model: String,
    /// `lan` (LAN-only mode) or `cloud`.
    pub connect: String,
    /// `free` or `occupied` (bound to a Bambu account).
    pub bind: String,
    pub firmware: String,
}

impl Found {
    /// The printer, with the access code the user reads on its screen.
    #[must_use]
    pub fn to_printer(&self, access_code: &str) -> Printer {
        let mut p = Printer::new(&self.name, &self.ip, &self.serial, access_code);
        p.model.clone_from(&self.model);
        p
    }

    /// The model's commercial name (`Bambu Lab A1`), or the code.
    #[must_use]
    pub fn model_name(&self) -> &str {
        model_name(&self.model)
    }
}

/// The commercial name of a Bambu model code.
#[must_use]
pub fn model_name(code: &str) -> &str {
    match code {
        "N2S" => "Bambu Lab A1",
        "N1" => "Bambu Lab A1 mini",
        "C11" => "Bambu Lab P1P",
        "C12" => "Bambu Lab P1S",
        "C13" => "Bambu Lab X1E",
        "BL-P001" => "Bambu Lab X1 Carbon",
        "BL-P002" => "Bambu Lab X1",
        "O1D" => "Bambu Lab H2D",
        other => other,
    }
}

/// Listens for `timeout` (6 s catches every printer at least once) and
/// returns the printers heard, one per serial.
///
/// # Errors
///
/// Only when no discovery port can be opened at all.
pub fn discover(timeout: Duration) -> Result<Vec<Found>, Error> {
    let mut sockets = Vec::new();
    let mut last_err = None;
    for port in PORTS {
        match bind(port) {
            Ok(s) => sockets.push(s),
            Err(e) => last_err = Some(e),
        }
    }
    if sockets.is_empty() {
        return Err(Error::Io(last_err.unwrap_or_else(|| std::io::Error::other("no discovery port"))));
    }
    let deadline = Instant::now() + timeout;
    let mut found = BTreeMap::new();
    let mut buf = [0_u8; 2048];
    while Instant::now() < deadline {
        for s in &sockets {
            match s.recv_from(&mut buf) {
                Ok((n, from)) => {
                    let text = String::from_utf8_lossy(&buf[..n]);
                    if let Some(f) = parse_notify(&text, from) {
                        found.insert(f.serial.clone(), f);
                    }
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(e) => return Err(Error::Io(e)),
            }
        }
    }
    Ok(found.into_values().collect())
}

/// A UDP socket on `port`, shared with other listeners (Bambu Studio), in
/// the multicast group.
fn bind(port: u16) -> std::io::Result<UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    s.set_broadcast(true)?;
    s.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)).into())?;
    // Multicast is optional: broadcast on 2021 is enough.
    let _ = s.join_multicast_v4(&MULTICAST, &Ipv4Addr::UNSPECIFIED);
    let s: UdpSocket = s.into();
    s.set_read_timeout(Some(Duration::from_millis(100)))?;
    Ok(s)
}

/// Reads a Bambu `NOTIFY` (or `M-SEARCH` answer). `from` stands in for a
/// missing `Location`.
pub(crate) fn parse_notify(text: &str, from: SocketAddr) -> Option<Found> {
    let mut lines = text.lines();
    let first = lines.next()?.trim();
    if !(first.starts_with("NOTIFY") || first.starts_with("HTTP/1.1 200")) {
        return None;
    }
    let headers: BTreeMap<String, String> = lines
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            Some((k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        })
        .collect();
    let is_bambu = headers.contains_key("devmodel.bambu.com")
        || headers.get("nt").or_else(|| headers.get("st")).is_some_and(|v| v.contains("bambulab"));
    if !is_bambu {
        return None;
    }
    let serial = headers.get("usn")?.trim_start_matches("uuid:").to_owned();
    if serial.is_empty() {
        return None;
    }
    let get = |k: &str| headers.get(k).cloned().unwrap_or_default();
    let ip = headers
        .get("location")
        .filter(|l| !l.is_empty())
        .cloned()
        .unwrap_or_else(|| from.ip().to_string());
    let name = headers.get("devname.bambu.com").filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| serial.clone());
    Some(Found {
        ip,
        serial,
        name,
        model: get("devmodel.bambu.com"),
        connect: get("devconnect.bambu.com"),
        bind: get("devbind.bambu.com"),
        firmware: get("devversion.bambu.com"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A NOTIFY as captured from a P1S (community gist), with an A1's model.
    const NOTIFY: &str = "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nServer: UPnP/1.0\r\n\
Location: 192.168.3.8\r\nNT: urn:bambulab-com:device:3dprinter:1\r\nUSN: 03919A000000000\r\n\
Cache-Control: max-age=1800\r\nDevModel.bambu.com: N2S\r\nDevName.bambu.com: Taller A1\r\n\
DevSignal.bambu.com: -61\r\nDevConnect.bambu.com: lan\r\nDevBind.bambu.com: free\r\n\
Devseclink.bambu.com: secure\r\nDevVersion.bambu.com: 01.05.00.00\r\nDevCap.bambu.com: 1\r\n\r\n";

    fn from() -> SocketAddr {
        "192.168.3.8:1900".parse().unwrap()
    }

    #[test]
    fn reads_a_notify() {
        let f = parse_notify(NOTIFY, from()).unwrap();
        assert_eq!(f.ip, "192.168.3.8");
        assert_eq!(f.serial, "03919A000000000");
        assert_eq!(f.name, "Taller A1");
        assert_eq!(f.model_name(), "Bambu Lab A1");
        assert_eq!(f.connect, "lan");
        assert_eq!(f.firmware, "01.05.00.00");
        let p = f.to_printer("12345678");
        assert_eq!(p.model, "N2S");
        assert!(!format!("{p:?}").contains("12345678"));
    }

    #[test]
    fn ignores_other_devices() {
        let tv = "NOTIFY * HTTP/1.1\r\nNT: upnp:rootdevice\r\nUSN: uuid:tv\r\nLocation: http://x/\r\n\r\n";
        assert!(parse_notify(tv, from()).is_none());
        assert!(parse_notify("M-SEARCH * HTTP/1.1\r\n\r\n", from()).is_none());
    }
}
