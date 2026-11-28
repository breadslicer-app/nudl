---
title: What nudl is
status: stable
updated: 2026-11-27
---

nudl is a slicer for the Bambu Lab A1 and A1 mini, written in Rust, that slices on a Windows PC and on an Android
phone, and sends the job to the printer itself. It is a port of Bambu Studio (02.07.01.62) under AGPL-3.0-or-later:
the same algorithms, the same profiles and the same G-code, checked against Bambu Studio's own command line
(`notes/parity.md`).

It has three pieces, built from one Rust workspace (`project_crates` crates):

| Piece | What it is | Where it runs |
| --- | --- | --- |
| **The app** (`apps/gui`) | Open a model, set it up on the plate, slice, look at the toolpaths, export or send. | Windows (desktop layout) and Android (the same code as a library, phone layout) |
| **The daemon**, `nudl-bridge` (`crates/bridge`, `crates/tray`) | Keeps one connection to each printer on the LAN, and serves the app on this PC and paired phones from anywhere. | The Windows PC, started at login, with an icon and a panel in the tray |
| **The command line**, `nudl` (`apps/cli`) | The same slicer and printer tools: `slice`, `bench`, `check`, `compare`, `printers`, `send`, `status`, `bridge`, `remote`. | Windows |

## A print job, end to end

1. **Slice** on the PC or on the phone. Both run the whole engine locally, with all of Bambu's system profiles built
   in (`profiles_total` profiles in `profile_bundle_kb` KB). No account, no server.
2. **Check.** Every package nudl writes goes through `nudl check` (extrusion outside the bed or in the air, cold
   extrusion, layer counts, machine limits, the timelapse every layer the A1 needs...). The app shows
   "OK para imprimir" or why not.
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

## What is in 0.2.1

- Printers: A1 and A1 mini, every nozzle Bambu ships (0.2, 0.4, 0.6, 0.8 mm), every plate type they support.
- Engine: Bambu's classic and Arachne walls, seams, most fill patterns, lightning, ironing, fuzzy skin, adaptive layer
  height, brims and skirts, normal and tree supports (organic, slim, strong, hybrid), painted supports, modifiers and
  negative volumes from a 3MF, several filaments with the AMS (filament changes and a prime tower), arc fitting,
  Bambu's cooling and time estimate. What is missing is in `notes/limits.md`.
- The app: desktop and phone layouts, plates with several objects, copies, arrange, auto-orient, fill the bed, support
  painting (desktop), the user's own Bambu Studio presets, a layer-by-layer toolpath preview, export, send, pairing a
  phone with a QR code, an updater.
- The daemon: one MQTT connection per printer shared by every client, remote access over iroh, the camera, SD files,
  a tray icon and panel.

## Numbers

- Benchy, sliced and exported: `bench_benchy_nudl_ms` ms with nudl against `bench_benchy_bambu_ms` ms with Bambu
  Studio's own command line on the same PC (`notes/performance.md`, where the other models and the caveats are).
- Installer `installer_mb` MB, APK `apk_mb` MB, Rust `rust_lines` lines.
