---
title: "Paredes: opciones de `PerimeterGenerator` que faltan"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, paridad, paredes]
depends: []
---
## Bambu
`PerimeterGenerator::process_classic` / `process_arachne`: `precise_outer_wall` (separación exacta de la pared
exterior), `detect_thin_wall` (paredes finas en el clásico; 20 procesos de Qidi, Anycubic y Creality lo encienden),
`alternate_extra_wall`, `top_one_wall_type` (topmost / all top / not apply), `z_direction_outwall_speed_continuous`
(`traverse_extrusions`, `GCode::process_layers`). `GCode::extrude_loop`: `small_perimeter_speed` /
`small_perimeter_threshold` (`SMALL_PERIMETER_LENGTH`). `ToolOrdering`: `is_infill_first`.

## nudl hoy
Ninguna se aplica: casi todas solo figuran en `REGION_KEYS`; del techo de una pared nudl lee el viejo
`only_one_wall_top` y no `top_one_wall_type` (no distingue "topmost").

## Criterio de aceptación
Un oráculo por opción (box80 y Benchy) con `compare_layers.py` y gramos ±0,5 %; los procesos que no las usan, byte-
idénticos (`scripts/pinned_md5.sh`).
