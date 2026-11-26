---
title: Rellenos que faltan: crosshatch, adaptive/support cubic, 3D honeycomb, espirales
milestone: M1 · Paridad con Bambu Studio
labels: [relleno, paridad]
depends: [#8]
---
## Contexto
Hoy se sustituyen por grid con aviso. Faltan: `crosshatch`, `adaptivecubic`, `supportcubic`, `3dhoneycomb`,
`hilbertcurve`, `archimedeanchords`, `octagramspiral`.

## Criterio de aceptación
Cada uno con su oráculo `box80-<patrón>-15` y sin sustitución; los demás patrones byte-idénticos.
