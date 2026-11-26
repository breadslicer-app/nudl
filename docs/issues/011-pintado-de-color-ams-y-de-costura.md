---
title: Pintado de color (AMS) y de costura
milestone: M1 · Paridad con Bambu Studio
labels: [pintado]
depends: []
---
## Contexto
`nudl-paint` ya soporta estados ≥ 3. Falta leer `paint_color` y `paint_seam` del 3MF, cortarlos y usarlos
(multi-filamento por triángulos; costura forzada/bloqueada en `seam.rs`), y los pinceles en la app.
Hoy el pintado de color avisa y cada objeto sale con un filamento.

## Criterio de aceptación
Oráculos multi-color pintados y de costura pintada; el proyecto se guarda con Ctrl+S y Bambu lo abre igual.
