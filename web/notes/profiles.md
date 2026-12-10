---
title: Profiles
status: stable
updated: 2026-12-09
---

## Bambu Studio's system profiles, all of them

nudl carries every system profile Bambu Studio 02.07.01.62 installs inside every binary (desktop app, command line,
phone app): `profiles_total` profiles from `profiles_vendors` vendors (Bambu Lab's BBL set, BBL.json 02.07.00.08, and
the other vendors Bambu Studio ships): `profiles_machine_models` printer models, `profiles_machines` machines
(printer + nozzle), `profiles_processes` processes and `profiles_filaments` filaments.

- **Format:** one text file, minified JSON per profile, gzipped: `profile_bundle_raw_mb` MB of JSON in
  `profile_bundle_kb` KB (`profiles/system.gz`). The profiles are unchanged apart from the minifying; a profile's
  `inherits` resolves within its own vendor, as Bambu Studio loads each vendor apart. Options a profile leaves out
  take Bambu Studio's built-in defaults.
- **Read lazily:** the bundle is decompressed and indexed once, the first time a profile is needed; a profile is
  parsed only when it is used, and `inherits` chains are flattened as Bambu does.
- **Why all of them, and Bambu's:** see `decisions.md`. The bundle is Bambu Studio's set as it ships.

## What the pickers offer

- **Only printers whose output matches Bambu Studio's:** `machines_offered` printer + nozzle combinations
  (`machines_offered_bambu` of them Bambu Lab's), those that pass a parity gate run against Bambu Studio's own
  command line (`scripts/parity_all_machines.py`: a Benchy and a shelf with tree supports, each machine with its
  default process and filament; layers, start and end G-code, grams, time within 5%, material per layer). The list is
  `profiles/offered.txt`; the processes and filaments offered are those made for the printer chosen.
- **Printers by vendor:** the picker goes vendor → model → nozzle, as Bambu Studio's printer selection, with a search;
  the user's own printer presets are listed apart.
- **Other vendors' printers** slice with one filament, on one bed type (Bambu's Cool Plate temperatures), and export
  a plain `.gcode`: Bambu Studio's G-code writer for their firmware flavour (Marlin, Klipper, RepRapFirmware) and its
  time estimate. Sending is for Bambu printers only.

## The user's own presets

- **From Bambu Studio on the same PC:** nudl reads the user's Bambu Studio presets (machine, process, filament) and
  lists the compatible ones in its pickers, by the rules Bambu Studio uses (a user preset inherits a system one).
- **Imported into nudl:** a preset file (`.json`), a Bambu Studio config bundle (`.bbscfg`, `.bbsflmt`) or a `.zip` of
  them, through "Import profiles…", a drop on the window, or on the phone the picker, "Open with" or "Share".
  Bambu's import rules apply; a preset for a printer nudl does not offer is imported and the app says so. The phone
  has no Bambu Studio, so this is how a user's own preset reaches it.
- **Order:** imported presets, then Bambu Studio's user presets, then the bundled system profiles, then (only for a
  name the bundle lacks) an installed Bambu Studio's system folder. Every PC and the phone slice alike.

## What the app changes on top

- The settings panel changes options of the chosen process for this plate; changed options are marked, and the app
  remembers them per process between runs.
- The plate type follows what each printer model supports (`not_support_bed_type`).
- Opening a 3MF never loads its printer, filament or process: the user's choice stays. Per-object settings in it are
  read.
- A sent package must match the printer it goes to (printer model check in the daemon and in `nudl send`).
- A fill pattern nudl lacks is never replaced silently: the app and the command line say which one was used instead,
  and the package records it.
