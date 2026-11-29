---
title: "Impresión por objeto (`print_sequence = by object`) con chequeo de choques"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, paridad, seguridad]
depends: [#45]
---
## Bambu
`GCode::_do_export` imprime cada objeto completo y sube entre uno y otro (`printing_by_object_gcode`);
`Print::sequential_print_clearance_valid` (`Print.cpp`) rechaza objetos que el cabezal golpearía
(`extruder_clearance_max_radius`, `extruder_clearance_height_to_rod`/`_to_lid`, `extruder_clearance_dist_to_rod`;
A1: 73 / 25 / 256 / 56,5 mm); `skirt_per_object` da una falda por objeto (`Print::_make_skirt`); el acomodado deja
la distancia del cabezal. La secuencia también es un ajuste de placa (#74).

## nudl hoy
Solo la variable de plantilla (`crates/bambu/src/template.rs`); el G-code sale por capas igual que siempre y no se
avisa.

## Criterio de aceptación
- Oráculo `four-cubes.3mf` por objeto: mismo orden de objetos, mismas capas por objeto, gramos ±1 %, tiempo ±5 %.
- Un objeto más alto que `extruder_clearance_height_to_rod` o dos demasiado cerca: nudl se niega como Bambu.
- `nudl check` gana un error si una pieza ya impresa queda en el camino del cabezal (`crates/check`).
