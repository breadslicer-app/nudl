---
title: "Texto en relieve y SVG"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, modelo]
depends: [#67]
---
## Bambu
`libslic3r/Emboss.cpp`, `GUI/Gizmos/GLGizmoText.cpp` (texto sobre una cara, fuente, profundidad, como parte o
modificador) y `GLGizmoSVG.cpp` + `NSVGUtils.cpp` (SVG en relieve).

## nudl hoy
No existe; un .svg tampoco se puede abrir.

## Criterio de aceptación
Un texto y un SVG grabados en un cubo se guardan como partes en el 3MF y Bambu los abre como texto editable.
