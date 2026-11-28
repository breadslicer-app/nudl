---
title: The Android app
status: stable
updated: 2026-11-27
---

The same app as on Windows, built as `libnudl_gui.so` for arm64 Android phones, with a phone layout. It slices on the
phone: the whole engine and all of Bambu's system profiles are inside the APK (`apk_mb` MB). Android 10 or later
(`min_android`), arm64-v8a, a GPU with Vulkan.

## What it does

- **Open a model:** the system file picker, "Abrir con" and "Compartir" from other apps (STL, OBJ, 3MF, and preset
  files), or the built-in example (an arch).
- **Set up the plate by touch:** drag to move, a handle to turn, two fingers to twist, scale, copies, fill the bed,
  arrange ("Acomodar"), auto-orient, centre. A double tap starts selecting several objects; "Todos" selects them all.
  The bed's front is marked ("FRENTE").
- **Slice:** as on the desktop, by itself after every change. The bottom bar always shows time, grams and
  "OK para imprimir"; the panel below the view folds away. Tabs: *Ajustes* (the Lite settings), *Perfiles* (printer,
  process, filament, plate, imported presets) and *Impresoras*.
- **Save or share** the `.gcode.3mf`.
- **Impresoras:** the printers of the paired PC (see `bridge.md`): live state, camera, SD files (print again, delete),
  send the job just sliced with the same switches as the desktop (levelling, vibration and flow calibration,
  timelapse), pause, resume, stop, speed level and light.
- **Pairing:** "Leer QR", the app's own scanner, reads the QR code the PC shows; a `nudl://pair` link or a pasted code
  work too.
- **Updates:** the app checks GitHub's releases and installs the new APK through Android's installer (it asks for
  "install unknown apps" once).

## How it is built

- A `NativeActivity` loads the Rust library; Slint's android-activity backend draws the interface with Skia on the
  app's own wgpu device on Vulkan (Slint's Skia-on-wgpu has no OpenGL ES path, hence Android 10 and Vulkan).
- About `java_lines` lines of Java do what only Java can: the file picker and share intents, the camera for the QR
  scanner (Camera2, frames handed to Rust and decoded with `quircs`), the installer for updates.
- mimalloc needs `local_dynamic_tls` on Android (a library loaded with `dlopen` cannot use initial-exec TLS).
- Arranging and filling the bed run off the interface thread: Android kills an app that blocks for about 5 s.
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
