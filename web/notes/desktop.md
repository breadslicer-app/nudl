---
title: The desktop app (Windows)
status: stable
updated: 2026-12-09
---

`nudl-gui.exe`, Windows 10 and 11 (x64). Rust, with the interface in Slint and the 3D view on the GPU through wgpu
(Direct3D 12 on Windows). The interface is in English, with Spanish as a second language (Settings > Language).

## The window

- **nudl's own title bar** (Breadslicer's): it drags, maximises and snaps the window, and folds as the window narrows.
  A gear in it opens **Settings**: updates, "Bambu Studio compatible" projects, MakerWorld links, language, the start
  dialog and auto-backup, each with a line saying what it does.
- **Two steps across the top:** *Model* (set up the plates) and *Toolpaths*. Slicing runs by itself on a background
  thread whenever something changes (150 ms after the last change), so the toolpaths and the result card (time,
  grams, layers, "OK to print") are always current; there is no "Slice" button. Only plates that changed are sliced
  again.
- **Left:** the plates and their objects, the selected objects' position, rotation, size and mirror, and their own
  settings; tools down the side (open, add, arrange, lay on face, auto-orient, paint supports, model view, toolpath
  view, save project, export, send).
- **Right:** printer, process, filament and plate pickers (the printers nudl offers, `notes/profiles.md`, and the
  user's own Bambu Studio presets), the AMS filament slots, the settings, and the result.
- **Settings in two modes:** *Lite* (supports, brim, infill, walls, top and bottom layers) and *Advanced* (every
  option of the process profile, searchable, each one marked when it differs from the profile).
- **A start dialog** when nudl opens with nothing on the plates: reopen the last file, open a project, import a model,
  an empty plate, and the recent files with their picture. "Don't show at startup" turns it off.
- **Messages** by level (info, success, warning, error), gathered by kind ("Repaired 10 models", "3 objects did not
  fit on any plate") with their details, and a history under the bell.

## What it does

- **Opens** STL, OBJ, 3MF and `.bread` (Breadslicer's format), several files at once (they land together as one undo
  step and are arranged once), and `.gcode.3mf` files already sliced (read-only: shown and sent as they are). From a
  3MF it reads the plates, objects, parts, colours, painted supports, modifiers and negative volumes, per-object
  settings, layer ranges and layer height profiles, and pauses or custom G-code by layer; never its printer, filament
  or process (opening a file does not change the user's profiles). Meshes the slicer refuses are repaired as they
  load (with Caliper first when it is installed on the PC) and the app says what it repaired.
- **MakerWorld links:** with "Open MakerWorld links in nudl" on (Settings, off by default), MakerWorld's "Open in
  Bambu Studio" button downloads the model into nudl and opens it, with progress and Cancel. Bambu's trusted sites
  download without a question, any other site is asked first. Off, or nudl uninstalled, the links go back to the
  program that had them.
- **Plates:** several plates in Bambu Studio's layout (up to 36); an object belongs to the plate it stands on, one
  off every plate is flagged and never sliced. Add, rename, lock, move and delete plates (a menu on each plate, and
  Bambu's tools beside it in the 3D view); arrange (Bambu's arrange) and auto-orient a plate or the selection; fill
  the bed; **pack all into the fewest plates** (Shift+A: each object by its outline seen from above, turned to fit,
  with progress and Cancel; locked plates stay as they are).
- **Editing:** move, rotate and scale handles in the 3D view (Breadslicer's gizmo), multi-select (Shift/Ctrl+click, a
  box with Shift+drag, the object list), mirror, per-axis scale, copies, lay on face (Bambu's flat faces shown, the
  one under the mouse highlighted, a click lays it down), centre. The selection is drawn as an outline. Every plate
  edit can be undone and redone.
- **Per object:** its own layer height, wall loops, infill density, supports, support type and brim (one object or
  several at once), and a **variable layer height** profile: Adaptive, Smooth, Reset, or painted with the mouse on
  the profile's graph as in Bambu Studio. Such objects slice with their own settings, as Bambu Studio slices them.
- **Several filaments with the AMS:** each object or part on a slot, filament changes and a prime tower, grams per
  slot (Bambu printers only; other vendors' printers print one filament).
- **Support painting:** a brush, a sphere and a fill tool to force or block supports on the model's faces (Bambu's
  painter, the same data Bambu Studio reads), with undo.
- **Toolpath preview:** the toolpaths drawn as Bambu Studio's G-code viewer draws them (beads joined at the corners,
  its lighting), layer range slider, colour by feature or by filament; "This plate" or **"All plates"** (every
  plate's toolpaths at once, the slider by height, the totals and a line per plate).
- **Pause, filament change and custom G-code at a layer**, from the layer slider (a right click or the "+" beside its
  handle). The text says where the printer runs it: "Pause before layer 24 … layer 23 is finished". A filament change
  by height uses the AMS's own change, with no prime tower. Changing a mark does not slice again.
- **Saving and exporting:** save the project (Ctrl+S) as a 3MF, "Bambu Studio compatible" by default (Bambu Studio
  then opens it as its own project, plates and marks included), or as `.bread`, back into the `.bread` file it came
  from (keeping the other programs' data in it). Export one plate or all plates into one `.gcode.3mf`; for other
  vendors' printers a plain `.gcode` per plate. Send the plate chosen to a saved Bambu printer on the LAN or through
  Bambu Connect; pair a phone (a QR code); import presets ("Import profiles…": `.json`, `.bbscfg`, `.bbsflmt`,
  `.zip`).
- **Unsaved changes:** closing the window, opening a project in place of the plates or installing an update asks
  Save / Don't save / Cancel when the project changed. A changed project is backed up every few seconds (Bambu
  Studio's auto-backup, a switch in Settings) and offered back after a crash.
- Remembers the window, mode, plates and per-process changes between runs; checks for updates (see
  `install-and-updates.md`).

## How it is built

- The app is a library (`nudl_gui`); the Windows executable calls `run_desktop`, Android loads the same library. What
  differs lives in two places: file dialogs and storage (`platform.rs`) and the printer connection (on Windows the LAN
  and the daemon; on Android only the daemon, over iroh).
- Slint renders the interface with Skia on the same wgpu device as the 3D view; the plate, the model colours and the
  lighting mirror Breadslicer's shaders, the toolpaths Bambu Studio's G-code viewer shaders. The interface kit (theme,
  icons, controls, dialogs, the title bar) is Breadslicer's, copied as is.
- Each plate's slice is kept under a key of its content, so only the plates that changed are sliced again and undo
  brings slices back; the plate shown slices first, the others in the background, and a slice no longer wanted stops.
- The engine runs on rayon's thread pool; the allocator is mimalloc (about 15% faster slicing than the system one,
  measured when it was adopted).
- The app logs its own timings (open → first preview, change → preview, export, check, paint strokes); its
  `--screenshot <dir>` mode takes the pictures in `media/` with a fixed script.
