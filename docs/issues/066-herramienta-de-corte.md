---
title: "Herramienta de corte (plano, conectores, a partes)"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, modelo]
depends: [#44]
---
## Bambu
`libslic3r/CutUtils.cpp` `Cut::perform_with_plane`, `perform_by_contour`, `perform_with_groove`;
`GUI/Gizmos/GLGizmoAdvancedCut.cpp`: plano libre, conservar arriba/abajo, girar las mitades, conectores (espiga o
encastre) y cortar a partes.

## nudl hoy
No existe.

## Criterio de aceptación
Cortar un Benchy y un cubo con conectores da las mismas mallas que Bambu (volumen ±0,1 %, cerradas); las mitades se
cortan y se guardan en el 3MF.
