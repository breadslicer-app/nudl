---
title: "Soporte: estilo snug, filamento de soporte y opciones sueltas"
milestone: M1 · Paridad con Bambu Studio
labels: [soportes, paridad]
depends: []
---
## Bambu
- `Support/SupportMaterial.cpp`: `support_style = snug` sigue el contorno del voladizo en vez de la envolvente de grid.
- `GCode::process_layer` / `ToolOrdering::collect_extruders`: `support_filament`, `support_interface_filament` y
  `support_interface_not_for_body` (un filamento para el soporte o solo para su interfaz; `filament_is_support`).
- `Support/SupportCommon.cpp` `generate_support_toolpaths`: `support_interface_loop_pattern`;
  `TreeSupport::draw_circles`: `top_z_overrides_xy_distance`; `support_base_pattern = rectilinear-grid`.

## nudl hoy
`support/mod.rs`: "grid and snug alike here". Las demás claves no se leen (rectilinear-grid ni siquiera está en
el código). Raft, planchado del soporte y base honeycomb ya están en #10.

## Criterio de aceptación
Oráculos `mushroom`/`shelf` con `support_style=snug`, con `top_z_overrides_xy_distance=1` y con la interfaz en
el filamento 2 (dos slots): cuerpo de soporte ±10 %, mismas capas, material por capa y filamento ±5 %.
