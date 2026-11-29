---
title: "Altura de capa variable: perfil del 3MF y herramienta"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, app, paridad]
depends: [#60]
---
## Bambu
`libslic3r/Slicing.cpp`: `layer_height_profile_adaptive`, `smooth_height_profile`, `adjust_layer_height_profile`,
`generate_object_layers`; el perfil se guarda por objeto en `Metadata/layer_heights_profile.txt`
(`Format/bbs_3mf.cpp`). En la app: `GLCanvas3D::LayersEditing` (adaptativo con calidad, suavizar, pintar con el
mouse).

## nudl hoy
`adaptive_layer_height=1` usa `layers::plan_adaptive` en impresoras Bambu. El perfil de capas del 3MF no se lee
(un proyecto de Bambu con capa variable sale con capa fija) y no hay herramienta en la app.

## Criterio de aceptación
Oráculo de un 3MF de Bambu con perfil adaptativo y suavizado: las mismas Z de capa; la app edita el perfil, lo
guarda y Bambu lo abre igual.
