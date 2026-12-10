---
title: What nudl does not do (v0.3.0)
status: stable
updated: 2026-12-09
---

What is missing or different today, so nobody installs nudl expecting it. This is a list of facts about 0.3.0, not a
plan: nothing here is announced.

## Printers and platforms

- **Printed on: the A1 only.** nudl offers the Bambu Lab A1, A1 mini, P1P, P1S, X1, X1 Carbon and X1E, but prints
  sent from nudl have been checked on one A1 only (below). Sending to the others uses the same LAN protocol and has
  not been tried on a real printer. The X1's camera is not shown (it is an RTSP stream; nudl reads the A1's).
- **Only printers whose output matches Bambu Studio's are offered** (`machines_offered`, `notes/profiles.md`). Not
  offered: the A1 with a 0.2 mm nozzle, the A1 and A1 mini with 0.8 mm, the P1 and X1 with 0.8 mm, and Bambu's H2D,
  H2S, A2L and P2S, among others. Printers with two nozzles (H2D) are not supported at all.
- **Other vendors' printers** (Anycubic, Creality, Elegoo, Geeetech, Qidi) print **one filament**, are exported as a
  plain `.gcode` and are never sent by nudl: the file goes to the printer however that printer takes files.
- **Windows and Android only.** No macOS, Linux or iOS builds. The Android app is arm64 only and needs Android 10 and
  a GPU with Vulkan.
- **Interface in English and Spanish only.**
- **Not on any store;** the Windows installer is not code-signed, so Windows SmartScreen may warn on first run.

## Slicing, compared with Bambu Studio

- **Fill patterns nudl lacks:** cross hatch, adaptive cubic, support cubic, 3D honeycomb, Hilbert curve, Archimedean
  chords, octagram spiral. A plate that asks for one is sliced with grid instead, and the app says so.
- **Settings nudl does not apply** are told (in the app, the command line and the G-code), never ignored silently:
  among them spiral vase, print by object, raft, scarf seams, smooth timelapse, hole and contour compensation,
  pressure advance and custom before-layer G-code.
- **Supports:** no raft, no ironing of the support's top, no honeycomb support base. Normal supports with enforcers
  reach less far than Bambu's.
  On some figurines nudl finds fewer overhangs than Bambu Studio and prints clearly less support.
- **Painting:** support painting only; no colour painting (multi-colour by painting faces) and no seam painting. A
  3MF's colour painting is reported, not printed.
- **The support brush** lacks Bambu's section view (clipping plane), height-range brush and gap-fill tool.
- **No STEP import;** STL, OBJ, 3MF and `.bread` only. No export of STL or OBJ.
- **A 3MF's printer, filament and process are never loaded** (on purpose: opening a file does not change the user's
  profiles). Its plates, objects, painting, modifiers and per-object settings are read.
- **A filament change by height prints no prime tower** (the AMS's own change purges); Bambu Studio builds one.
- **Output differs a little** (`notes/parity.md`): more retractions and fewer arcs than Bambu Studio on the Benchy
  (measured on 0.2.1).
- **The app and the command line** can give slightly different G-code for the same model: they round the vertices
  differently (about 1 µm) when placing it on the bed. Same weight, small differences in paths; byte-identical on
  models measured in whole millimetres.

## `.bread` files

- An object with negative volumes cannot be saved as `.bread` (nudl says so; save it as 3MF).
- Moving a model leaves Breadslicer's resin supports in the file where they were.
- Support painting on a hollowed model is not saved into the `.bread`.

## Phone

- No support painting on the phone.
- The phone draws toolpaths up to a memory cap: with "All plates" a plate past it is marked as not shown.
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
  temperatures, homing, moving the axes, filament load/unload, G-code) is tested against a stand-in printer only. What
  an A1 does at a pause from nudl has not been watched on a real print.
- **No notifications;** the phone shows the state while the app is open.
- **The relay is n0's public one.** It is free and shared; nudl does not control its availability.
