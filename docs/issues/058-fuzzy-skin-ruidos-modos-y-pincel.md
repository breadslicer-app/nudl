---
title: "Fuzzy skin: tipos de ruido, modos y pincel"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, app, paridad]
depends: []
---
## Bambu
`libslic3r/FuzzySkin.cpp` `get_noise_module` (libnoise: `fuzzy_skin_noise_type` classic / perlin / billow /
ridgedmulti / voronoi con `fuzzy_skin_scale`, `_octaves`, `_persistence`) y `fuzzy_skin_mode` displacement /
extrusion / combined. Pincel `GUI/Gizmos/GLGizmoFuzzySkin.cpp` (zonas pintadas en el 3MF).

## nudl hoy
`crates/engine/src/fuzzy.rs` hace el ruido clásico con desplazamiento; las demás claves solo están en
`REGION_KEYS`. No se lee la pintura de fuzzy skin del 3MF ni hay pincel.

## Criterio de aceptación
Oráculos `benchy-fuzzy-<ruido>` por tipo de ruido y modo: área exterior por capa ±3 %, gramos ±1 %; el clásico
sigue idéntico. Un 3MF con fuzzy pintado en Bambu da las mismas zonas.
