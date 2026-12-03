---
title: Diálogo de inicio con archivos recientes
milestone: M6 · La app a la par de Bambu Studio
labels: [app, proyecto, android]
depends: []
---
## Bambu / Breadslicer
Bambu Studio abre en su página de inicio (la pestaña Inicio, una WebView con los proyectos recientes). nudl copia en
cambio el diálogo de inicio de Breadslicer (#381, #397 de SoulCrafted-Slicer, `apps/slicer-gui`):
- `ui/start-dialog.slint`: una capa oscurecida dentro de la ventana con una tarjeta. A la izquierda las formas de
  empezar (reabrir el último archivo, abrir proyecto, importar modelo, escena vacía), a la derecha los recientes:
  miniatura o una baldosa con el tipo, nombre, carpeta con la carpeta personal como `~`, cuándo se usó, "mostrar en
  la carpeta" y una × que lo saca de la lista. Un archivo que ya no está se ve apagado con "No está" y no abre.
  Escape o un clic afuera la cierran; "No mostrar al iniciar" la apaga.
- `src/start_dialog.rs`: se muestra una vez que la ventana está en pantalla, después de contestar la recuperación,
  nunca si la app abrió con un archivo, si se recuperó o si se apagó. Si los archivos siguen ahí y sus miniaturas se
  leen en un hilo aparte (un disco lento o que falta no demora el arranque). Se oculta mientras carga un archivo y se
  cierra cuando hay objetos (también por deshacer). Vuelve cuando se vacía la escena, salvo que corra un trabajo o
  haya un mensaje abierto.
- `src/recent_files.rs`: la lista, los 10 más nuevos, actualizada al abrir y al guardar; en Windows mayúsculas y
  barras no distinguen archivos; dos ventanas mezclan sus listas al guardar.

## Hecho
- 2026-12-03: `src/recent.rs` (la lista, su tope de 10, `remember`/`forget`/`merge`, las etiquetas), copia de
  `recent_files.rs`. Se guarda en `state.json` (`recent`, `start_dialog`, `state::Saved`): solo la lista se mezcla
  con lo que otra ventana de nudl haya escrito (`Saved::save_to`).
- Se anota al abrir (cada archivo de una tanda que trajo objetos, o el `.gcode.3mf` abierto; el primero de la tanda
  queda arriba), al guardar un proyecto (3MF o `.bread`, `write_project`/`bread_saved`) y al exportar un paquete a un
  archivo en el escritorio (`platform::save_package`). Solo lo que nudl abre: STL, OBJ, 3MF (con `.gcode.3mf`) y
  `.bread`. No se anota una copia de respaldo recuperada (#87) ni lo de una corrida `--export`.
- `ui/start.slint` (global `Start`, `StartLayer`), copia de `start-dialog.slint` con el tema y los textos de nudl, y
  `kit/dialog.slint` de Breadslicer (copiado tal cual; `scripts/sync_breadslicer_kit.sh` lo copia ahora, y trajo
  `controls.slint` e `icons.slint` al día).
- `src/app/start.rs`: cuándo se muestra (`wanted_after`, `shows_now`), el hilo que revisa los archivos, las
  acciones. Abrir un reciente pasa por `App::open` (en lugar de la placa: `confirm_replace` pregunta si hay cambios
  sin guardar).
- 2026-12-03, pedido de Damian: vuelve cada vez que la escena pasa de tener algo a no tener nada, por el camino que
  sea: `start_scene_changed`, en `refresh_scene` (donde la ventana sabe si hay modelo, por donde pasa todo cambio de
  la placa): Borrar del último objeto, Borrar todo, borrar la placa con los últimos objetos, deshacer o rehacer hasta
  una escena vacía, un `.gcode.3mf` abierto que se deja. Al arrancar se pide una vez contestada la pregunta de la
  copia de respaldo (#87, `backup.rs`), sea cual sea la respuesta: un archivo dado al abrir nudl, un link que se
  descarga o una copia que se recupera la hacen esperar, y si no dejan nada en la escena (fallaron) se muestra.
  Nunca encima de un trabajo (acomodar, llenar, empaquetar, abrir, descargar, exportar todo, un guardado) ni de una
  pregunta abierta (guardar al cerrar, recuperar): espera (`start_settle`, de nuevo cada 300 ms mientras tanto) y se
  muestra si al terminar la escena sigue vacía. Nada con "No mostrar al iniciar".
- Modal (pedido de Damian): Escape, un clic afuera y el botón Atrás del celular ya no la cierran (Atrás sigue a
  Android, como en el resto de nudl); solo lo que está en ella: abrir, reabrir, importar, un reciente, la placa vacía
  o su ×. Con la barra de título propia (#90) la capa empieza debajo de la barra, así la ventana se sigue moviendo,
  minimizando y cerrando. Soltar archivos sobre la ventana con el diálogo abierto los abre como sobre la placa (el
  `DroppedFile` de winit va a `App::dropped` antes que a los elementos de Slint, así que la capa no lo tapa) y el
  diálogo se cierra al llegar.
- Capturas `--only start` nuevas: Escape (y Atrás en `--phone`) y un clic afuera la dejan abierta; un archivo soltado
  la cierra; deshacer hasta vaciar la trae, rehacer la cierra, Borrar del último objeto la trae; vaciada durante un
  trabajo espera y se muestra al terminar; abrir un archivo que no está la deja arriba. Pruebas:
  `app::start::tests::{a_launch_waits_for_what_it_opens_and_shows_if_it_fails, a_scene_that_empties_wants_the_dialog_back,
  an_emptied_plate_waits_for_jobs_downloads_and_questions, the_dialog_turned_off_stays_off}`.
- Miniaturas: la primera placa de un 3MF (`Metadata/plate_1.png`, lo que escriben Bambu Studio y un `.gcode.3mf`;
  si no, `Metadata/thumbnail.png`) leída con `nudl-zip`, o el primer bloque de un `.bread`
  (`nudl_model::bread::read_thumbnail`, que lee la cabecera antes y rechaza más de 4 MiB). PNG de hasta 512 px.
- Ajustes (el engranaje): sección "Inicio" con "Mostrar la ventana de inicio al abrir nudl"; en el celular, al final
  de la pestaña Perfiles.
- Celular: la misma tarjeta a pantalla completa, las formas de empezar arriba de la lista, filas de 64 px con la
  fecha bajo el nombre, × de 44 px, el botón Atrás la cierra.
- Textos en `strings.slint` y `recent.rs`, traducidos en el `.po` de español.
- Pruebas: `recent::tests` (orden, una sola vez por archivo, tope de 10, reloj atrasado, mezcla entre ventanas,
  mayúsculas en Windows, JSON, etiquetas, fechas), `state::tests` (ida y vuelta por `state.json`, dos ventanas),
  `app::start::tests` (cuándo se muestra, recuperación, PNG, miniaturas de 3MF, archivo que falta, la fila),
  `app::open::tests` (qué archivos de una tanda se anotan), `bread::tests::a_thumbnail_is_read_from_the_first_chunk_only`.
- Capturas: `nudl-gui --screenshot <dir> --only start [--phone] [--lang es]` (con `APPDATA` en una carpeta
  temporal): arma una lista inventada en `<dir>/start-home` (uno que falta), la pasa por su propio `state.json` y la
  lee de vuelta, y deja `start.png`, `start-dont-show.png`, `start-settings.png`, `start-empty.png`,
  `start-small.png`, `start-again.png` (`phone-start*.png`). Las líneas `start shot:` dicen ok/WRONG: un clic en el
  que falta no abre, Escape y un clic afuera cierran, la × saca uno, la casilla lo apaga en Ajustes y el interruptor
  lo prende, abrir un reciente lo oculta mientras carga y lo cierra al llegar (y lo pone primero en la lista), Borrar
  todo lo trae de vuelta y deshacer lo cierra.
- Revisión: un `state.json` que no se puede leer al guardar (otra ventana a mitad de escribirlo, un antivirus o
  OneDrive que lo tiene tomado, borrado) ya no vacía la lista: se mezcla con la última lista que vio esta ventana
  (`Saved::save_to`). Y `state.json` se escribe entero: a un archivo al lado y renombrado encima, así una ventana
  que arranca nunca lee uno a medias y vuelve a los valores por defecto (si el renombre falla 5 veces, se escribe
  en el lugar). Prueba: `state::tests::a_state_file_that_does_not_read_keeps_the_recent_files`.
- Revisión: un link de MakerWorld que llega al arrancar el celular (el sondeo del buzón, a los 300 ms, antes de la
  revisión de la copia a los 500 ms) cuenta como archivo abierto: el diálogo no tapa la descarga ni su Cancelar
  (antes, tocar un reciente lo abría y después la descarga lo reemplazaba). Una descarga en curso también es un
  trabajo que impide que vuelva al vaciar la placa, y el diálogo se oculta mientras descarga, como mientras carga.
  Pruebas: `app::start::tests::an_emptied_plate_waits_for_jobs_downloads_and_questions`,
  `app::link::tests::a_running_download_is_seen`.
- Lo que nudl avisa se ve con el diálogo arriba: mientras la capa se muestra, la misma pila de avisos (y el historial
  que abre) se dibuja encima de ella, arriba de la ventana (en el celular, la franja de siempre, sobre la tarjeta), y
  la de debajo se esconde. Así el error de un archivo que no se pudo abrir desde el diálogo, que es modal, se lee
  sin cerrarlo. `--only start` lo comprueba (`start-failed-open.png`, `phone-start-failed-open.png`).
- Ctrl+Z, Ctrl+Y y Ctrl+Shift+Z con el diálogo arriba hacen lo que los atajos de la ventana (deshacer, rehacer):
  un Borrar todo por error se deshace desde el diálogo, y los objetos que vuelven lo cierran. El resto de las teclas
  sigue sin llegar a la ventana. `--only start` lo prueba con las teclas, no con llamadas.

## Desviaciones
- No la página de inicio de Bambu Studio sino el diálogo de Breadslicer (pedido así).
- "Escena vacía" es "Placa vacía", y "Abrir proyecto…" dice "3MF o .bread" (Breadslicer: ".bread .lys").
- En el celular una sola fila "Abrir un archivo…": el selector de Android no ordena por tipo, así que "Abrir
  proyecto" e "Importar modelo" harían lo mismo. Sin "mostrar en la carpeta" (no hay explorador para los archivos
  de nudl). La carpeta personal (`~`) es la carpeta de archivos de la app, donde quedan los modelos abiertos.
- Se ofrece desde la revisión de la copia de respaldo, medio segundo después de crear la ventana, en vez del
  `when_interactive` de Breadslicer.
- También lee miniaturas de 3MF (Breadslicer solo de `.bread`) y anota los `.gcode.3mf` exportados (Breadslicer no
  anota exportaciones).
- Vuelve cada vez que la escena queda vacía, por cualquier camino (Breadslicer: al borrar el último objeto y al
  cerrar la escena), y también después de abrir nudl con un archivo, un link o una copia recuperada que no se pudo
  abrir (Breadslicer no se muestra si arrancó con un archivo o se recuperó). nudl no tiene "cerrar proyecto".
- Modal: Breadslicer la cierra con Escape o un clic afuera; nudl no (tampoco con Atrás en el celular), solo con lo
  que está en ella. Pedido de Damian, a propósito: sin el diálogo había que buscar un botón para abrir otro archivo.
  Con la barra de título propia la capa deja la barra libre (si la tapara, la ventana no se podría cerrar).

## Falta
- Los 3MF que guarda nudl no llevan imagen de la placa (Bambu escribe `Metadata/plate_1.png`): en la lista salen con
  la baldosa. Escribirla al guardar con `nudl_gcode::thumbnail::Solid`, como el paquete.
- Probarlo en un celular real: Atrás, abrir un reciente, y un archivo compartido a nudl cerrado (si llega después de
  la revisión de la copia, el diálogo se muestra y se oculta al cargar).
- En el celular un proyecto guardado queda en la carpeta de la app y entra en la lista; lo que se guarda en Descargas
  (G-code) no, porque no hay una ruta para volver a abrirlo.
- Exportar todas las placas a una carpeta (otras marcas, un `.gcode` por placa) no anota nada: nudl no abre `.gcode`.
- "Mostrar en la carpeta" mira `is_file`/`is_dir` en el hilo de la interfaz (`platform::reveal`): una carpeta de red
  que no responde congela la ventana. Breadslicer tiene el mismo código; pasarlo a un hilo.
- Resultados viejos del hilo: `seen` no se borra al mostrar, todos los resultados llegan juntos al final, y un hilo
  anterior puede pisar a uno más nuevo. Llevar un número de revisión por tanda y descartar las viejas.
- El tooltip del engranaje queda mal puesto después de pasar sobre una pestaña: el kit nuevo pone
  `ToolTipState.below` y `button-left`, y `settings.slint` (`SettingsButton`) no los vuelve a poner.
- Abrir una tanda de N archivos escribe `state.json` N veces (una por archivo anotado): anotarlos juntos.
- Los modelos descargados de MakerWorld (`%LOCALAPPDATA%\nudl\downloads`) entran como recientes y aparecen como "No
  está" cuando `fetch::forget_old` los borra: dejarlos fuera de la lista, o anotar el link.
- Cuando el diálogo aparece tarde (al terminar un trabajo), `fs.focus()` (`start.slint`, `changed visible`) le saca
  el teclado a Ajustes o al diálogo de la impresora si están abiertos. Y `focus-dialog()` no se llama nunca: después
  de un mensaje encima, el teclado no vuelve al diálogo.
- La pila de avisos encima del diálogo puede tapar partes de la tarjeta: el subtítulo en el celular, más con varios
  avisos, y en el escritorio a la altura mínima de la ventana.
- En el celular, Atrás con el diálogo arriba cierra la actividad (sigue a Android, como en el resto de nudl):
  aceptado así.
