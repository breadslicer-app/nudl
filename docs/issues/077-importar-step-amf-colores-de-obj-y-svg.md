---
title: "Importar STEP, AMF, colores de OBJ y SVG"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, modelo]
depends: [#69]
---
## Bambu
`libslic3r/Format/STEP.cpp` (OCCT, con calidad de malla), `Format/AMF.cpp`, `Format/OBJ.cpp` + `ObjColorUtils.cpp`
(los colores de `usemtl` pasan a filamentos), `Format/svg.cpp` (un .svg abre el gizmo SVG).

## nudl hoy
Se abren STL, OBJ (sin colores: `libs/mesh-formats` lee `usemtl` pero nadie lo usa), 3MF y `.bread`. AMF existe en
`libs/mesh-formats` pero no se ofrece; STEP y SVG no.

## Criterio de aceptación
Un STEP de prueba da la misma malla que Bambu (volumen ±0,5 %); un OBJ con dos materiales abre con dos filamentos;
un AMF de Bambu abre.
