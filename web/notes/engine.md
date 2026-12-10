---
title: The engine: Bambu Studio's slicer, in Rust
status: stable
updated: 2026-12-09
---

`crates/engine` (slicing to toolpaths), `crates/gcode` (G-code, cooling, time, arcs, the `.gcode.3mf`),
`crates/geom` (integer geometry on Clipper2), `crates/profile` (Bambu's profiles), `crates/model` (meshes, plates,
3MF), `crates/paint` (Bambu's triangle painter), `crates/check` (the safety check). About `engine_lines` lines of
Rust in the engine crate alone, `rust_lines` in the workspace (`rust_files` files, tests included).

## Ported from Bambu Studio 02.07.01.62

| Stage | What it is in Bambu Studio | In nudl |
| --- | --- | --- |
| Slicing | mesh → layers, slice closing (0.049 mm) | ported |
| Walls | classic perimeters and Arachne (variable width, Voronoi-based) | both; classic is the A1 default |
| Seams | SeamPlacer (visibility by ray casting) | ported, run beside slicing |
| Wall order | `traverse_loops`, inner/outer orders | ported |
| Surfaces | top, bottom, bridges, internal solid, floating shells | ported |
| Fills | rectilinear (monotonic, zig-zag, aligned), line, grid, triangles, tri-hexagon, cubic, star, honeycomb, gyroid, concentric, lightning | ported; the missing ones are in `limits.md` |
| Gap fill | thin fills along a medial axis | a different medial axis (below), same output rules |
| Supports | normal, organic tree, slim / strong / hybrid trees, painted and volume enforcers/blockers | ported, line by line (the organic tree again in 0.3.0: tips, growth, branch meshes, toolpaths) |
| Brim and skirt | including the auto brim per object | ported |
| Modifiers | modifier parts, negative volumes, per-object settings and layer ranges from a 3MF | ported |
| Objects with their own settings | each object sliced with its own `PrintObjectConfig` and layers, merged by Z; the conflict check between objects | ported (0.3.0) |
| Variable layer height | `Slicing.cpp`: adaptive, smoothing, the per-object profile | ported (0.3.0) |
| Pause, filament change, custom G-code at a layer | `CustomGCode`, `custom_gcode_per_layer.xml` | ported (0.3.0); a filament change by height prints no prime tower (below) |
| Other printers | Bambu's G-code writer per firmware flavour (Marlin, Klipper, RepRapFirmware) for other vendors | ported (0.3.0), one filament |
| Several filaments | extruder order, flush volumes, prime tower | ported (plain square tower) |
| Ironing, fuzzy skin, adaptive layer height | | ported |
| G-code | Bambu's templates, A1 start/end, timelapse placement, arc fitting (ArcFitter) | ported, arcs byte-identical to the port's reference |
| Cooling and time | CoolingBuffer, GCodeProcessor's estimate | ported; every printer timed by it since 0.3.0, the A1 and A1 mini included |
| Arrange, orient, fill bed | `Arrange.cpp` + libnest2d NFP placer, `Orient.cpp`, `FillBedJob` | ported |

## Rules the port keeps

- **Integer nanometres** everywhere; millimetres only in the G-code writer.
- **Bambu's order.** Passes that depend on a C++ `std::list`'s order, a hash set's iteration order, MSVC's `rand()`
  (an LCG seeded with 1) or MSVC's `stable_sort` with a non-strict comparator keep that behaviour, because the output
  depends on it.
- **Bambu's coordinates where Bambu's rounding depends on them:** the tree supports run in object-centred coordinates
  as Bambu does.
- **No silent substitutes:** a missing fill pattern is replaced by grid with a warning, and the package records it.
- **Same output, faster:** speed work on supports must leave the G-code byte-identical (compared by MD5 before and
  after on the support models).

## Where nudl is its own

- **Gap fill's medial axis** is the chordal axis of a constrained Delaunay triangulation (`spade`), not Bambu's
  Voronoi diagram: the Voronoi port matched Bambu but cost about `voronoi_gap_fill_ms` ms of CPU per Benchy.
- **"Zonal" infill**, a sparse pattern of nudl's own (`sparse_infill_pattern=zonal`): a kagome lattice whose lines
  repeat every layer, with denser lines in the two layers under a solid surface, so the bridge above is supported
  (it is written as `tri-hexagon` in the package for Bambu's tools). No Bambu reference exists for it.
- **A filament change by height prints no prime tower:** the AMS's own change block already purges into the chute,
  so a plate whose objects print with one filament and change it by height gets none; Bambu Studio builds one there.
  Objects on two filaments keep their tower.
- **The end of a print in the app** rises 15 mm and parks, where Bambu's A1 end G-code climbs 100 mm at 10 mm/s.
- **Parallelism:** per-layer work (slicing, surfaces, walls and fills, supports, the seam placer beside slicing, arc
  fitting) runs on rayon's thread pool; the G-code is still written in layer order.

## The safety check

`crates/check` reads a finished `.gcode.3mf` (or plain G-code) as the printer would: package integrity and MD5s,
extrusion outside the bed or in the air (supports with nothing under them), cold extrusion, layer counts, flow
limits, zero or absurd machine limits, a missing timelapse frame on a layer (the A1 waits for it at the last layer,
heaters on). `nudl slice`, the app, `nudl send` and the daemon run it; Bambu's own trees pass it.
