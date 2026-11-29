---
title: "Torre de purga como la de Bambu (costillas, chaflán, saltos)"
milestone: M1 · Paridad con Bambu Studio
labels: [multicolor, paridad]
depends: []
---
## Bambu
`libslic3r/GCode/WipeTower.cpp` (`plan_tower_new` y lo que sigue): por defecto `prime_tower_rib_wall`,
`prime_tower_fillet_wall` y `prime_tower_skip_points` están encendidos, con `prime_tower_extra_rib_length`,
`prime_tower_rib_width`, `prime_tower_infill_gap`; además `wipe_tower_no_sparse_layers`, `wipe_tower_rotation_angle`,
`wipe_tower_bridging`, `prime_tower_enable_framework`, `prime_tower_lift_height`/`_speed`, `prime_tower_flat_ironing`,
`filament_minimal_purge_on_wipe_tower`, `enable_tower_interface_features`.

## nudl hoy
`crates/gcode/src/tower.rs`: un cuadrado liso del tamaño de `plan_tower_new`, sin costillas ni ninguna de esas
opciones. El material y el tiempo multicolor se parecen, pero la forma no.

## Criterio de aceptación
Oráculo `FILAMENTS="#FFFFFF,#E02020"` de `capped-cube.3mf` y de un cubo de 4 colores por altura: la torre con las
mismas paredes por capa (`compare_layers.py`), material de la torre ±5 %, tiempo ±5 %.
