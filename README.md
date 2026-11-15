# nudl

A fast FDM slicer for Bambu Lab printers, starting with the A1. Rust, no
compromises on speed, and none of the clutter: the settings you use in front,
the rest one click away, and a project from MakerWorld never changes your
printer or filaments.

> Early development. First goal: slice a model into a `.gcode.3mf` the A1
> prints, matching Bambu Studio's quality, many times faster.

## Build

```sh
cargo build --release -p nudl-cli -p nudl-gui
target/release/nudl-gui                                   # the app
target/release/nudl slice model.stl -o model.gcode.3mf   # also checks the output
target/release/nudl check  some.gcode.3mf                 # exit 1: do not print
target/release/nudl compare bambu.gcode.3mf nudl.gcode.3mf
```

## Layout

- `crates/geom`: 2D integer geometry (Clipper2): polygons, offsets, booleans.
- `crates/profile`: Bambu Studio profiles (inherits/include) into a typed config.
- `crates/engine`: layers, walls, surfaces, infill, ordering.
- `crates/gcode`: the G-code writer and time estimate.
- `crates/bambu`: Bambu's template language and the `.gcode.3mf` package.
- `crates/check`: printer-safety check of a `.gcode.3mf`/G-code, and comparison of 2 files (`nudl check`, `nudl compare`).
- `crates/model`: loading STL/OBJ/3MF and placing it on the bed.
- `apps/cli`: the `nudl` command.
- `apps/gui`: the desktop app (Slint + wgpu): Lite/Avanzado settings, automatic slicing, toolpath preview, export.
- `libs/`: crates taken from Breadslicer (see `libs/README.md`).
- `profiles/`: bundled Bambu profiles, flattened.

## License

[AGPL-3.0-or-later](LICENSE.md). See [`NOTICE`](NOTICE) for the code and data
this project builds on.
