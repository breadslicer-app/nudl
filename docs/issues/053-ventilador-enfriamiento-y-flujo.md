---
title: "Ventilador, enfriamiento y flujo: opciones que faltan"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, paridad, enfriamiento]
depends: []
---
## Bambu
- `GCode/GCodeEditor.cpp` `write_layer_gcode`: `pre_start_fan_time` enciende antes el ventilador de voladizos
  (distinto de 0 en 380 filamentos del sistema; 2 s en el PLA del A1, se nota cuando el ventilador normal es menor que
  el de voladizos, p. ej. PETG); `ironing_fan_speed`.
- `CoolingBuffer::calculate_layer_slowdown`: `cooling_slowdown_logic = consistent_surface` +
  `cooling_perimeter_transition_distance`; `GCodeEditor::parse_layer_gcode`: `no_slow_down_for_cooling_on_outwalls`.
- `GCode::_extrude`: `overhang_threshold_participating_cooling`, `print_flow_ratio`, `initial_layer_flow_ratio`,
  `filament_adaptive_volumetric_speed` + `volumetric_speed_coefficients`, `override_process_overhang_speed`
  (`get_overhang_degree_corr_speed`; filamentos de A2L y TPU de H2D), `initial_layer_travel_acceleration`.
- `GCode::slowDownByHeight`: `enable_height_slowdown` + `slowdown_start/end_height/speed/acc` (todos los procesos
  del A2L, ver #43).
- `GCode/PressureEqualizer.cpp`: `max_volumetric_extrusion_rate_slope_positive/negative`.

## nudl hoy
Ninguna se lee (algunas solo están en `REGION_KEYS`). El modelo de enfriamiento (`cooling_time` en `writer.rs`) es
el de `uniform_cooling`.

## Criterio de aceptación
- Oráculo Benchy con PETG del A1: los `M106` en las mismas líneas (±1 movimiento) que Bambu.
- Un oráculo por opción de flujo y velocidad: gramos ±0,5 %, tiempo ±5 %; el A1 con PLA, byte-idéntico.
- El A2L pasa la paridad en tiempo (#43) con la reducción por altura.
