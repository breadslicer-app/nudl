---
title: Tiempo estimado total: nudl 4 min vs Bambu 8 min 40 s en el cubo
milestone: M1 · Paridad con Bambu Studio
labels: [estimación]
depends: []
---
## Contexto
En el cubo de 20×20×2 mm el tiempo del modelo coincide (129 s vs 144 s), pero el total no: nudl 238 s, Bambu 520 s.
La diferencia está en el arranque (calentar, nivelar, purgar, calibrar).

## Qué hacer
Medir la duración real de punta a punta en el A1 (con y sin nivelación) y ver cuál estimación acierta; si es la de
Bambu, portar cómo cuenta el G-code de arranque (`GCodeProcessor`).
