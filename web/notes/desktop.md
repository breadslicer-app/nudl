---
title: The desktop app (Windows)
status: stable
updated: 2026-11-27
---

`nudl-gui.exe`, Windows 10 and 11 (x64). Rust, with the interface in Slint and the 3D view on the GPU through wgpu
(Direct3D 12 on Windows). The interface is in Spanish in 0.2.1.

## The window

- **Two steps across the top:** *Modelo* (set up the plate) and *Recorridos* (the toolpaths). Slicing runs by itself
  on a background thread whenever something changes (150 ms after the last change), so the toolpaths and the result
  card (time, grams, layers, "OK para imprimir") are always current; there is no "Slice" button.
- **Left:** the scene's objects and their position, rotation and size; tools down the side (open, add, arrange, lay
  on face, auto-orient, paint supports, model view, toolpath view, save project, export, send).
- **Right:** printer, process, filament and plate pickers (Bambu's system profiles and the user's own Bambu Studio
  presets), the AMS filament slots, the settings, and the result.
- **Settings in two modes:** *Lite* (supports, brim, infill, walls, top and bottom layers) and *Avanzado* (every
  option of the process profile, searchable, each one marked when it differs from the profile).

## What it does

- Opens STL, OBJ and 3MF (several objects, Bambu's modifiers, negative volumes and support enforcers/blockers, painted
  supports, per-object filaments, filament changes by height) and `.gcode.3mf` files already sliced (read-only: shown
  and sent as they are).
- Plates with several objects: copies, arrange (Bambu's arrange with the libnest2d placer), auto-orient (Bambu's),
  fill the bed, lay on a face, centre.
- Several filaments with the AMS: each object or part on a slot, filament changes and a prime tower, grams per slot.
- Support painting: a brush, a sphere and a fill tool to force or block supports on the model's faces (Bambu's
  painter, the same data Bambu Studio reads), with undo.
- Toolpath preview: layer range slider, colour by feature or by filament.
- Export `.gcode.3mf`, save the plate as a 3MF project (Ctrl+S), send to a saved printer on the LAN or through Bambu
  Connect, pair a phone (a QR code), import presets (`.json`, `.bbscfg`, `.bbsflmt`, `.zip`).
- Remembers the window, mode, plate and per-process changes between runs; checks for updates (see
  `install-and-updates.md`).

## How it is built

- The app is a library (`nudl_gui`); the Windows executable calls `run_desktop`, Android loads the same library. What
  differs lives in two places: file dialogs and storage (`platform.rs`) and the printer connection (on Windows the LAN
  and the daemon; on Android only the daemon, over iroh).
- Slint renders the interface with Skia on the same wgpu device as the 3D view; the plate, the model colours and the
  lighting mirror Breadslicer's shaders. The interface kit (theme, icons, controls) is Breadslicer's, copied as is.
- The engine runs on rayon's thread pool; the allocator is mimalloc (about 15% faster slicing than the system one,
  measured when it was adopted).
- The app logs its own timings (open → first preview, change → preview, export, check, paint strokes); its
  `--screenshot <dir>` mode takes the pictures in `media/` with a fixed script.
