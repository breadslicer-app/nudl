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
las que difieren menos de `EPSILON`; `; LAYER_HEIGHT:` es el paso desde la capa anterior y se repite donde un camino
imprime con otra altura. Falda y borde se hacen para toda la placa (la falda rodea las capas de todos los objetos
hasta la Z de la capa `skirt_height` más alta); el borde de cada objeto sigue su `brim_type`, `brim_width` y
`brim_object_gap`. Con torre de purga, `Print::validate` rechaza objetos de distinta altura de capa (su CLI devuelve
-51). Su `ConflictChecker` rechaza caminos de objetos distintos que se cruzan.

## nudl hoy (hecho)
- `nudl_profile::OBJECT_KEYS` es el `PrintObjectConfig` de Bambu. Los objetos con opciones de objeto propias que
  cambian algo (`effective_overrides`: un valor igual al de la placa, o el valor por omisión que el corte lee, no
  separa el objeto; tampoco lo que nudl imprime igual: una balsa, que nudl imprime como 0 y avisa nombrando el
  objeto, ni los ángulos de soporte con el soporte apagado) o con rangos de altura propia
  (`nudl_model::volumes::range_heights`) se cortan aparte:
  `plate_job.rs` los agrupa por esos ajustes (los objetos sin ajustes siguen juntos, como siempre) y cada grupo usa
  su configuración (las comprobaciones de Bambu y la tabla de lo no aplicado, por grupo); `nudl_engine::slice_groups`
  corta cada grupo en sus capas (rangos: `layers::plan_ranges`, port de Bambu), las une por Z como Bambu y hace la
  falda y el borde de la placa con el borde de cada objeto. El soporte de un grupo esquiva los objetos de los demás
  grupos y el soporte de los grupos anteriores (`separate_supports`: `nudl check` sin choques en las placas de
  prueba con soportes juntos, también 20 Benchys con ajustes propios). Los grupos se cortan de a `threads/4` (al
  menos 2) para que la memoria quede cerca de la de un solo grupo (20 Benchys con soporte: 1,40 GB contra 1,64 GB
  como un grupo y 1,81 GB todos a la vez). La falda termina tras `skirt_height` capas de la placa, también con
  varios filamentos. Un solo grupo es el corte de antes, byte a byte (`scripts/regression_md5.sh`: 61 casos
  idénticos).
  `nudl slice` (también con `--filaments`) manda esos archivos por el camino de placas.
- Alturas de capa: ≤ 0 o mayor que la boquilla (del objeto o de un rango) se rechaza nombrando el objeto; fuera de
  `min_layer_height`..`max_layer_height` de la impresora se avisa y se corta como se pidió (como avisa Bambu; un
  rango por encima de la boquilla es regla propia de nudl, Bambu no lo valida). Un objeto que no imprime nada se
  rechaza; `nudl check` da error `object-not-printed` si un objeto de la placa no tiene nada impreso.
- Torre de purga con objetos de distinta altura: se rechaza como Bambu; sin torre corta (oráculo de dos filamentos).
- Un objeto cuyos rangos cambian su altura de capa tiene altura variable para Bambu (`has_variable_layer_heights`,
  `check_object_layers_fixed`): su árbol por omisión es el hybrid, no el orgánico (que trabaja con una sola altura y
  dejaba ramas en el aire tras un rango de 0,06 mm).
- G-code: `; LAYER_HEIGHT:` como Bambu (la primera de cada capa igual a Bambu en todos los oráculos; Bambu además la
  escribe en puentes de capas no compartidas: nudl no, para no cambiar las placas de siempre) y `; nudl group: <n>`
  en cada parte de una capa compartida. `nudl check`: `support-floating` sigue el ritmo del propio soporte en cada
  celda (una capa de soporte que falta se detecta; sin falsas alarmas en capas intercaladas, ni en los árboles de
  Bambu) y `objects-collide` es el `ConflictChecker` de Bambu (No imprimir). El veredicto de la app sale en su idioma.
- Las opciones de región de un objeto siguen como modificadores prisma.
- `nudl slice` avisa por nombre lo que el escritor imprime con el valor de la placa (`pin: its own support_speed not
  applied`), también en placas agrupadas.
- App: tarjeta "ESTE OBJETO" del inspector (y la hoja del objeto en el celular): ver, editar, quitar y agregar altura
  de capa (dentro de los límites de la impresora), perímetros, densidad de relleno, soportes, tipo de soporte, borde
  y ancho del borde, en uno o en todos los objetos seleccionados (un solo paso de deshacer); los rangos se ven y se
  quitan. La lista marca los objetos con ajustes propios. Guardar en 3MF y `.bread` (PROG) los escribe; Bambu los lee
  (su CLI corta el 3MF guardado con la altura editada). Vista de recorridos: cada recorrido con su propio grosor.
- Pruebas: `apps/cli/src/plate_job_tests.rs` corta placas reales y revisa el G-code (Z sube, E por mm según la
  altura marcada, marcadores, torre por paso de Z, nada de soporte dentro de otro objeto, `nudl check`).
- Oráculos (`scripts/make_object_settings_models.py`, `scripts/layers_by_object.py`,
  `scripts/height_markers.py`): obj-mixed, obj-heights, obj-ranges, 6 Benchys, el 3MF guardado por la app,
  obj-heights con falda de 3 capas y con dos filamentos sin torre: capas por objeto iguales a Bambu en todos; gramos
  +0,3 %, +0,7 %, −0,2 %, +0,3 % y +0,3 %; obj-mixed y el guardado +3,3 % y +3,0 % solo por el cuerpo del soporte en
  árbol (#4).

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
- `; LAYER_HEIGHT:` en cada camino de otra altura (puentes) como Bambu, también en placas de un solo grupo (cambia
  su G-code).
- Un objeto con opciones de rango que no son de región ni `layer_height` (Bambu las ignora; nudl también, sin aviso).
- Acomodar usa la separación de soportes de la placa, no la de cada objeto.
- Con los soportes de la placa apagados, el `support_type` propio de un objeto que prende los suyos se pierde
  (`effective_overrides` mira cada opción sola, y con la placa sin soporte "no cambia nada"): la placa de prueba
  `inter-normal` (normal por objeto) sale con árbol, igual que `inter`; con `--set enable_support=1` sale normal.
- `support_style=tree_organic` con rangos que cambian la altura de capa: Bambu se niega ("Variable layer height is not
  supported with Organic supports."); nudl lo corta con el árbol orgánico.
- Ningún archivo real de MakerWorld con ajustes por objeto en `.local` para probar.

## Criterio de aceptación
Un 3MF real de MakerWorld con ajustes por objeto: capas por objeto iguales a Bambu, gramos ±1 %; las velocidades de
soporte y de limpieza propias de un objeto aplicadas.
