---
title: Speed against Bambu Studio, and how it was measured
status: draft
updated: 2026-11-27
---

**Pending:** the benchmark has not run yet (the PC was busy with other work all evening); the `bench_*` facts
and `data/bench.json` come in the next corpus update. The method below is final.

## The setup

- **PC:** `[pc]` in `facts.toml` (Ryzen 7 5800X, 8 cores / 16 threads, 32 GB, Windows 11 Pro), idle otherwise
  (the run waited for the CPU to stay under 15% for 90 s before starting). Models read from an NVMe SSD.
- **nudl 0.2.1** as installed by the published installer (release build).
- **Bambu Studio 02.07.01.62**, its own command line (`bambu-studio.exe --slice 0 --export-3mf`), the version nudl is
  ported from.
- **Same profiles on both sides:** Bambu's own A1 profiles (Bambu Lab A1 0.4 nozzle, 0.20mm Standard @BBL A1, Bambu
  PLA Basic @BBL A1), Cool Plate; per model the same overrides (supports on, Arachne walls).
- **7 runs of everything, medians reported;** every run is in `data/bench.json`.
- The script is `scripts/web_bench.py` in the repository.

## What is timed

Three numbers per model, because the two programs do not split their work the same way:

| Number | What it includes |
| --- | --- |
| **Bambu Studio, whole run** (`bench_<model>_bambu_ms`) | Starting `bambu-studio.exe` from the command line, loading its resources and the profiles, slicing, writing the `.gcode.3mf` (with its preview images), exiting. What a user waits for from a script. |
| **Bambu Studio, its own stage times** (`bench_<model>_bambu_stages_ms`) | The slicing and export times Bambu Studio itself reports in `result.json` (`sliced_time` + `export_time`): no start-up. |
| **nudl, whole run** (`bench_<model>_nudl_wall_ms`) | `nudl slice` from start to exit: start, load the mesh and the profiles, slice, write the `.gcode.3mf`, run the safety check on it, exit. The like-for-like comparison with Bambu's whole run. |
| **nudl, slice + export** (`bench_<model>_nudl_ms`) | `nudl bench`: slicing and writing the package in a running process (what the app does after every change), median of 7. Compare it with Bambu's own stage times. |

## The results

Benchy (the headline):

| | Bambu Studio | nudl | |
| --- | --- | --- | --- |
| Whole run | `bench_benchy_bambu_ms` ms | `bench_benchy_nudl_wall_ms` ms | `bench_benchy_speedup_wall` × |
| Slicing + export inside the program | `bench_benchy_bambu_stages_ms` ms | `bench_benchy_nudl_ms` ms | `bench_benchy_speedup_stages` × |

Every model is in `data/bench.json`; the facts `bench_<model>_*` cover benchy, benchy_sup (tree supports),
benchy_arachne, pin, arch, shelf_sup, arch_sup and mushroom_sup.

## Where the comparison flatters nudl, and where Bambu Studio does better

- **Start-up is part of the whole-run gap.** Bambu Studio's command line is the whole application
  (`bambu-studio.exe`) started without a window, loading its resources on every run; nudl's command line is a
  separate small program. Its own stage times
  (`bench_<model>_bambu_stages_ms`) leave start-up out and are the fairer comparison of the slicers themselves.
- **Bambu Studio writes more:** preview images of the plate and the model mesh go into its `.gcode.3mf`; nudl's
  package is smaller (`notes/parity.md`).
- **Bambu Studio does more per slice in some cases:** its output is the reference nudl is checked against, its time
  estimate is about 4–5% shorter and it makes about 8% fewer retractions on the Benchy, its tree supports are more
  compact, and it has features nudl lacks (`notes/limits.md`).
- **Not a GUI comparison.** In Bambu Studio's window slicing is a button; nudl's app slices by itself after every
  change. Neither GUI was timed here.
- **One PC.** Other CPUs will give other numbers; the ratio depends on cores (both slicers are multi-threaded).

## Single thread

The Benchy with nudl limited to one thread (`RAYON_NUM_THREADS=1`): `bench_benchy_single_thread_ms` ms for
slice + export (median of 7), against `bench_benchy_nudl_ms` ms on all 16 threads. Relevant to `wasm.md`.

## On the phone

Not a benchmark: single runs from the app's log on a mid-range Android phone (`notes/android.md`). The built-in
example, an arch, sliced in `phone_slice_arch_ms` ms there and in `bench_arch_nudl_ms` ms on the PC.
