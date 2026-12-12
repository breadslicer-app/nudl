---
title: "Pausa, cambio de color y G-code propio en una capa"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, app, paridad]
depends: []
---
## Bambu
`libslic3r/CustomGCode.cpp` (tipos ColorChange, PausePrint, Custom, Template, ToolChange), guardados en
`Metadata/custom_gcode_per_layer.xml`; `ToolOrdering::assign_custom_gcodes` los pone en su capa y `GCode::process_layer`
escribe `machine_pause_gcode` (A1: `M400 U1`), el cambio de filamento (M600 o `change_filament_gcode`),
`template_custom_gcode` o el texto del usuario. En la app se agregan con el "+" del deslizador de capas
(`GUI/IMSlider.cpp`).

## Dónde para Bambu (leído del código, 02.07.01.62)
- La marca guarda la Z del tope de la capa en la que está la manija: `IMSlider::add_code_as_tick` →
  `add_tick(tick, type, extruder, m_values[tick])` (`GUI/IMSlider.cpp:397`). El tooltip de Bambu dice "Insert a pause
  command at the beginning of this layer" (`IMSlider.cpp:1327`).
- `ToolOrdering::assign_custom_gcodes` (`GCode/ToolOrdering.cpp:2785`) la pone en la capa de tope más cercano (empate:
  la de arriba; debajo de la primera: la primera; arriba de la última: ninguna), recorriendo de la última marca a la
  primera (de dos en una capa queda la primera). Los `ToolChange` no van ahí: cambian el filamento de las capas
  (`custom_tool_changes`, `ToolOrdering.cpp:515`, solo si la impresión y las marcas son `MultiAsSingle`).
- `GCode::process_layer` la escribe con `emit_custom_gcode_per_print_z` (`GCode.cpp:4376`): después de
  `change_layer` (`GCode.cpp:4259`: retracción + wipe de la capa anterior; la subida en Z queda pendiente,
  `m_need_change_layer_lift_z`, `GCode.cpp:5601`), del `layer_change_gcode` (`M73 L`/`M991`, `GCode.cpp:4278`) y antes
  de la primera travesía de la capa. O sea: **la capa N−1 está terminada, la N no empezó**. Con la manija en la capa
  42, Bambu muestra la 42 impresa, pero la impresora para con la 41 terminada: esa es la confusión.
- Lo escrito: pausa `; PAUSE_PRINTING` + `machine_pause_gcode` + línea vacía; plantilla/propio `; CUSTOM_GCODE` +
  texto. El M600 de "cambio de color" está compilado fuera (`#if 0`, `GCode.cpp:3961`): un `ColorChange` (de otro
  laminador) escribe solo `; CUSTOM_GCODE` y su `extra`.
- Estimador: `process_M400` solo suma `S`/`P` (`GCode/GCodeProcessor.cpp:5624`): la pausa no suma tiempo.

## Qué hace el A1 / A1 mini
Ambos heredan `fdm_bbl_3dp_001_common`: `machine_pause_gcode = "M400 U1"`, sin `template_custom_gcode` (Bambu no ofrece
"Add Custom Template"). Bambu no tiene "cambiar color" con M600:
- **Sin AMS lite** (un filamento): el menú solo ofrece Pausa y G-code propio. La pausa escribe `M400 U1`: la impresora
  queda en pausa (la pantalla muestra la capa N+1 de M73, la que viene) con la capa N−1 terminada, la boquilla donde
  terminó esa capa, retraída, sin subir. El cambio de color es a mano: descargar y cargar desde la pantalla y reanudar.
- **Con AMS lite** (varios filamentos en el proyecto): "Change Filament → Filament n" es un `ToolChange`; desde esa capa
  la placa imprime con el filamento n y el cambio es el `change_filament_gcode` normal (`M620 S[n]A` … `T[n]` …
  `M621 S[n]A`: corte, cambio, purga), sin parar. El `A` de `M620` es "solo si hay AMS" (comportamiento del firmware,
  no está en el código de Bambu).
- Qué hace físicamente el firmware con `M400 U1` (si aparca el cabezal, si mantiene temperatura) no está en el código
  de Bambu: falta probarlo en una impresión.

## Hecho
- `crates/model/src/custom_gcode.rs`: tipos de Bambu (`Kind`, `Item`, `Mode`, `Info`), lectura de todas las placas
  (formato nuevo y el viejo de PrusaSlicer con `gcode=`), escritura como Bambu (`gcode` con la pausa/plantilla de la
  máquina), `tool_changes` (`custom_tool_changes`: filamento de más → el 1, solo `MultiAsSingle` y objetos de un
  filamento). `PlateInfo::custom_gcodes` por placa: `load_project` las lee, `write_project_meta` las guarda
  (`SavePlates::machine_gcodes`). `filaments.rs` ya no las descarta.
