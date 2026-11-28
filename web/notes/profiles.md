---
title: Profiles
status: stable
updated: 2026-11-27
---

## Bambu's own, all of them

nudl carries Bambu's whole BBL system profile set inside every binary (desktop app, command line, phone app):
`profiles_total` profiles: `profiles_machine_models` printer models, `profiles_machines` machines (printer + nozzle),
`profiles_processes` processes and `profiles_filaments` filaments, from BBL.json version 02.07.00.08 as Bambu Studio
02.07.01.62 installs them.

- **Format:** one text file, minified JSON per profile, gzipped: `profile_bundle_raw_mb` MB of JSON in
  `profile_bundle_kb` KB (`profiles/bbl-system.gz`). The profiles are unchanged apart from the minifying.
- **Read lazily:** the bundle is decompressed and indexed once, the first time a profile is needed; a profile is
  parsed only when it is used, and `inherits` chains are flattened as Bambu does.
- **Why all of them, and Bambu's:** see `decisions.md`. The bundle is Bambu's set as it ships; the pickers offer the A1
  and A1 mini (every nozzle) and the processes and filaments made for them.

## The user's own presets

- **From Bambu Studio on the same PC:** nudl reads the user's Bambu Studio presets (machine, process, filament) and
  lists the compatible ones in its pickers, by the rules Bambu Studio uses (a user preset inherits a system one).
- **Imported into nudl:** a preset file (`.json`), a Bambu Studio config bundle (`.bbscfg`, `.bbsflmt`) or a `.zip` of
  them, through "Importar perfiles…", a drop on the window, or on the phone the picker, "Abrir con" or "Compartir".
  Bambu's import rules apply. The phone has no Bambu Studio, so this is how a user's own preset reaches it.
- **Order:** imported presets, then Bambu Studio's user presets, then the bundled system profiles, then (only for a
  name the bundle lacks) an installed Bambu Studio's system folder. Every PC and the phone slice alike.

## What the app changes on top

- The settings panel changes options of the chosen process for this plate; changed options are marked, and the app
  remembers them per process between runs.
- The plate type follows what each printer model supports (`not_support_bed_type`).
- A sent package must match the printer it goes to (printer model check in the daemon and in `nudl send`).
- A fill pattern nudl lacks is never replaced silently: the app and the command line say which one was used instead,
  and the package records it.
