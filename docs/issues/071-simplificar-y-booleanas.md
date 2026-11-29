---
title: "Simplificar malla y operaciones booleanas"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, modelo]
depends: [#44]
---
## Bambu
`libslic3r/QuadricEdgeCollapse.cpp` `its_quadric_edge_collapse` (`GLGizmoSimplify.cpp`) y `MeshBoolean.cpp`
(`GLGizmoMeshBoolean.cpp`: unión, resta, intersección entre partes).

## nudl hoy
No existe.

## Criterio de aceptación
Simplificar Benchy al 50 % deja una malla cerrada con el número de triángulos de Bambu ±2 %; restar un cilindro de un
cubo da el mismo volumen que Bambu ±0,1 %.
