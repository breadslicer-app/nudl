# nudl

Fast FDM slicer for Bambu Lab printers (A1 first). Rust 2024, AGPL-3.0-or-later.

## Commands

- Build the CLI: `cargo build --profile quick-release -p nudl-cli` (release-speed, fast to compile).
- Tests: `cargo test --workspace`; lint: `cargo clippy --workspace --all-targets` (clippy::all is deny).
- Reference output from Bambu Studio: `scripts/bambu_oracle.sh <model.stl> <out dir>` (needs Bambu Studio installed;
  unpacks to `<out dir>/unpacked`). The Benchy oracle lives in `.local/oracle/benchy` (git-ignored).
- Re-flatten bundled profiles: `python -I scripts/flatten_bbl_profiles.py "%APPDATA%/BambuStudio/system/BBL" profiles/bbl-a1-0.4`.

## Rules

- Geometry is integer nanometres (`nudl_geom::SCALE`); convert to mm only at the G-code writer.
- Compare against the Bambu oracle (filament grams, estimated time, per-layer paths) before calling a change done.
- `libs/` are Breadslicer crates: change them freely, and list each change in `libs/README.md`.
- Bambu Studio's CLI accepts our flattened profiles only with `"from": "system"` and `"type"` set (the oracle script does it).
- `.local/` is private scratch (models, oracles, benchmarks); never commit it.
