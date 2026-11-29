---
title: "Multi-material: purgar en relleno u objetos, filamento por función e interlocking"
milestone: M1 · Paridad con Bambu Studio
labels: [multicolor, paridad]
depends: [#11, #61]
---
## Bambu
- `GCode/ToolOrdering.cpp` `WipingExtrusions::mark_wiping_extrusions`: `flush_into_infill`, `flush_into_objects`,
  `flush_into_support` (la purga va al relleno o a un objeto en vez de la torre).
- `LayerTools::wall_filament` / `sparse_infill_filament` (`wall_filament`, `sparse_infill_filament`,
  `solid_infill_filament`): un filamento por función.
- Orden de filamentos: `first_layer_print_sequence`, `other_layers_print_sequence(_nums)` y sus `*_choice`
  (también por placa, #74).
- `Interlocking/InterlockingGenerator.cpp` (`interlocking_beam`, `_width`, `_orientation`, `_layer_count`, `_depth`,
  `_boundary_avoidance`) y `MultiMaterialSegmentation.cpp` (`mmu_segmented_region_max_width`,
  `_interlocking_depth`, `top/bottom_color_penetration_layers`) para piezas de varios colores (con #11).

## nudl hoy
Cada slot corta sus mallas y se intercala (`crates/gcode/src/multi.rs`); toda la purga va a la torre o al
conducto; no hay filamento por función ni orden propio de primera capa; las claves solo están en `REGION_KEYS` o no
se leen.

## Criterio de aceptación
Oráculos de dos filamentos con `flush_into_infill=1`, con `wall_filament=2` y con un orden de primera capa
distinto: material por filamento ±5 %, mismos cambios por capa.
