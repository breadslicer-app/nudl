---
title: The daemon, nudl-bridge
status: stable
updated: 2026-12-09
---

`nudl-bridge.exe` runs on the Windows PC from login, with no console window. It owns the connection to every saved
printer and serves two kinds of clients through one protocol: programs on this PC (the desktop app, the `nudl` command
line, the tray) and paired phones from anywhere.

## Why a daemon on the PC

- Bambu's LAN mode needs a peer on the printer's network. The PC is there, and is usually on.
- The A1 takes `a1_mqtt_clients` LAN MQTT clients at once (measured, firmware 01.07.02.00); a fifth hangs. One shared
  connection per printer means the desktop app, the command line and every phone count as one.
- The printer's access code and IP stay on the PC. The daemon never gives them to any client, local or remote.
- Prints from any client start over the same connection, after `nudl check` passes on the PC.

## Inside

- **One MQTT session per printer** (`crates/send`): TLS, `pushall`, deltas merged into a full state, ping every 20 s,
  a connection silent for 60 s dropped and reconnected with a backoff from 1 s to 60 s (a Wi-Fi drop otherwise leaves
  it open forever).
- **Clients:** the local transport is TCP on `127.0.0.1` only (port 47118), with a fresh random 256-bit token written
  in the user's profile at every start (other users of the PC and web pages can reach the port but cannot read the
  token); the remote transport is iroh. Both run the same session code: a client says hello, lists printers,
  subscribes to their state, and sends requests (print, pause, resume, stop, control, files, camera).
- **Print:** the job arrives in data frames (up to 256 MB), the daemon checks it, uploads it by FTPS to the SD card and
  starts it over its MQTT session. A file that fails the check is refused unless the client forces it.
- **Camera:** one TLS connection to the printer's camera for all viewers; frames to remote viewers through the relay
  are capped at `camera_relay_max_fps` per second.
- **SD card:** list, download, delete, print again.
- **Control:** speed level and light from the phone; the command line also has fans, temperatures, homing, moving
  the axes, loading and unloading filament and G-code lines, using Bambu Studio's own MQTT payloads. Moves and
  filament changes are refused while printing.
- **Threads, not async:** the core is plain blocking threads; iroh runs on its own Tokio runtime and each QUIC
  stream is wrapped as a blocking reader and writer.
- **Log:** rotated at 1 MB, three files kept, access codes redacted.

## Remote access: iroh

- **Identity:** the daemon's iroh key is created on first start in a file only the user can read. Phones get in only
  by pairing; their public keys are kept in a list on the PC, and a key not on it is closed right after the QUIC
  handshake. The list is watched: revoking a phone (tray, desktop app or `nudl bridge revoke`) closes it at once.
- **Relay:** one pinned relay, `relay_host` (one of n0's public relays), set in the daemon's settings and carried in
  the ticket. No discovery service: the ticket is all the phone needs to find the PC again. `nudl bridge relay URL`
  points the daemon at another relay.
- **Direct paths:** iroh punches holes through both NATs and moves the connection off the relay when it can; it also
  asks the router for a port mapping (UPnP / NAT-PMP / PCP) when there is one. The app shows "Directo" or "Por el
  relevo" with the round-trip time.

## Pairing: a QR code

1. The PC shows a QR code (desktop app: "Vincular celular"; tray panel; `nudl bridge pair`). It holds a ticket: the
   daemon's key, its relay and direct addresses, the PC's name, and a random secret of `pairing_secret_bits` bits.
2. The ticket is good once, for `pairing_ttl_min` minutes. It is never printed as text, never logged; the window gets
   only the QR's pixels.
3. The phone scans it with nudl's own scanner, connects on a separate protocol (ALPN `nudl/pair/1`, open only while a
   ticket is), and sends the secret and its name. The daemon compares in constant time, stores the phone's key and
   closes. `pairing_max_failures` wrong secrets cancel the ticket.
4. From then on the phone connects with its key; there is no password to remember or leak.

## The tray

- An icon in the Windows tray, a menu, and a panel (Slint's software renderer, the same interface kit as the app):
  the printers and their state, a pairing QR, remote access status and relay, who is connected now, paired phones
  (revoke), "Open nudl". In English or Spanish, as the app is set.
- It is a client of the daemon like any other, on its own thread: if it fails, the daemon goes on.
- Login start is a value under the user's `Run` registry key (no admin, no Task Scheduler: a scheduled task is
  stopped after 72 hours by default and does not start on battery).

## What the phone can do through it (0.3.0)

Live state (stage, progress, layer, time left, temperatures, HMS warnings), the camera, the SD card's files (print
again, delete), sending a sliced plate with its switches, pause, resume, stop, speed level and light.
