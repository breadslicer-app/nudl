---
title: "Vista previa: leyenda, esquemas de color, estadísticas y G-code suelto"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, vista previa]
depends: []
---
## Bambu
`GUI/GCodeViewer.cpp`: leyenda con tiempo y filamento por tipo de función y por filamento, costo, esquemas por
ancho de línea, velocidad, altura, flujo, ventilador, temperatura, flujo volumétrico y tiempo de capa; ocultar
funciones, viajes, retracciones, costuras y la envolvente. `GUI/IMSlider.cpp`: deslizador horizontal (movimientos
dentro de la capa). `Plater::load_gcode`: abrir un `.gcode` suelto.

## nudl hoy
Color por función o por filamento, rango de capas (arriba y "Desde"), totales de tiempo, gramos y capas. Sin leyenda,
sin otros esquemas, sin deslizador horizontal, sin estadísticas por función (el motor ya las calcula:
`NUDL_TIMES=1`), sin costo; solo abre `.gcode.3mf` (`apps/gui/src/sliced.rs`), no `.gcode`.

## Criterio de aceptación
La leyenda muestra por función los mismos tiempos y gramos que el `.gcode.3mf` de Bambu para el mismo plato (±5 %);
un `.gcode` de otra marca se abre y se ve.
