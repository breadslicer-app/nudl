---
title: The Android app
status: stable
updated: 2026-12-09
---

The same app as on Windows, built as `libnudl_gui.so` for arm64 Android phones, with a phone layout. It slices on the
phone: the whole engine and all of Bambu's system profiles are inside the APK (`apk_mb` MB). Android 10 or later
(`min_android`), arm64-v8a, a GPU with Vulkan. The interface is in English, with Spanish as a second language.

## What it does

- **Open a model:** the system file picker (STL, OBJ, 3MF, `.bread`; several files at once land together), "Open with"
  and "Share" from other apps (STL, OBJ, 3MF, and preset files), the built-in example (an arch), or the start card
  with the recent files.
- **MakerWorld links:** nudl is offered for MakerWorld's "Open in Bambu Studio" links; a link from one of Bambu's
  trusted sites downloads, with progress and Cancel, and opens (a link to any other site is not opened).
- **Set up the plates by touch:** several plates (a strip under the top bar, each plate's sheet: rename, lock, orient,
  move), one finger on the move/rotate/scale handles (Move, Rotate and Scale chips), two fingers to twist, copies,
  fill the bed, arrange, pack into the fewest plates, auto-orient, lay on face (a tap lays the face), centre, undo and
  redo. A double tap starts selecting several objects; "All" selects them all. The bed's front is marked ("FRONT").
- **Per object:** its own settings and its variable layer height profile, in the object's sheet.
- **Slice:** as on the desktop, by itself after every change. The bottom bar always shows time, grams and
  "OK to print"; the panel below the view folds away. Tabs: *Settings* (the Lite settings), *Profiles* (printer,
  process, filament, plate, imported presets, and the app's own settings: updates, Bambu Studio compatible projects,
  language, start card, auto-backup) and *Printers*.
- **Toolpaths:** one plate or all plates at once; pauses, filament changes and custom G-code are added on the layer
  slider with a long press.
- **Save or share** the `.gcode.3mf` (a plain `.gcode` for other vendors' printers), or the project as 3MF or
  `.bread`. A changed project is backed up when nudl goes to the background, and offered back after a crash.
- **Printers:** the printers of the paired PC (see `bridge.md`): live state, camera, SD files (print again, delete),
  send the plate just sliced with the same switches as the desktop (levelling, vibration and flow calibration,
  timelapse), pause, resume, stop, speed level and light.
- **Pairing:** "Scan QR", the app's own scanner, reads the QR code the PC shows; a `nudl://pair` link or a pasted code
  work too.
- **Updates:** the app checks GitHub's releases and installs the new APK through Android's installer (it asks for
  "install unknown apps" once).

## How it is built

- A `NativeActivity` loads the Rust library; Slint's android-activity backend draws the interface with Skia on the
  app's own wgpu device on Vulkan (Slint's Skia-on-wgpu has no OpenGL ES path, hence Android 10 and Vulkan).
- About `java_lines` lines of Java (counted at 0.2.1) do what only Java can: the file picker and share intents, the
  MakerWorld link intent, the camera for the QR scanner (Camera2, frames handed to Rust and decoded with `quircs`), the
  installer for updates.
- mimalloc needs `local_dynamic_tls` on Android (a library loaded with `dlopen` cannot use initial-exec TLS).
- Arranging, packing and filling the bed run off the interface thread: Android kills an app that blocks for about 5 s.
- With the screen off Android cuts the app's network (Doze), so the live tab and pairing work with the phone awake and
  nudl in front.

## Measured on the phone

From the app's own log (`adb logcat -s nudl`), v0.2.1, release build, on a mid-range Android phone (`[phone]`):

| What | Time |
| --- | --- |
| Cold start to the first frame | `phone_first_frame_ms` ms |
| Slicing the built-in example (arch, default A1 profiles) | `phone_slice_arch_ms` ms |
| Opening it to its first toolpath preview (includes the 150 ms wait after a change) | `phone_open_preview_ms` ms |

One run each, from normal use, not a benchmark. The same arch on the benchmark PC: `bench_arch_nudl_ms` ms
(`notes/performance.md`). The Benchy was not measured on the phone: it was locked when the numbers were taken.
