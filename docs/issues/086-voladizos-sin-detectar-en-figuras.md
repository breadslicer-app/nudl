---
title: "Voladizos sin detectar en figuras: 63–74% menos soporte que Bambu"
milestone: M1 · Paridad con Bambu Studio
labels: [soportes, paridad]
depends: []
---
## Contexto
En tres figuras reales (Abbot, Almiraj y Acererak, de una colección de miniaturas), nudl pone mucho menos soporte
que Bambu con el árbol orgánico por defecto (`enable_support=1`):

| Figura | Volumen de soporte Bambu → nudl | Gramos |
|---|---|---|
| Abbot | 908 → 338 mm³ (−62,8%) | −12,2% |
| Almiraj | 577 → 148 mm³ (−74,4%) | −20,4% |
| Acererak | 1812 → 504 mm³ (−72,2%) | −21,6% |

Almiraj deja sin soporte una franja de unos 6 mm de ancho en Z 11,4. El soporte normal tampoco la cubre. Por eso
el fallo está en la detección de voladizos (`overhangs.rs`), no en el árbol: nudl no ve ahí un voladizo que Bambu sí
ve. Lo mismo pasaba antes del port del árbol (`nudl-base`).

Oráculos de Bambu y modelos: `.local/review-tree3/oracle/` (`Abbot`, `Almiraj`, `acererak`). Las salidas de nudl
están en `.local/review-tree3/runs/` (`run_models.sh`).

## Qué hacer
- Comparar, capa por capa en Almiraj Z 11,4, las áreas de voladizo de nudl con las de Bambu
  (`PrintObjectSupportMaterial` / `TreeSupport` → `detect_overhangs`, umbral de ángulo, `overhang_area` y
  `lslices` de la capa de abajo).
- Portar la diferencia y repetir la medida en las tres figuras.

## Criterio de aceptación
Volumen de soporte dentro de ±5% de Bambu en las tres figuras, y ninguna franja sin soporte en Almiraj donde Bambu sí
pone soporte.
