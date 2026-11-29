---
title: "Opciones de acomodar (distancia, rotación, alinear a Y)"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, escena]
depends: []
---
## Bambu
`GLCanvas3D::_render_arrange_menu` y `ArrangeSettings` (`GLCanvas3D.hpp`), `Jobs/ArrangeJob.cpp`: distancia entre
objetos, permitir rotación, alinear a Y, evitar la zona de calibración (X1), por placa o todas.

## nudl hoy
Distancia fija (`ARRANGE_GAP`), alinear a Y siempre en impresoras de cama móvil, sin diálogo. En el escritorio no
hay botón de "Llenar la cama" ni de copias (solo en el celular). Acomodar/llenar sobre la selección lo hace otro
trabajo en curso.

## Criterio de aceptación
Con distancia 10 mm y rotación permitida, el acomodo de `four-cubes` da las mismas posiciones que el de Bambu con
esos ajustes (±0,5 mm).
