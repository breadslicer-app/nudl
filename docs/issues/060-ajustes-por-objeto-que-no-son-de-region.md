---
title: "Ajustes por objeto: lo que falta (velocidades del escritor, orden en la capa, archivos reales)"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, modelo, paridad]
depends: []
---
## Bambu
Cada `PrintObject` tiene su `PrintObjectConfig` (`PrintApply.cpp` `Print::apply`): altura de capa, soporte y sus
parámetros, borde, balsa, generador de paredes, costura, etc. por objeto, y los rangos de altura
(`layer_config_ranges.xml`) pueden cambiar la altura de capa (`layer_height_profile_from_ranges` +
`generate_object_layers`). La altura de la primera capa (`initial_layer_print_height`) es de `PrintConfig`, de la
placa: Bambu no la toma por objeto. `GCode::collect_layers_to_print` ordena las capas de todos los objetos por Z y une
las que difieren menos de `EPSILON`. Falda y borde se hacen para toda la placa; el borde de cada objeto sigue su
`brim_type`, `brim_width` y `brim_object_gap`.

## nudl hoy (hecho)
- `nudl_profile::OBJECT_KEYS` es el `PrintObjectConfig` de Bambu. Los objetos con opciones de objeto propias
  (`object_overrides`) o con rangos de altura propia (`nudl_model::volumes::range_heights`) se cortan aparte:
  `plate_job.rs` los agrupa por esos ajustes (los objetos sin ajustes siguen juntos, como siempre) y cada grupo usa
  su configuración (las comprobaciones de Bambu y la tabla de lo no aplicado, por grupo); `nudl_engine::slice_groups`
  corta cada grupo en sus capas (rangos: `layers::plan_ranges`, port de Bambu), las une por Z como Bambu y hace la
  falda y el borde de la placa con el borde de cada objeto. Un solo grupo es el corte de antes, byte a byte
  (`scripts/regression_md5.sh`: 61 casos idénticos). `nudl slice` manda esos archivos por el camino de placas.
- Las opciones de región de un objeto siguen como modificadores prisma.
- App: tarjeta "ESTE OBJETO" del inspector (y la hoja del objeto en el celular): ver, editar, quitar y agregar altura
  de capa, perímetros, densidad de relleno, soportes, tipo de soporte, borde y ancho del borde; los rangos se ven y se
  quitan. La lista marca los objetos con ajustes propios. Guardar en 3MF y `.bread` (PROG) los escribe; Bambu los lee
  (su CLI corta el 3MF guardado con la altura editada). Vista de recorridos: cada recorrido con su propio grosor.
- Oráculos (`scripts/make_object_settings_models.py`, `scripts/layers_by_object.py`): obj-mixed (0,12 con soporte,
  0,28, pin con borde exterior de 6 mm, cubo sin ajustes), obj-heights (lo mismo sin soporte), obj-ranges (rango de
  6 a 14 mm a 0,08) y 6 Benchys con ajustes distintos: capas por objeto iguales a Bambu en todos; gramos −0,1 %,
  +0,3 % y −0,2 %; obj-mixed +3,3 % solo por el cuerpo del soporte en árbol (#4: sin soporte +0,6 %).

## Lo que falta
- Opciones de objeto que el escritor imprime con el valor de la placa (`OBJECT_KEYS_PLATE_ONLY`, se avisan):
  `support_speed`, `support_interface_speed`, `wipe_speed`, `role_base_wipe_speed`, `seam_gap`.
- Opciones de objeto que nudl no aplica ni para la placa: las de la tabla `unsupported` se avisan también por objeto
  (balsa `raft_*` y planchado del soporte, #10; `xy_*_compensation`, `enable_circle_compensation`,
  `circle_compensation_manual_offset`, #51; `precise_z_height`; `interface_shells`; `slicing_mode`;
  `interlocking_*`; `support_filament`, `support_interface_filament`, `flush_into_*`, #62); otras no se leen en
  ningún lado: `support_interface_not_for_body`, `support_interface_loop_pattern`, `internal_bridge_support_thickness`,
  `top_one_wall_type`, `apply_scarf_seam_on_circles` y `scarf_angle_threshold` (#49), `mmu_segmented_region_*`.
- Orden de los objetos dentro de una capa compartida: nudl encadena por cercanía; Bambu usa
  `chain_print_object_instances` desde la torre de purga.
- Un objeto con opciones de rango que no son de región ni `layer_height` (Bambu las ignora; nudl también, sin aviso).
- Varios filamentos con ajustes por objeto: cortan bien (cada ranura por grupos) pero no hay oráculo.
- Acomodar usa la separación de soportes de la placa, no la de cada objeto.
- Ningún archivo real de MakerWorld con ajustes por objeto en `.local` para probar.

## Criterio de aceptación
Un 3MF real de MakerWorld con ajustes por objeto: capas por objeto iguales a Bambu, gramos ±1 %; las velocidades de
soporte y de limpieza propias de un objeto aplicadas.
