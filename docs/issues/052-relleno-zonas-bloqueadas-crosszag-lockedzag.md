---
title: "Relleno: zonas bloqueadas, crosszag/lockedzag y opciones de `Fill.cpp`"
milestone: M1 · Paridad con Bambu Studio
labels: [relleno, paridad]
depends: [#9]
---
## Bambu
`Fill/Fill.cpp` `group_fills` y `Layer::make_fills`: patrones `crosszag` y `lockedzag` (con `infill_shift_step`),
la zona bloqueada de `lockedzag` (`infill_lock_depth`, `skin_infill_depth`, `skin_infill_density`,
`skeleton_infill_density`, `skin/skeleton_infill_line_width`, `locked_skin_infill_pattern`,
`locked_skeleton_infill_pattern`), `symmetric_infill_y_axis` (`FillRectilinear::fill_surface_by_lines`),
`infill_combination` (`PrintObject::combine_infill`), `infill_instead_top_bottom_surfaces`
(`PrintObject::detect_surfaces_type`), `interface_shells` (`PrintObject::discover_vertical_shells`),
`monotonic_travel_into_wall`.

## nudl hoy
`crosszag` y `lockedzag` no están en `SPARSE_PATTERNS` (`fill/mod.rs`): se imprimen como grid con aviso. Las demás
opciones solo figuran en `REGION_KEYS`. Complementa #9 (los otros patrones que faltan).

## Criterio de aceptación
Oráculos `box80-crosszag-15`, `box80-lockedzag-15`, uno con `infill_combination=1` y uno con
`infill_instead_top_bottom_surfaces=1`: relleno ±12 % como lightning, sin sustitución; los demás patrones
byte-idénticos.
