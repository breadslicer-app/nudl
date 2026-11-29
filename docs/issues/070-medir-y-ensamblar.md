---
title: "Medir y vista de ensamblaje"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, escena]
depends: []
---
## Bambu
`libslic3r/Measure.cpp` y `GUI/Gizmos/GLGizmoMeasure.cpp` (distancia y ángulo entre puntos, aristas, caras y
círculos); `GLGizmoAssembly.cpp` y la vista de ensamblaje (piezas en su posición relativa).

## nudl hoy
No existe.

## Criterio de aceptación
Medir un cubo de 20 mm y un agujero de 5 mm da lo mismo que Bambu (±0,01 mm).
