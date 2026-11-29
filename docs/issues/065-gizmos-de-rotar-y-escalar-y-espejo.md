---
title: "Gizmos de rotar y escalar, escala por eje y espejo"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, escena]
depends: []
---
## Bambu
`GUI/Gizmos/GLGizmoRotate.cpp` (anillos X/Y/Z), `GLGizmoScale.cpp` (uniforme y por eje),
`GizmoObjectManipulation.cpp` (campos con candado de escala uniforme y posición Z), `Plater::mirror(Axis)`.

## nudl hoy
Campos de mover, rotar X/Y/Z, tamaño y escala (`ui/main.slint`, `app.rs`), pero el tamaño siempre escala los tres
ejes; no hay gizmos de rotar ni escalar en el escritorio (el celular tiene un mango de giro en Z) ni espejo. El
gizmo de mover lo hace otro trabajo en curso.

## Criterio de aceptación
Rotar y escalar con el mouse y con el dedo, escala por eje, espejo X/Y/Z; un plato así guardado (Ctrl+S) Bambu lo
abre con la misma transformación y corta igual (#41).