- `crates/gcode/src/custom.rs`: `assign` (port de `assign_custom_gcodes`, con la regla de color visible arriba) y
  `emit` (`emit_custom_gcode_per_print_z`); el escritor (`writer.rs`) las escribe tras el `layer_change_gcode` y antes
  de la subida/travesía, y las cronometra como Bambu (la pausa, 0 s). `WriterOptions::{custom_gcodes, custom_mode}`.
- CLI (`main.rs`, `plates.rs`): cada placa con sus marcas; los cambios por altura siguen ahora la regla de Bambu.
- App (`app/layer_codes.rs`, `ui/layer_codes.slint`): el deslizador de capas de Recorridos con las marcas de Bambu
  (línea en la pista, bloque PAUSA / AMS / PROPIO / PLANTILLA, banda del filamento nuevo arriba de un cambio), menú
  con clic derecho en el deslizador, el "+" junto a la manija o pulsación larga (celular): agregar pausa, G-code propio
  (editor), plantilla (si la máquina tiene), cambio de filamento (con 2+ filamentos y la placa en uno); editar/quitar
  la marca de la capa. Cada cambio es un paso de deshacer, cambia la clave de la placa (se vuelve a laminar) y Ctrl+S
  lo guarda; al abrir un 3MF vuelven las marcas de cada placa.
- Lo claro (`.po` en/es): tooltip de la marca y recuadro sobre la vista (ver más abajo el formato de ahora). Con la
  manija en una pausa o G-code la vista dibuja hasta la capa anterior y el recuadro dice "Vista: capas 0–23, lo impreso
  cuando se ejecuta". Un cambio de filamento dice qué filamento queda en la capa de abajo y cuál
  imprime desde la marcada (el que de verdad imprime: uno que no existe es el 1, como Bambu); la vista pasa a "por
  filamento" y las capas desde el cambio salen en su color. Un cambio que no se aplica (un filamento, objetos en
  varios, marcas hechas para varios) queda gris y dice por qué; al abrir el archivo un aviso lo dice, y la CLI avisa
  cuando un filamento se cambia por el 1. "Borrar todo" quita las marcas de la placa (y las de todas si no queda
  nada, como `delete_all_objects_from_model` de Bambu), en el mismo paso de deshacer.
- Oráculo (`scripts/make_custom_gcode_models.py`, `.local/oracle/codes/{single,two}`): cubo de 20 mm con pausa a 5 mm,
  cambio a 7 mm y G-code propio a 9 mm. Un filamento: las mismas líneas en las mismas capas y en el mismo lugar
  (después de `M991`, antes de la subida), tiempo 1167 s contra 1165 s de Bambu (+0,2 %). Dos filamentos (cambio a
  filamento 2 a 7 mm): mismas capas, sin torre, tiempo 1249 s contra 1248 s (+0,1 %; era +3,8 % con torre).
  `nudl check` sin hallazgos. Sin marcas la
  salida no cambia: la CLI del commit anterior (worktree aparte, su propio target) contra esta, `scripts/pinned_md5.sh`
  (8 casos) y `scripts/regression_md5.sh` (63 casos) idénticos salvo los dos proyectos de prueba con marcas.
- Editar una marca no vuelve a laminar (como `Print::apply` de Bambu, `PrintApply.cpp:1559`: una pausa o G-code
  invalida solo `psGCodeExport`; un cambio de filamento, `psWipeTower` también). El laminado de la app va por pasos
  (`plate_job::slice_objects`, `assemble`, `export`) y el trabajador guarda los de la placa mostrada
  (`slicer::Stages`): una pausa reexporta el G-code y la vista previa sigue (la misma en la GPU, `share_paths`); un
  cambio de filamento rehace el plan y la vista sobre los objetos ya laminados. Igual byte a byte que un laminado
  completo (test `a_mark_edit_on_the_kept_slice_is_a_full_slice`). Benchy, de agregar una pausa a G-code y tiempo:
  552 ms antes (espera de 150 ms + laminado completo), 132 ms ahora. Colorear por filamento es una vista (el
  filamento de cada segmento va en el alfa de su color, `render::Uniforms::paths_mode`): no lamina nada.
