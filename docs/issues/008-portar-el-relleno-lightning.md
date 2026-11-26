---
title: Portar el relleno lightning
milestone: M1 · Paridad con Bambu Studio
labels: [relleno, paridad]
depends: []
---
## Contexto
El perfil del usuario "0.20mm SoportesLivianos - Lightning Infill 4%" lo usa; nudl imprime grid y avisa.

## Qué hacer
Port línea por línea de `Fill/Lightning/` (Generator, Layer, TreeNode, DistanceField). Oráculo
`box80-lightning-15` como los demás patrones.

## Criterio de aceptación
Gramos y tiempo dentro de lo habitual vs Bambu; el perfil del usuario corta sin sustitución.
