# nudl

Fast FDM slicer for Bambu Lab printers (A1 first). Rust 2024, AGPL-3.0-or-later.

## Commands

- Build the CLI: `cargo build --profile quick-release -p nudl-cli` (release-speed, fast to compile).
- Tests: `cargo test --workspace`; lint: `cargo clippy --workspace --all-targets` (clippy::all is deny).
- Reference output from Bambu Studio: `scripts/bambu_oracle.sh <model.stl> <out dir>` (needs Bambu Studio installed;
  unpacks to `<out dir>/unpacked`). The Benchy oracle lives in `.local/oracle/benchy` (git-ignored).
- Slice: `target/quick-release/nudl slice <model> [-o out.gcode.3mf] [--gcode out.gcode] [--bed textured|smooth|cool|engineering] [--set key=value]`.
- Benchmark (slice + export, best/median of N): `nudl bench <model> --runs 7`. Benchy reference: ~145 ms vs Bambu Studio ~3.8 s.
- Compare layers with Bambu visually: `python -I scripts/compare_layers.py <a.gcode> <b.gcode> <out.png> <layer> ...`
  (draws Bambu's G2/G3 arcs; Bambu has arc fitting on).
- Per-feature volume vs the oracle: `cargo run --profile quick-release -p nudl-engine --example bench`;
  full export vs oracle numbers: `cargo run --profile quick-release -p nudl-gcode --example benchy`.
- Re-flatten bundled profiles: `nudl profiles import "%APPDATA%/BambuStudio/system/BBL" profiles/bbl-a1-0.4`, or `python -I scripts/flatten_bbl_profiles.py "%APPDATA%/BambuStudio/system/BBL" profiles/bbl-a1-0.4`.

## Rules

- Geometry is integer nanometres (`nudl_geom::SCALE`); convert to mm only at the G-code writer.
- Compare against the Bambu oracle (filament grams, estimated time, per-layer paths) before calling a change done.
- `libs/` are Breadslicer crates: change them freely, and list each change in `libs/README.md`.
- Bambu Studio's CLI accepts our flattened profiles only with `"from": "system"` and `"type"` set (the oracle script does it).
- The Benchy oracle was sliced on Bambu's default Cool Plate with machine limits 6000 mm/s² (Bambu's CLI writes those), so
  compare times with `NUDL_BED=cool` and expect the profile's 12000 to estimate faster.
- `.local/` is private scratch (models, oracles, benchmarks); never commit it.