- Cambio de filamento por altura sin torre de purga (pedido de Damian: el bloque de cambio del A1, `M620`/`T`/`M621`,
  ya purga en el canal). **Desvío de Bambu, escrito acá:** Bambu sí hace torre en ese caso. `Print::apply` normaliza
  la configuración con `DynamicPrintConfig::normalize_fdm_2` (`PrintConfig.cpp:7393`, desde `PrintApply.cpp:1866`):
  sin torre si la impresión usa un solo filamento, pero cuenta los filamentos con `Print::extruders(true)`
  (`Print.cpp:509`), que suma el de cada `ToolChange`; con dos filamentos queda la torre y `fill_wipe_tower_partitions`
  la planifica (oráculo con dos perfiles distintos, `.local/oracle/codes/two-presets`: torre, 5,35 g, 1366 s). El
  oráculo anterior sin torre era un efecto de la CLI de Bambu: con un 3MF de Bambu y el mismo perfil de filamento
  cargado dos veces apaga la torre (`BambuStudio.cpp:2616` y `4170`, "disable prime tower for only one filament").
  nudl porta esa regla de `normalize_fdm_2` (sin timelapse suave ni detección de enredo) contando solo los
  filamentos de los objetos (`plate_job::no_tower_for_height_changes`, solo con cambios por altura), y el cambio sin
  torre es el de Bambu, `GCode::set_extruder` (`GCode.cpp:7563`: retracción de cambio, G-code de fin de filamento,
  subida, `change_filament_gcode` con `max_layer_z` de la altura impresa, ventilador de vuelta, `M104`, G-code de
  inicio, y el siguiente camino desretrae lo del cambio), no el bloque `CP TOOLCHANGE` de la torre. Vuelve el
  timelapse de cada capa. Objetos en varios filamentos siguen con torre (test
  `a_filament_change_by_height_has_no_prime_tower`). Para volver al comportamiento de Bambu alcanza con no llamar a
  esa regla.
- El cambio sin torre vale para todo cambio sin torre, también objetos en dos filamentos con `enable_prime_tower=0`
  sin marcas (antes iba por el bloque `CP TOOLCHANGE`): es lo que hace Bambu. Oráculo de Bambu, dos cubos con dos
  perfiles distintos (PLA Basic, PLA Matte) y la torre apagada (`.local/oracle/two-cubes-notower`): sin torre, 100
  cambios, 97 con la misma secuencia de comandos que nudl (los otros 3 difieren solo en cuántos tramos tiene el
  barrido), purga 15,35 m igual, filamento 53,80 g contra 53,78 g, tiempo -2,1 %. Como Bambu, antes de un cambio a
  mitad de capa barre con la retracción de cambio (`retract_length_toolchange`, a `prime_tower_max_speed`), y una
  capa que empieza con un cambio sube recién en el cambio, después del ventilador, la retracción y el G-code de fin de
  filamento (`M991`, `M106`, `G1 E-1.2`, fin de filamento, `G3 Z`). Caso en `oracle_suite.sh`
  (`multi-notower`, cuarto campo: colores de los filamentos) y en `regression_md5.sh` (también `codes-two-multi`).
- Una altura que no es un número (`top_z="nan"` o `"inf"` en un 3MF) no es una capa: se deja afuera al leer y al
  escribir (3MF y `.bread`; en `.bread` se escribía `null` y el documento entero de nudl dejaba de leerse, con los
  nombres, bloqueos, ajustes y lugares de las placas).
- `.bread` guarda las marcas en la entrada `PROG` de nudl (SPEC §13, sujeto `FFFFFFFF`, `DOC_VERSION` 1, sin cambio
  de spec): `PlateDoc.custom_gcode` (`mode`, `marks`: `print_z`, `type`, `extruder`, `color`, `extra`), opcional, así
  que los archivos de antes abren sin marcas. Una placa con marcas siempre se escribe (con los lugares de los
  objetos), y las marcas vuelven solo con los lugares: si otro programa movió un modelo, se dejan afuera y se avisa.
  Ida y vuelta exacta al bit (test `marks_come_back_with_the_places`, con `float_roundtrip` de serde_json activado
  en el workspace: sin él algunas alturas volvían 1-2 ULP distintas; las salidas no cambian, md5 idénticos).
