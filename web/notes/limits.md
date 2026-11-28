---
title: What nudl does not do (v0.2.1)
status: stable
updated: 2026-11-27
---

What is missing or different today, so nobody installs nudl expecting it. This is a list of facts about 0.2.1, not a
plan: nothing here is announced.

## Printers and platforms

- **Only the Bambu Lab A1 and A1 mini.** No other Bambu printer, no other brand.
- **Windows and Android only.** No macOS, Linux or iOS builds. The Android app is arm64 only and needs Android 10 and
  a GPU with Vulkan.
- **Interface in Spanish only.**
- **Not on any store;** the Windows installer is not code-signed, so Windows SmartScreen may warn on first run.

## Slicing, compared with Bambu Studio

- **Fill patterns nudl lacks:** cross hatch, adaptive cubic, support cubic, 3D honeycomb, Hilbert curve, Archimedean
  chords, octagram spiral. A plate that asks for one is sliced with grid instead, and the app says so.
- **Supports:** no raft, no ironing of the support's top, no honeycomb support base. The organic tree's body is
  13–33% larger than Bambu's on the test models; normal supports with enforcers reach less far than Bambu's.
- **Painting:** support painting only; no colour painting (multi-colour by painting faces) and no seam painting. A
  3MF's colour painting is reported, not printed.
- **The support brush** lacks Bambu's section view (clipping plane), height-range brush and gap-fill tool.
- **No STEP import;** STL, OBJ and 3MF only. **One plate per project:** a 3MF's other plates and its stored print
  settings are not read; its geometry, parts and painting are.
- **Output differs a little** (`notes/parity.md`): time estimates about 4–5% longer, more retractions, fewer arcs.
- **The app and the command line** can give slightly different G-code for the same model: they round the vertices
  differently (about 1 µm) when placing it on the bed. Same weight, small differences in paths; byte-identical on
  models measured in whole millimetres.

## Phone

- **A big already-sliced file can close the app:** opening a `.gcode.3mf` of a full bed (for example 20 Benchys,
  about half a million toolpaths) needs a GPU buffer larger than wgpu allows.
- No support painting on the phone.
- With the screen off, Android cuts the app's network: the live tab and pairing need the phone awake with nudl in
  front.
- The camera through the relay is capped at `camera_relay_max_fps` frames per second; the A1 gives about
  `camera_lan_fps` per second anyway.
- The phone reaches printers only through a paired PC running the daemon; it never talks to a printer directly.

## Printing and the daemon

- **The printer needs LAN Only and Developer Mode** for nudl to start prints directly; otherwise the desktop app hands
  the file to Bambu Connect, where the user presses Print. The phone has no Bambu Connect route.
- **Real-printer testing is limited:** prints sent from nudl have been checked on one A1 (a 20×20×2 mm cube from the
  desktop app; a job from the phone through the daemon, accepted). The full printer control of the command line (fans,
  temperatures, homing, moving the axes, filament load/unload, G-code) is tested against a stand-in printer only.
- **No notifications;** the phone shows the state while the app is open.
- **The relay is n0's public one.** It is free and shared; nudl does not control its availability.
- **The tray panel shows the tray's own version number (0.1.0)** instead of the app's in 0.2.1.
