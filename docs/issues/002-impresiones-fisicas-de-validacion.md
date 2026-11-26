---
title: Impresiones físicas de validación
milestone: M0 · Validación en la impresora real (cierra el MVP)
labels: [impresora, calidad]
depends: [#1]
---
## Qué imprimir
Los `.gcode.3mf` de `.local/prints` (re-cortados con el HEAD actual):
- Benchy con el perfil por defecto y con "0.20mm Standard @Damian";
- torre de coasting;
- cubos del relleno zonal (grid, grid+pretecho, zonal);
- un modelo con soportes pintados desde la app (forzar + bloquear) y uno con `tree_hybrid`.

## Criterio de aceptación
Fotos de cada pieza junto a la misma pieza de Bambu Studio; los defectos que aparezcan se abren como issues.
