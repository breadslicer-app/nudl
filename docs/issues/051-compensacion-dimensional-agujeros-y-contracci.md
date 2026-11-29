---
title: "Compensación dimensional: agujeros, contornos, círculos y contracción"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, paridad, calidad]
depends: []
---
## Bambu
`PrintObject::slice_volumes` (`PrintObjectSlice.cpp`): `xy_hole_compensation` y `xy_contour_compensation`;
compensación de círculos (`enable_circle_compensation`, `circle_compensation_manual_offset` y los coeficientes del
filamento `counter_coef_1..3`, `hole_coef_1..3`, `counter/hole_limit_min/max`, `diameter_limit`); `filament_shrink`
(escala XY); `slicing_mode` regular / even_odd / close_holes (`slice_volumes_inner`); `precise_z_height`
(`PrintObject::slice`).

## nudl hoy
Solo la pata de elefante (`elephant_foot.rs`). Ninguna de las anteriores se lee.

## Criterio de aceptación
Oráculos de una placa con agujeros de 3, 5 y 10 mm y un contorno, con cada opción: contornos de la capa 10 a
menos de 5 µm de Bambu (`compare_layers.py`); sin ellas, byte-idéntico.
