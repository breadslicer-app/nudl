---
title: "G-code de otras marcas: antes de capa, avance de presión, E absoluto, post-proceso"
milestone: M1 · Paridad con Bambu Studio
labels: [gcode, paridad, impresora]
depends: [#43]
---
## Bambu
- `GCode::process_layer`: `before_layer_change_gcode` (42 máquinas del sistema lo definen, entre ellas
  `fdm_machine_common`, p. ej. Elegoo Neptune 4: `;BEFORE_LAYER_CHANGE G92 E0 ;[layer_z]`).
- `GCode::set_extruder`: `M900 K` de `pressure_advance` cuando `enable_pressure_advance` y la impresora no es Bambu.
- `Extruder::extrude` con `use_relative_e_distances = 0` (E absoluto), `GCodeWriter::_retract` con
  `use_firmware_retraction` (G10/G11), `Extruder::retract_restart_extra` (`retract_restart_extra`,
  `_toolchange`), `GCode::do_export` con `silent_mode`.
- `GCode/PostProcessor.cpp`: `gcode_add_line_number` y `run_post_process_scripts` (`post_process`);
  `Print::output_filename` con `filename_format` (nombre del archivo exportado).

## nudl hoy
`before_layer_change_gcode`, `enable_pressure_advance`, `pressure_advance`, `use_relative_e_distances`,
`use_firmware_retraction`, `retract_restart_extra`, `silent_mode`, `post_process`, `filename_format` y
`gcode_add_line_number` no se leen en ningún crate. Un corte con "Elegoo Neptune 4 Pro 0.4 nozzle" no tiene ni
`;BEFORE_LAYER_CHANGE` ni el `;AFTER_LAYER_CHANGE` de su `layer_change_gcode` (revisar también eso).

## Criterio de aceptación
Oráculos (CLI de Bambu) de una Neptune 4, una Ender-3 V3 y una Prusa: `nudl compare --strict` sin diferencias en
las líneas de cambio de capa, `M900` y retracción; un perfil con `use_relative_e_distances=0` da E absoluto y
`nudl check` lo acepta.
