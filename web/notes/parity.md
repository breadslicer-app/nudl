---
title: How close nudl's output is to Bambu Studio's
status: stable
updated: 2026-12-09
---

nudl is checked against Bambu Studio's own command line, not against how a print looks. The tool is `nudl compare
<bambu.gcode.3mf> <nudl.gcode.3mf>`; the raw output for the Benchy is `data/compare-benchy.json`, and the other bench
models' comparisons are in `data/bench.json` (`compare` of each model).

**The table below was measured on nudl 0.2.1 and has not been taken again for 0.3.0.** 0.3.0 changes what it
compares: the A1 and A1 mini are now timed with Bambu Studio's own estimator and count layers as it does (0.2.1 used
nudl's planner), and the organic tree supports were ported again from Bambu Studio's code. Until it is measured
again, quote it as 0.2.1's.

## Every printer nudl offers

Since 0.3.0 the pickers offer only the printers that pass a parity gate (`scripts/parity_all_machines.py`): each
machine preset of every vendor, with its default process and filament, slices a Benchy and a shelf with tree
supports in Bambu Studio's command line and in nudl, and both outputs must agree on the layers, the start and end
G-code, the grams, the time (within 5%) and the material per layer. `machines_offered` pass (`profiles/offered.txt`);
the others are listed in `notes/limits.md`.

## How the comparison is set up

- Bambu Studio 02.07.01.62 (the version nudl is ported from), its command line, with nudl's flattened copy of Bambu's
  own A1 profiles: Bambu Lab A1 0.4 nozzle, 0.20mm Standard @BBL A1, Bambu PLA Basic @BBL A1.
- The same plate on both sides (Cool Plate, what the command-line oracle uses).
- Bambu's command line clamps the A1's x/y acceleration to 6000 mm/s² (`cli_safe_acceleration` in its resources),
  where Bambu's GUI and nudl use the profile's 12000. To compare times like with like, nudl slices with
  `machine_max_acceleration_x/y=6000`.

## Benchy (2026-11-27, nudl 0.2.1)

| | Bambu Studio | nudl | |
| --- | --- | --- | --- |
| Layers | 240 | 240 | same |
| Start G-code | 442 lines | 442 lines | identical |
| End G-code | 119 lines | 119 lines | one line differs: `Y128` vs `Y127.999` (rounding) |
| Estimated print time | `parity_benchy_time_bambu_s` s | `parity_benchy_time_nudl_s` s | nudl +`parity_benchy_time_pct` % |
| Filament | `parity_benchy_filament_bambu_g` g | `parity_benchy_filament_nudl_g` g | `parity_benchy_filament_pct` % |
| Outer wall volume | 2413 mm³ | 2413 mm³ | same |
| Inner wall volume | 2396 mm³ | 2395 mm³ | same |
| Sparse infill volume | 1278 mm³ | 1273 mm³ | −0.4% |
| Travel | 116.9 m | 115.1 m | −1.6% |
| Retractions | `parity_benchy_retractions_bambu` | `parity_benchy_retractions_nudl` | +`parity_benchy_retractions_pct` % |
| Arcs (G2/G3) | 11157 | 9214 | −17.4% |

## What this means, honestly

- **Same printer setup, same layers, same start sequence.** The printer sees the same machine commands before the
  first layer as with Bambu Studio.
- **Walls match to the cubic millimetre;** infill within half a percent; filament within `parity_benchy_filament_pct`
  %.
- **nudl 0.2.1's time estimate was about 4–5% longer than Bambu's** for the same model. Its time model is Bambu's
  (`GCodeProcessor`'s rules, the cooling buffer, the start G-code timed the same way), so the difference comes from
  the paths: more retractions (each one is a z-hop on the A1) and shorter arcs. Whether the real print takes longer
  by the same amount has not been measured on the printer.
- **More retractions** (+`parity_benchy_retractions_pct` %): Bambu's retraction rule is ported, the extra ones come
  from path structure (sparse lines not linked along the walls as Bambu links them).
- **Some features differ by more:** "floating vertical shell" −13.5%, internal solid infill +5.2%, bridges +3.8% in
  volume. Supports differed the most in 0.2.1: the organic tree's body was 13–33% larger than Bambu's on the test
  models; 0.3.0 ports the tree again (not measured again here).
- **Packages are smaller** because nudl's `.gcode.3mf` carries no copy of the model mesh and fewer preview images;
  the G-code inside is the same size (−0.2%).
- The gram figure Bambu's command line reports itself (11.74 g) is computed differently from `nudl compare`'s (which
  reads both G-code files the same way); the table uses `nudl compare`'s numbers for both.

## On the printer

The comparison above is of files. Prints on the real A1 from nudl's packages: a 20×20×2 mm cube sent from the desktop
app over the LAN printed correctly (2026-11-26), and a job sliced on the phone was sent through the daemon and
accepted by the A1 (2026-11-27). No side-by-side prints against Bambu Studio's own have been made.
