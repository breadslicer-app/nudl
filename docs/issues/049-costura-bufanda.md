---
title: "Costura bufanda (scarf seam)"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, paridad, costura]
depends: []
---
## Bambu
`GCode::extrude_loop`: la vuelta empieza en rampa (`seam_slope_type` none/external/all, `seam_slope_start_height`,
`seam_slope_entire_loop`, `seam_slope_min_length`, `seam_slope_steps`, `seam_slope_gap`, `seam_slope_inner_walls`);
`seam_slope_conditional` + `scarf_angle_threshold` (`SeamPlacer::init`) solo la aplican donde no hay esquina;
el filamento puede pisarlo (`filament_scarf_seam_type`, `_height`, `_gap`, `_length` con
`override_filament_scarf_seam_setting`); `apply_scarf_seam_on_circles`.

## nudl hoy
Las claves solo están en `nudl_profile::REGION_KEYS`; la costura es siempre un punto (`seam.rs`).

## Criterio de aceptación
Oráculos Benchy y cilindro con `seam_slope_type=external` y `all` (y uno condicional): `scripts/seam_points.py` ≥ 90 %
dentro de 1 mm, capas iguales en `scripts/compare_layers.py`, gramos ±0,5 %; sin bufanda, byte-idéntico.
