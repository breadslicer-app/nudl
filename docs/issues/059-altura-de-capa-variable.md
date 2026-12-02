---
title: "Altura de capa variable: perfil del 3MF y herramienta"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, app, paridad]
depends: []
---
## Bambu
`libslic3r/Slicing.cpp`: `layer_height_profile_adaptive`, `smooth_height_profile`, `adjust_layer_height_profile`,
`generate_object_layers`; el perfil se guarda por objeto en `Metadata/layer_heights_profile.txt`
(`Format/bbs_3mf.cpp`). En la app: `GLCanvas3D::LayersEditing` (adaptativo con calidad, suavizar, pintar con el
mouse).

## nudl hoy
`adaptive_layer_height=1` usa `layers::plan_adaptive` en impresoras Bambu. Cada objeto ya se corta en sus propias
capas (#60): su `layer_height` y los rangos de `layer_config_ranges.xml` con `layer_height` (`layers::plan_ranges`,
el `generate_object_layers` de Bambu sobre `layer_height_profile_from_ranges`), unidas por Z. Falta leer el perfil
`Metadata/layer_heights_profile.txt` (un proyecto de Bambu con capa variable sale con capa fija o con sus rangos):
pasarlo como perfil a `plan_ranges` en lugar del de rangos. No hay herramienta en la app.

## Criterio de aceptación
Oráculo de un 3MF de Bambu con perfil adaptativo y suavizado: las mismas Z de capa; la app edita el perfil, lo
guarda y Bambu lo abre igual.
