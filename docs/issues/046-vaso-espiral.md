---
title: "Vaso espiral (`spiral_mode`)"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, paridad]
depends: [#45]
---
## Bambu
`libslic3r/GCode/SpiralVase.cpp` `SpiralVase::process_layer`: sube Z a lo largo de la única pared, sin costura;
`spiral_mode_smooth` y `spiral_mode_max_xy_smoothing` suavizan en XY. `GUI/ConfigManipulation.cpp` deja una pared,
0 % de relleno, sin capas superiores ni soporte; `Print::validate` lo rechaza con varios materiales. Por placa en
`PartPlate` (ver #74).

## nudl hoy
El motor no lo implementa: con `spiral_mode=1` sale el corte normal (cero movimientos que extruyen con Z), solo se
apaga el arc fitting (`writer.rs`) y la variable de plantilla queda en 0 (`crates/bambu/src/vars.rs`).

## Criterio de aceptación
Oráculo de un vaso (cilindro hueco y una pieza con forma) con `spiral_mode=1` y con `spiral_mode_smooth=1`: mismas
capas, Z creciente dentro de la vuelta, gramos ±1 %, tiempo ±5 %; `nudl check` sin errores.
