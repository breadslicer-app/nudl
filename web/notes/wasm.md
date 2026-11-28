---
title: Could nudl slice in the browser? (WebAssembly)
status: draft
updated: 2026-11-27
---

A question for the page: can nudl's engine run in the visitor's browser, to slice a model live? Short answer: the
engine compiles to WebAssembly today with one build flag; running it needs a few small changes that are not in any
release. Until then the page can replay a real slice from `data/benchy-toolpaths.json`.

## What was checked (2026-11-27, at v0.2.1)

`cargo check --target wasm32-unknown-unknown -p nudl-gcode -p nudl-model -p nudl-check`: the whole slicing path
(geometry, profiles with the bundled Bambu set, the engine with supports and Arachne, the G-code writer and the
`.gcode.3mf` package, the safety check) type-checks for the browser target.

- **Clipper2 is not a blocker:** nudl uses `clipper2-rust`, a pure-Rust port, not the C++ library.
- **No C or C++ in the engine at all:** the Voronoi diagram is `boostvoronoi` (a Rust port of Boost.Polygon's), the
  triangulation is `spade`, compression is `flate2` on `zlib-rs` (Rust).
- **mimalloc is not a blocker:** it is set only in the executables (`main.rs`, the Android library), not in the
  engine's crates.
- **The one build error:** `getrandom` 0.3, reached through `boostvoronoi → cpp_map → rand`, refuses
  `wasm32-unknown-unknown` unless told where randomness comes from. With `--cfg getrandom_backend="custom"` (or
  `"wasm_js"` plus that crate feature) the check passes; with `wasm_js` the numbers come from the browser's
  `crypto.getRandomValues`. nudl's own randomness (fuzzy skin, lightning) is seeded and does not use it.

## What running it would take

Not in any release; listed so the cost is known.

1. **Time:** `std::time::Instant::now()` panics on `wasm32-unknown-unknown`. The engine reads the clock for its stage
   timings in about 17 places (`crates/engine`, `crates/gcode`, `libs/mesh-core`); swapping `std::time::Instant` for
   the `web-time` crate's (same API) fixes all of them.
2. **One thread:** the G-code export runs two closures on two OS threads with `std::thread::scope`, which panics
   without threads; a `cfg` to run them one after the other fixes it.
3. **rayon** builds for wasm and, when it cannot start threads, runs everything on the calling thread. That works but
   is single-threaded. For parallel slicing in the browser: `wasm-bindgen-rayon` (Web Workers + shared memory),
   which needs a nightly toolchain with atomics, and the page served with cross-origin isolation headers
   (COOP/COEP).
4. **A small wrapper crate** with `wasm-bindgen`: STL/3MF bytes and a few settings in, toolpaths (and the
   `.gcode.3mf`, if wanted) out, run in a Web Worker so the page stays responsive.
5. **Size:** the profile bundle alone is `profile_bundle_kb` KB; the engine's wasm size was not measured.

Estimate: steps 1, 2 and 4 are a day's work; step 3 is optional.

## How fast it would be

Not measured in a browser. The closest measured number: the Benchy on one thread on the benchmark PC
(`RAYON_NUM_THREADS=1`): `bench_benchy_single_thread_ms` ms for slicing and export, against
`bench_benchy_nudl_ms` ms on all 16 threads. WebAssembly usually runs somewhat slower than native code on the same
machine, and a visitor's computer may be slower than the benchmark PC.

## Meanwhile: a recorded slice

`data/benchy-toolpaths.json` is nudl 0.2.1's real slice of the Benchy with the default A1 profiles: 240 layers,
`toolpaths_paths` extrusion paths, `toolpaths_points` points, quantised to 0.05 mm and delta-encoded
(`toolpaths_json_kb` KB, about `toolpaths_gzip_kb` KB gzipped). Each layer lists its paths in print order with their
feature (outer wall, inner wall, sparse infill, bridge...), so the page can draw the slice layer by layer, or replay
the nozzle's path. It was made from the G-code by `scripts/web_toolpaths.py` (arcs sampled within 0.02 mm).
