---
title: "Hybrid con solo regiones críticas: nudl pone soporte en Benchy, Bambu ninguno"
milestone: M1 · Paridad con Bambu Studio
labels: [soportes, paridad]
depends: []
---
## Contexto
Con el preset del usuario "0.20mm SoportesLivianos - Lightning Infill 4%" (`tree(auto)`, `tree_hybrid`,
`support_critical_regions_only=1`, `support_on_build_plate_only=1`), Bambu no genera soporte para Benchy y nudl
imprime ~160 mm³ de soporte (296 capas contra 240). Oráculo: `.local/oracle/benchy-lightning-user`.

## Criterio de aceptación
Sin soporte en Benchy con ese preset, como Bambu; `shelf-hybrid-user` y `mushroom-hybrid-user` sin cambios.
