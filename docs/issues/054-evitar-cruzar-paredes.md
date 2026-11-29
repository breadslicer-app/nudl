---
title: "Evitar cruzar paredes en los viajes (`reduce_crossing_wall`)"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, paridad, viajes]
depends: []
---
## Bambu
`GCode/AvoidCrossingPerimeters.cpp` `AvoidCrossingPerimeters::travel_to`, llamado desde `GCode::travel_to`:
con `reduce_crossing_wall` el viaje rodea por dentro de las islas, limitado por `max_travel_detour_distance`, y con
`avoid_crossing_wall_includes_support` también el soporte.

## nudl hoy
Los viajes van rectos; solo se decide si retraer (`GCode::needs_retraction` en `crates/gcode/src/travel.rs`).
Encender la opción no cambia nada.

## Criterio de aceptación
Oráculo Benchy con `reduce_crossing_wall=1`: retracciones ±10 % (`scripts/retraction_contexts.py`), largo de viaje
±5 %, tiempo ±5 %; apagada, byte-idéntico. Mantenerlo en pocos ms por capa.
