---
title: "Avisar los ajustes que nudl no aplica y validar como `Print::validate`"
milestone: M1 · Paridad con Bambu Studio
labels: [paridad, seguridad]
depends: []
---
## Bambu
`Print::validate` (`libslic3r/Print.cpp`) rechaza o avisa antes de cortar: altura de capa mayor que la boquilla,
vaso espiral con varios materiales, torre de purga con alturas distintas o capa variable, timelapse suave sin torre,
"Precise outer wall will be ignored unless...", soporte pintado sin soporte, etc. `GCodeProcessor` compara
`required_nozzle_HRC` del filamento con `nozzle_type` (filamento abrasivo en boquilla común).

## nudl hoy
Solo avisan los patrones (`nudl_engine::substitutions` en `crates/engine/src/fill/mod.rs`) y el soporte pintado
(`support_paint_note`). En silencio, con `four-cubes.3mf`: `spiral_mode=1` sale como un corte normal,
`print_sequence=by object` por capas, `raft_layers=2` sin balsa, `brim_type=brim_ears` **sin borde**
(`brim.rs`: "Not ported yet: no brim"; Bambu cae a su borde exterior), `seam_slope_type=all` sin bufanda,
`timelapse_type=1` tradicional. Ninguna validación de `Print::validate` ni de HRC.

## Criterio de aceptación
- Una tabla única de opción → valores que nudl aplica (en `nudl_profile`), usada por la nota del CLI, la de la app y
  `record_substitutions`; cada opción de #46–#64 sin portar da una nota, nunca silencio.
- `brim_ears` sin portar imprime el borde exterior (como hace Bambu sin orejas), no nada.
- Los chequeos de `Print::validate` que aplican a un extrusor, con prueba por cada uno.
