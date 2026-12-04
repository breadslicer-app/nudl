---
title: Apoyar sobre una cara (Lay on face) como el de Bambu
milestone: M6 · La app a la par de Bambu Studio
labels: [app, android]
depends: []
---
## Bambu
Bambu Studio apoya un objeto sobre una cara con su gizmo `GLGizmoFlatten` (`src/slic3r/GUI/Gizmos/GLGizmoFlatten.cpp`):
- Modo "Convex hull" (el de siempre): `update_planes` arma las caras de la envolvente convexa del objeto (las facetas de
  la envolvente juntadas por normal), las aplana, descarta las de menos de 1 mm² o con una esquina de menos de 1°, las
  achica un 10% y les redondea las esquinas; quedan las 254 más grandes (30 si hay de menos de 5 mm²). Mientras el gizmo
  está abierto dibuja todas en `FLATTEN_COLOR` y la que está bajo el mouse en `FLATTEN_HOVER_COLOR`; el clic la apoya
  (`Selection::flattening_rotate`). Si no queda ninguna cara muestra un aviso ("All triangle areas are too small").
- Modo "Triangular facet": apoya el triángulo de la malla que está bajo el mouse y lo pinta.

## Hecho
- 2026-12-03: `crates/model/src/flatten.rs`, port de `update_planes` (modo "Convex hull"), `pick_plane` (la cara de
  adelante más cercana que cruza el rayo, como el paso de picking de Bambu con las caras de atrás descartadas) y
  `lay_normal`. `apps/gui/src/app/lay_face.rs`: las caras se ven apenas empieza el modo (las de lo seleccionado; sin
  selección, las de los objetos de la placa activa), con las envolventes hechas en ese momento; el mouse sobre otro
  objeto suma las suyas. La cara bajo el mouse va en el naranja del contorno de selección (el blanco de Bambu no se
  distinguía sobre el modelo gris claro). Mouse y clic usan la misma elección (`lay_target`): la cara marcada es la que
  se apoya. En el celular no hay mouse: las caras se ven desde el comienzo y un toque sobre una la apoya.
- Diferencia con Bambu a propósito: `lay_normal` gira la normal con la inversa transpuesta (rotación · escala⁻¹), como
  corrigió PrusaSlicer; la de Bambu (rotación × escala) dejaba la cara torcida con una escala no uniforme (200% en X,
  una cara de normal (1,0,1)/√2: 36,9° fuera de la cama).
- Prueba: `--only highlight --open <modelo> [--phone]` (`highlight-lay-start.png`, `highlight-lay.png`,
  `highlight-laid.png`; líneas `lay shot:` ok/WRONG).

## Falta
- La envolvente se arma en el hilo de la interfaz: 48,6 ms para los 112k vértices del Benchy, así que unos 0,5–1 s
  para un escaneo de 1–2 M de vértices.
- Un objeto plano o sin espesor no muestra ninguna cara y no avisa nada (Bambu muestra un aviso).
- El modo "Triangular facet" de Bambu no está.
- No se midió en un celular real.
