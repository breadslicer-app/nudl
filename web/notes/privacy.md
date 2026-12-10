---
title: Privacy: what leaves your devices
status: stable
updated: 2026-12-09
---

nudl has no accounts, no servers of its own, no analytics and no crash reporting. Every network connection it makes
is listed here, from the source of v0.3.0.

| Connection | From | To | What goes over it |
| --- | --- | --- | --- |
| Update check | app (PC and phone) | `api.github.com`, then `github.com` for a download | A request for the repository's releases list (identified as `nudl/<version>`), 4 s after start; the installer or APK when the user accepts an update. A switch in Settings ("Check when nudl opens") turns the automatic check off. |
| MakerWorld link | app (PC and phone) | the site in the link: MakerWorld's file servers (`makerworld.com`, `bblmw.com`) or a bucket on `amazonaws.com` / `aliyuncs.com`, the sites Bambu Studio trusts; another site only if the user says yes (desktop) | Only when the user clicks MakerWorld's "Open in Bambu Studio" and the link reaches nudl (on Windows only with "Open MakerWorld links in nudl" on): one download of the model file the link names, at most 500 MB. Redirects are checked the same way. |
| Printer, LAN | PC (app or daemon, command line) | the printer's IP on the LAN | MQTT over TLS (state, commands), FTPS (uploads, SD files), the camera over TLS. Never leaves the LAN. |
| Printer discovery | PC | nothing: it listens | The printers' own UDP announcements on the LAN. |
| Phone ↔ PC | phone app, daemon | each other, directly or through n0's relay | iroh QUIC, end-to-end encrypted between the two keys. The relay (`relay_host`) sees that two keys talk and how much, not what. |
| Router port mapping | daemon | the LAN's router | A UPnP / NAT-PMP / PCP request for a port mapping, when the router offers it (iroh's `portmapper`). |
| Bambu Connect | desktop app | Bambu Connect on the same PC | Only when the user picks "Send with Bambu Connect": the file is handed to Bambu's app, which then talks to Bambu's services as it normally does. |

## What stays on the PC

- The printers' IPs, serial numbers and access codes (in the user's profile). The daemon never sends an access code
  or an IP to any client, local or remote; a paired phone gets each printer's name, model and serial number (the id
  requests use) and its state.
- The daemon's iroh key and the list of paired phones' keys, in files only the user can read.
- The log, rotated, with access codes redacted.
- The app's own files in the user's profile: the recent files list, a backup of a changed project (deleted when it is
  saved or closed cleanly), downloaded MakerWorld models, and a `panic.log` when the app crashes. None of it is sent
  anywhere.
- Mesh repair runs on the PC: nudl's own, or Caliper's command line when Caliper is installed (another local program;
  nudl never downloads or installs it).

## What stays on the phone

- The models and the slices: slicing is local.
- Its own iroh key and the paired PC's address (key, relay).
- The pairing secret is used once and never stored.

## The relay

n0 (the company behind iroh) runs the public relay nudl uses by default. It forwards QUIC packets between the phone and
the PC when they cannot reach each other directly, and helps them find a direct path. It cannot read them: the
encryption is end to end between the phone's key and the PC's key. It does see the two public keys, the IP addresses
that connect to it, and traffic volume and timing. When the direct path works, the traffic leaves the relay.

## Permissions on Android

Internet (updates, the PC), camera (only while scanning a pairing QR code, in nudl's own scanner), vibration (touch
feedback), and "install unknown apps" for updates. No location, contacts, storage or notifications.