- Capturas: `--only codes --open <3mf>` (también `--phone`, `--lang es`), líneas `codes shot:` ok/WRONG.
- Lo que dice una marca, una sola vez (pedido de Damian): el texto de la marca en la que está la manija va solo en el
  recuadro sobre la vista (sigue a la manija y suma qué se ve); ya no sale además como aviso arriba al agregar o
  convertir, ni como tooltip al pasar sobre esa marca (el tooltip queda para las demás). Todos los textos son una
  primera línea con qué pasa y 1-3 puntos cortos ("Pausa en la capa 10 (Z 2.20 mm)" / "• Para después de la capa 9; la
  pantalla muestra 11/15" / "• Cargá el filamento 2 a mano y tocá reanudar"); el G-code propio va al final, sangrado.
- La fila de la manija es "… PAUSA 10": el botón del menú primero, la marca de esa capa y la capa. La marca y la capa
  arrastran la manija como el deslizador, después de 6 px (una pulsación larga en el celular abre el menú y no
  arrastra; un arrastre no abre el menú); clic derecho en la fila abre el menú. El `CodeRuler` es más ancho que el
  deslizador para que la fila entre (190 px escritorio, 200 celular); solo la franja del deslizador (`hit-width`, 92 y
  104 px) y la fila toman el puntero, el resto pasa a la vista. Líneas `codes shot:` del menú en la fila y del arrastre.
- Cambio AMS ↔ pausa (pedido de Damian: un proyecto de MakerWorld con un cambio de filamento por altura, impreso en un
  A1 sin AMS lite, salió de un color: el `M620 S1A` del cambio es "solo si hay AMS" y la impresora lo saltea). **Propio
  de nudl:** el menú de Bambu (`IMSlider::render_edit_menu`) no cambia el tipo de una marca; solo cambia el filamento
  de un `ToolChange` (`TickCodeInfo::switch_code_for_tick`, que pone tipo, filamento y color juntos, lo que sigue
  `Item::as_tool_change`). En el menú de una marca (clic derecho, el "…" junto a la manija o, en el celular,
  pulsación larga, ahora también sobre la marca misma): "Convertir en pausa (cambio de filamento a mano, sin AMS)" y,
  en una pausa con 2+ filamentos, "Convertir en cambio AMS al filamento n" (el que recuerda) o un submenú de
  filamentos. La marca queda en su capa (si su altura no era el tope de una capa pasa al tope de la capa en que se
  mostraba: un cambio y una pausa entre dos topes caen en capas distintas). La pausa es la de Bambu: `extruder` es el
  filamento que imprime ahí (el de la placa o el de un cambio anterior; Bambu da a una pausa el de la placa,
  `IMSlider::add_code_as_tick`, y su leyenda lee `last_color[extruder - 1]`, `BaseRenderer.cpp`: un filamento que ya
  no existe lo leería fuera de la lista) y `color` vacío. El filamento del cambio va aparte, `Item::target`: atributo
  `nudl_target` en el 3MF (el lector de Bambu, `_extract_custom_gcode_per_print_z_from_archive`, toma solo los
  atributos que nombra; su escritor no lo vuelve a escribir, así que tras guardar en Bambu queda una pausa común) y
  `target` en `.bread` (tests `a_change_turned_into_a_pause_and_back`, `a_change_turned_into_a_pause_comes_back`,
  `marks_come_back_with_the_places`). Es una edición de marca más, un paso de deshacer, sin volver a laminar los
  objetos: como un cambio por altura entra en `changes_key`, se reusa el corte de los objetos y se rehace el plan de
  filamentos (`psWipeTower` de Bambu) y el G-code; si ese plan ya estaba guardado, solo el G-code
  (`codes shot: timing … slice 0 ms`). Con el modelo del usuario
  (`--filaments "#FFFFFF,#000000"`): el cambio escribe `M620 S1A` … `T1` … `M621 S1A` al empezar la capa de Z 2.2
  (la 11/15, con la de Z 2.0 terminada); convertido en pausa, en el mismo lugar `; PAUSE_PRINTING` + `M400 U1`
  (el `machine_pause_gcode` del A1), sin `M620 S1A`, y el paquete queda de un filamento.
- Rótulos: el bloque de un cambio de filamento dice AMS (antes COLOR, que parecía una pausa) y el texto "Cambio AMS
  antes de la capa n … El AMS lo cambia solo, sin parar. Una impresora sin AMS lo saltea y sigue con el mismo
  filamento: convertilo en pausa para cambiarlo a mano."; "Cambio AMS desde la capa n" en el menú. COLOR queda solo
  para el `ColorChange` de otros laminadores. Una pausa hecha de un cambio dice "cargá el filamento n a mano y
  reanudá". Capturas `codes-to-pause-menu.png`, `codes-to-pause.png` (también `phone-`); en el celular el menú de las
  capturas se abre con el "+" o la pulsación larga sobre la marca (antes la captura no mostraba ningún menú).

## Falta
- El `.gcode.3mf` no lleva `Metadata/custom_gcode_per_layer.xml` (Bambu lo copia al paquete laminado).
- Segunda capa: Bambu escribe `M106`/`M1003 S1` antes de la marca; nudl después (el resto de las capas, igual).
- El tooltip de Bambu suma el tiempo estimado hasta la marca; nudl todavía no.
- "Jump to Layer" del menú de Bambu no está.
- "Todas las placas" (deslizador por altura) no muestra marcas ni deja agregarlas (sus pasos son alturas de todas
  las placas, no capas de la activa).
- Con "Compatible con Bambu Studio" apagado, Bambu no lee las marcas (solo las lee de sus propios proyectos).
- Probar en un A1 real qué hace el cabezal con `M400 U1`.
- `plate_job.rs` (`slice_objects`): el rechazo `TowerLayerHeights` corre con la torre todavía encendida: una placa con
  objetos en un filamento a distintas alturas de capa y un cambio por altura se rechaza aunque no se haga torre (en
  parte de antes).
- `slicer.rs` `run`: los pasos guardados copian el corte de cada filamento en cada laminado completo, aun sin marcas,
  y el trabajador guarda hasta 2 juegos de objetos y 2 ensamblados que no suelta al reemplazar la escena (cientos de
  MB en un celular). Ideas: guardarlos solo cuando un cambio por altura podría aplicarse, soltarlos al reemplazar la
  escena, o que `assemble` tome prestado.
- Los ajustes propios de cada placa no están en ninguna clave de caché (de antes).
- `load_project_placing` llama a `read_3mf_colours`, que descomprime todas las partes del modelo para buscar
  `paint_color`, solo para las marcas (`plates.rs`): debería leer solo `custom_gcode_per_layer.xml`.
- "Pausa antes de la capa 0 … antes de imprimir nada" no es del todo cierto: la línea de purga ya está hecha.
- Un `ToolChange` con `extruder="0"` pasa a ser el filamento 1; en Bambu 0 es "sin cambio".
- El filamento que recuerda una pausa hecha de un cambio (`nudl_target`) no se renumera al quitar o reordenar
  filamentos (Bambu renumera solo los `ToolChange`, `Plater.cpp:22084`), y un cambio a un filamento que la impresión no
  tiene (que imprime con el 1) pasa a decir "cargá el filamento 4". (Las pausas viejas de PrusaSlicer con el mensaje en
  `color` ya no se toman por convertidas: el filamento recordado tiene su propio atributo.)
- Arrastrar una marca no la cambia de altura: la fila arrastra la manija (como Bambu, cuyas marcas no se arrastran).
  Mover una marca a otra capa sería una función nueva.
- La franja del deslizador (`CodeRuler`, `touch-area`) no tiene el freno de la fila: si una pulsación larga abrió el
  menú, seguir moviendo el dedo igual mueve la manija (de antes).
- La rueda sobre el "…" acerca la vista; sobre la ficha y el número cambia de capa.
- `codes_shots.rs` paso 10 dice "the handle stayed on layer {held}" sin comprobarlo.
- La ficha de una marca cercana se pisa con la fila de la manija, ahora más ancha (capas 33-34 en `codes-custom.png`).
- Enviar a una impresora sin AMS una placa con cambios AMS no avisa. Bambu no convierte marcas: su diálogo de envío
  (`SelectMachine.cpp`) muestra "Multi-color with external" ("Manually change external spool during printing for
  multi-color printing", `m_ext_change_assist`) cuando el firmware lo anuncia (`is_support_ext_change_assist`, bit 48
  de `fun` o bit 16 de `flag3`, `DeviceManager.cpp`) y 2+ filamentos van al carrete externo
  (`is_enable_external_change_assist`); lo manda como `task_ext_change_assist` al plugin de red cerrado, así que el
  campo MQTT no está en el código de Bambu. nudl manda siempre `use_ams: true` con 2+ filamentos (`nudl_send::job`
  `with_ams`), y ni `Status` ni el `PrinterState` del puente dicen si hay AMS (está en `raw`: `ams.ams`,
  `ams_exist_bits`); `state.json` `slots` son los filamentos de la app, no el AMS. Hace falta: el AMS en el estado
  (protocolo del puente y envío directo), el aviso en el diálogo de envío con "convertir en pausas" (y reexportar
  antes de subir), o averiguar el campo de `ext_change_assist` y portarlo.
