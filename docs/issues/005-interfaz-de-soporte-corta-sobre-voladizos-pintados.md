---
title: Interfaz de soporte corta sobre voladizos pintados largos y finos
milestone: M1 · Paridad con Bambu Studio
labels: [soportes, paridad]
depends: []
---
## Contexto
- Orgánico: interfaz −44% en la pendiente pintada de prueba y −57% en un proyecto real pintado.
  Las áreas forzadas por capa coinciden; falta techo en voladizos largos y finos apilados (`tree.rs`).
- Hybrid: transición −40% en la pendiente pintada (astillas finas que quedan al restar techos solapados).

## Criterio de aceptación
Interfaz y transición dentro de ±5% de Bambu en `paint-slope-enforcer` (orgánico y hybrid).
