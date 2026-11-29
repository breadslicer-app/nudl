---
title: "Orejas de borde (automáticas y pintadas) y escudo contra corrientes"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, app, paridad]
depends: [#45]
---
## Bambu
`libslic3r/Brim.cpp` `make_brim_ears` (con `brim_type = brim_ears`: orejas en las esquinas agudas, puntos de
`BrimEarsPoint.hpp`) y el pincel `GUI/Gizmos/GLGizmoBrimEars.cpp` para ponerlas a mano (se guardan en el 3MF).
`Print::_make_skirt` con `draft_shield` (falda hasta arriba).

## nudl hoy
Sin orejas puestas no se imprime borde, como en Bambu (lo avisa `PrintWarning::BrimEarsNonePlaced`); un 3MF con
`Metadata/brim_ear_points.txt` imprime el borde exterior (`nudl_profile::unsupported`). `draft_shield` no se lee. No hay pincel de orejas.

## Criterio de aceptación
- Oráculo `four-cubes` y uno con esquinas agudas con `brim_type=brim_ears`: mismas orejas (área del primer piso
  ±2 %); un 3MF con orejas pintadas en Bambu da las mismas.
- `draft_shield=enabled`: falda en todas las capas como Bambu.
