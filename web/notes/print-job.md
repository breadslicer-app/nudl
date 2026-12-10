---
title: The path of a print job, hop by hop
status: stable
updated: 2026-12-09
---

For the page's network diagram: every hop a job and the printer's answers take, with the protocol, the port and who
can read what. Everything here is in v0.3.0's source (`crates/send`, `crates/bridge`), unchanged since v0.2.1 apart
from the plate (a job of several plates sends the plate chosen) and the printers it applies to (every Bambu printer
nudl offers; it was measured on an A1 only).

```
 phone (nudl app)                     PC (nudl-bridge daemon)                 printer (A1 / A1 mini)
 ┌──────────────┐   iroh: QUIC, TLS 1.3   ┌──────────────────┐   MQTT over TLS :8883   ┌──────────────┐
 │ slice, check │ ───────────────────────▶│ check again      │ ───────────────────────▶│ start, state │
 │              │◀─ state, camera, files ─│ one MQTT session │◀── state deltas ~2 s ───│              │
 └──────────────┘   direct (hole-punched) │ per printer      │   FTPS (implicit) :990  │ SD card      │
        │           or via n0's relay     │                  │ ───────────────────────▶│              │
        │                                 │                  │   camera, TLS :6000     │              │
        └─ desktop app on the PC ────────▶│ 127.0.0.1:47118  │◀──── JPEG frames ───────│              │
                                          └──────────────────┘                         └──────────────┘
```

## 1. Slicing (phone or PC)

The engine runs in the app's process, on a background thread, with Bambu's system profiles built into the binary. The
result is a Bambu `.gcode.3mf` (G-code, plate metadata, thumbnails) that passes `nudl check` before anything can send
it. Nothing leaves the device at this step.

## 2. Phone → PC: iroh

- **Transport:** QUIC with TLS 1.3 (iroh `iroh_version`, rustls on ring). Each side is a key pair; the public key is the
  identity QUIC authenticates. The daemon accepts the bridge protocol (ALPN `nudl/bridge/1`) only from keys it paired
  and closes any other right after the handshake.
- **Finding the PC:** no discovery service. The pairing ticket carries the daemon's key, its relay and its direct
  addresses. The daemon stays registered at one relay (`relay_host`, one of n0's public iroh relays, North America
  east), so the phone can always reach it through that relay; iroh then tries to punch a direct UDP path between the
  two NATs, and moves the connection to it when it works. On the same Wi-Fi the direct addresses connect at once.
- **What the relay sees:** encrypted QUIC packets between two public keys. It cannot read the job, the printer's
  state or the camera.
- **The protocol:** versioned JSON requests and events in length-prefixed frames, binary data (the job, camera
  frames, SD downloads) in data frames of up to 256 KB (`crates/bridge/src/protocol.rs`, `frame.rs`). The largest job
  the daemon takes is 256 MB.
- **Camera through the relay** is capped at `camera_relay_max_fps` frames per second; the A1 itself gives about
  `camera_lan_fps` per second.

## 3. Desktop app → PC daemon

The app on the same PC talks to the daemon over TCP on `127.0.0.1:47118` only (never on the LAN), with a random token
from the daemon's settings file in its first message. If no daemon answers, the app connects to the printer itself.

## 4. PC → printer: Bambu's LAN protocol

- **Control and state:** MQTT 3.1.1 over TLS on port 8883, user `bblp`, password the printer's access code. The daemon
  keeps one connection per printer and shares it with every client: the A1 takes `a1_mqtt_clients` LAN MQTT clients at
  once (Bambu Studio and Bambu Handy count too), and a fifth gets no TLS answer at all. It asks for a full state
  (`pushall`) and then gets deltas, about every 2 s from an idle A1; it pings every 20 s, drops a connection silent
  for 60 s and reconnects with a backoff from 1 s to 60 s.
- **Upload:** FTPS with implicit TLS on port 990 to the SD card's root, then an MQTT `project_file` command starts it
  (bed levelling and vibration calibration on, flow calibration and timelapse off unless the user switches them).
- **Camera:** the A1's own JPEG stream over TLS on port 6000, one connection per printer for every viewer. The X1's
  camera is an RTSP stream nudl does not read: the daemon answers "no camera" for it.
- **TLS to the printer:** the A1's certificates are self-signed X.509 v1. nudl pins the leaf's SHA-256 on first use
  and still verifies every handshake signature against that key.
- **Finding printers:** the printers announce themselves on UDP 2021 and 1990 every few seconds; `nudl printers
  discover` listens for those.
- **What the printer needs:** LAN Only mode and Developer Mode for third-party software to start prints (A1 firmware
  01.05 or newer). Without Developer Mode the desktop app hands the file to Bambu Connect instead.

## 5. Back to the phone

The daemon turns the printer's MQTT deltas into one state per printer (stage, progress, layer, time left,
temperatures, speed level, light, HMS warnings with Bambu's codes) and pushes it to every subscribed client. The camera
and the SD card's file list go the same way, on request.

## Measured once, on the real printer and phone

From the phone app's own log (v0.2.1, a mid-range Android phone, `[phone]` in `facts.toml`):
`phone_pair_ms` ms to pair by QR, `phone_connect_direct_ms` ms to connect directly afterwards, and
`phone_send_s` s from pressing send to the A1 accepting a `phone_send_kb` KB job (phone → PC over iroh, PC → A1
over FTPS, the start command, the printer's answer). One run each.
