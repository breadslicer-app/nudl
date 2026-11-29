---
title: "Timelapse suave (`timelapse_type = 1`)"
milestone: M1 · Paridad con Bambu Studio
labels: [gcode, paridad]
depends: [#61]
---
## Bambu
`GCode::do_export` y `WipeTower` con `timelapse_type` suave: en cada capa el cabezal va a la torre (o a la
torre propia del timelapse con un filamento) para la foto; `Print::enable_timelapse_print` y `Print::validate`
lo exigen.

## nudl hoy
Siempre tradicional: `timelapse_type` queda en 0 en el paquete (`crates/bambu/src/package.rs`, `vars.rs`).

## Criterio de aceptación
Oráculo Benchy con `timelapse_type=1` (un filamento y dos): misma torre y misma posición de foto por capa, tiempo
±5 %; `nudl check` sigue pidiendo una foto por capa.
