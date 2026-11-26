---
title: Relleno zonal: rampa de densidad (modo "liviano")
milestone: M2 · Rellenos propios de nudl
labels: [relleno, nudl]
depends: []
---
## Contexto
Prototipo interactivo de la rampa (densidad que sube de abajo hacia el techo, encendiendo tramos de línea
entre cruces para que las paredes sigan apiladas). Puentes de arranque de hasta ~14 mm en el prototipo.

## Qué hacer
Implementarlo en `fill/zonal.rs` con un piso de densidad mínima (3–5%) y un orden que acorte los puentes
de arranque (máx. ≤ 10 mm).

## Criterio de aceptación
Gramos vs zonal fijo medidos con `gcode_metrics.py`; impresión física sin hundimientos.
