---
title: What nudl is
status: stable
updated: 2026-12-09
---

nudl is a slicer for Bambu Lab printers (made on the A1 and A1 mini; the P1P, P1S, X1, X1 Carbon and X1E are offered
too), written in Rust, that slices on a Windows PC and on an Android phone, and sends the job to the printer itself.
It also slices for some other vendors' printers, one filament, as a plain `.gcode`. It is a port of Bambu Studio
(02.07.01.62) under AGPL-3.0-or-later: the same algorithms, the same profiles and the same G-code, checked against
Bambu Studio's own command line (`notes/parity.md`).

It has three pieces, built from one Rust workspace (`project_crates` crates):

| Piece | What it is | Where it runs |
| --- | --- | --- |
| **The app** (`apps/gui`) | Open a model, set it up on the plates, slice, look at the toolpaths, export or send. | Windows (desktop layout) and Android (the same code as a library, phone layout) |
| **The daemon**, `nudl-bridge` (`crates/bridge`, `crates/tray`) | Keeps one connection to each printer on the LAN, and serves the app on this PC and paired phones from anywhere. | The Windows PC, started at login, with an icon and a panel in the tray |
| **The command line**, `nudl` (`apps/cli`) | The same slicer and printer tools: `slice`, `bench`, `check`, `compare`, `printers`, `send`, `status`, `bridge`, `remote`. | Windows |

## A print job, end to end

1. **Slice** on the PC or on the phone. Both run the whole engine locally, with all of Bambu Studio's system profiles
   built in (`profiles_total` profiles in `profile_bundle_kb` KB). No account, no server.
2. **Check.** Every package nudl writes goes through `nudl check` (extrusion outside the bed or in the air, cold
   extrusion, layer counts, machine limits, the timelapse every layer the A1 needs...). The app shows
   "OK to print" or why not.
3. **Send.**
   - From the PC: straight to the printer on the LAN (MQTT + FTPS), through the daemon when it runs.
   - From the phone: over iroh (QUIC) to the daemon on the PC, directly when the networks allow and through a relay
     when they don't; the daemon uploads it to the printer on the LAN.
   - From the PC, without the printer's Developer Mode: through Bambu Connect, which opens with the file (the user
     presses Print there).
4. **Watch and control.** The phone sees the printer's live state (progress, layer, temperatures, HMS warnings), the
   camera, and the SD card's files, and can pause, resume, stop, change the speed level, switch the light, print a file
   again or delete it. Everything goes through the daemon's single MQTT connection.

The details of each hop are in `notes/print-job.md`.

## What is in 0.3.0

- Printers: A1 (0.4, 0.6 mm), A1 mini (0.2, 0.4, 0.6 mm), P1P, P1S, X1, X1 Carbon and X1E (0.2, 0.4, 0.6 mm), every
  plate type they support; sending to printers other than the A1 is not tested on a real printer yet. Some Anycubic,
  Creality, Elegoo, Geeetech and Qidi printers, one filament, exported as a plain `.gcode`. Only printers whose output
  matches Bambu Studio's are offered (`machines_offered`).
- Engine: Bambu's classic and Arachne walls, seams, most fill patterns, lightning, ironing, fuzzy skin, adaptive layer
  height and variable layer height, brims and skirts, normal and tree supports (organic, slim, strong, hybrid),
  painted supports, modifiers, negative volumes and per-object settings from a 3MF, several filaments with the AMS
  (filament changes and a prime tower), pause, filament change and custom G-code at a layer, arc fitting, Bambu's
  cooling and time estimate. What is missing is in `notes/limits.md`.
- The app: English or Spanish, desktop and phone layouts, several plates (pack into the fewest, arrange, orient, lock),
  move/rotate/scale handles, multi-select and undo, copies, fill the bed, lay on face, per-object settings, support
  painting (desktop), the user's own Bambu Studio presets, a toolpath preview of one plate or all plates at once,
  3MF and `.bread` projects, MakerWorld's "Open in Bambu Studio" links, export, send, pairing a phone with a QR code,
  crash backup, an updater.
- The daemon: one MQTT connection per printer shared by every client, remote access over iroh, the camera, SD files,
  a tray icon and panel.

## Numbers

- Benchy, sliced and exported: `bench_benchy_nudl_ms` ms with nudl against `bench_benchy_bambu_ms` ms with Bambu
  Studio's own command line on the same PC (`notes/performance.md`, where the other models and the caveats are).
- Installer `installer_mb` MB, APK `apk_mb` MB, Rust `rust_lines` lines.
