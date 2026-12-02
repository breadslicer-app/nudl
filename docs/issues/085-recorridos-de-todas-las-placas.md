---
title: Recorridos de todas las placas a la vez
milestone: M6 · La app a la par de Bambu Studio
labels: [app, vistaprevia, placas, android]
depends: []
---
## Bambu
La vista previa de Bambu Studio muestra el G-code de una sola placa: `Plater::select_plate` pasa a
`Preview::update_gcode_result(partplate_list.get_current_slice_result())` y `GLCanvas3D::load_gcode_preview` carga ese
único `GCodeProcessorResult`. Después de "Cortar todo" sigue siendo una placa por vez (se cambia con las miniaturas de
placa); `PLATE_ALL_IDX` existe solo para exportar o enviar todas. Lo de nudl es propio.

## Hecho
- 2026-12-01: en Recorridos, un selector "Esta placa" / "Todas las placas" (se recuerda en `state.json`
  `all_plates`; oculto con una placa o con un `.gcode.3mf` abierto tal cual), en escritorio y celular. Con "Todas las
  placas" cada placa muestra sus recorridos en su lugar del layout, como la vista Modelo, y la cámara las encuadra.
  - Corte: las placas sin corte se piden a la cola de siempre (la activa primero, las demás en segundo plano), cada
    trabajo arma su vista previa (`Job::paths`); una placa ya cortada sin vista previa en la GPU la recupera de su
    G-code. Cada placa dice en su etiqueta si está cortando, falló, cargando o no entra en la memoria; solo se
    dibujan vistas previas de la clave actual de cada placa, nunca recorridos viejos.
  - Capas por altura: los pasos de la regla son todas las alturas de todas las placas; cada placa muestra sus capas
    dentro del rango (su etiqueta: "62/240", o "Empieza a 0.28 mm"), también el límite "Desde". El rango se guarda
    como alturas: no se mueve cuando llegan placas y pasa de una placa a todas y de vuelta.
  - Resultado: tiempo y filamento totales, placas cortadas (3/3), una línea por placa (clic: la vuelve activa) y el
    veredicto de todas; "Exportar todas las placas" y "Enviar placa N" (la activa, en ámbar; nunca todas). Clic o
    toque en una placa de la vista la vuelve activa.
  - GPU: las vistas previas se reusan por clave (dos placas iguales son un corte y una vista previa); mientras se
    ven todas, ninguna se descarta; todas juntas como mucho 1.5 GB (512 MB en el celular), la que no entra lo dice y
    el cortador ni la arma (cuenta sus bytes antes, `geometry::toolpath_mesh_bytes`). La placa activa se ve siempre:
    las últimas de la lista le dejan lugar. Al volver a "Esta placa" quedan la activa y las 3 últimas vistas en
    384 MB (celular: 1 en 96 MB); los trabajos del modo dejan de armar vistas previas (los cortes siguen).
- 2026-12-02 (revisión): volver a "Esta placa" con la vista previa de la activa todavía cargando o nunca armada la
  lee de su G-code y la muestra con las alturas elegidas; abrir un `.gcode.3mf` con el modo prendido lo apaga; un
  rango que ya no toca ninguna placa (la más alta borrada) vuelve al extremo más cercano; las etiquetas no tapan
  FRENTE; la pestaña Impresoras del celular dice "Enviar placa N".
- Pruebas: `app::all_plates::tests` (alturas, capas por altura, el rango al llegar placas y al borrar la más alta,
  qué placas faltan pedir, estado por placa, lugar para la activa, totales y veredicto),
  `render::tests::every_plate_draws_at_its_place_with_its_layers` (GPU: cada placa en su lugar con sus capas,
  desde arriba y abajo; fijadas sin descartar; el tope cuenta lo subido), `slicer::tests::the_gate_takes_only_what_fits`,
  `geometry::tests::the_preview_size_is_counted_exactly`, `phone_edit::label_tests::labels_keep_clear_of_the_front_mark`.
  El pegamento de `App` lo maneja la corrida de capturas: líneas `all check:` (ok/WRONG) al salir del modo mientras
  carga, con el tope bajado y una placa que no entra cliqueada, al borrar la más alta, y al abrir un `.gcode.3mf`.
- Capturas y medidas: `nudl-gui --screenshot <dir> --only allplates [--phone] [--lang es] --open <modelos>...`
  (un modelo: `NUDL_ALL_SHOT_PLATES=N` copias giradas). Medido (escritorio, ventana 984x894): 3 placas distintas
  53 MB, cuadro 0.4 ms (una placa 0.2 ms); 6 Benchy 109 MB, 1.0 ms; 12 Benchy 217 MB, 1.8 ms; 24 Benchy 435 MB,
  2.5 ms (una placa 0.3 ms), todas a la vista en 8.1 s desde el selector.

## Falta
- Probarlo en un celular real (Vulkan, memoria de GPU compartida).
- Un `.gcode.3mf` de varias placas abierto tal cual se sigue viendo de a una placa.
- Placas con distinta altura de capa en un proyecto: solo con altura adaptativa hasta que haya altura por objeto o
  por placa (#59, #60, #74); la regla ya lo maneja (probado), falta una captura.
- Con muchas placas las etiquetas que se tapan muestran solo el número; el estado de cada una está en la lista del
  resultado.

## Criterio de aceptación
Con 3 placas de modelos distintos, "Todas las placas" corta las que faltan, las muestra lado a lado, la regla corta
cada una por altura, y "Enviar" manda solo la placa activa que dice el botón; en el celular igual.
