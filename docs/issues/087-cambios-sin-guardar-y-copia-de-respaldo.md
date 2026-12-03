---
title: "Cambios sin guardar: preguntar al cerrar y copia de respaldo para recuperar tras un cierre forzado"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, proyecto, android]
depends: []
---
## Contexto
Al cerrar nudl no pregunta si guardar la escena, y al abrirlo otra vez no hay forma de recuperarla: cerrar la
ventana pierde todo el trabajo sin avisar. En el celular Android mata la app sin aviso (memoria, deslizarla de las
recientes), así que ahí se pierde aunque nadie la cierre.

Bambu Studio 02.07.01.62 hace dos cosas:

1. **Pregunta al cerrar** (`MainFrame.cpp`, `wxEVT_CLOSE_WINDOW` → `Plater::close_with_confirm`): si el proyecto
   tiene cambios, "The current project has unsaved changes, save it before continue?" con Sí / No / Cancelar.
   Sí guarda (`Plater::save_project`: sin nombre todavía, "Guardar como"; cancelar el diálogo de archivo cancela el
   cierre), Cancelar deja la ventana abierta. "Cambios" es `Plater::up_to_date(false, false)`: la escena vacía no
   tiene cambios; si no, hay cambios cuando la pila de deshacer está en otro paso que el guardado
   (`UndoRedo::StackImpl::has_real_change_from`: deshacer hasta el paso guardado vuelve a estar limpio) o cuando
   cambiaron los perfiles (`put_other_changes`, que solo borra el guardado).
2. **Copia de respaldo periódica** (`bbs_3mf.cpp`, `_BBS_Backup_Manager`; `backup_switch` encendido y
   `backup_interval` 10 s por defecto, Preferencias "Auto-Backup ... every"): cada intervalo, si la escena cambió desde
   la última copia (`up_to_date(false, true)`), escribe el proyecto en su carpeta de respaldo con `lock.txt` (el pid)
   y `origin.txt` (el archivo de origen). Al arrancar (`EVT_RESTORE_PROJECT`, `has_restore_data`), si quedó una
   copia de una sesión que no cerró bien (su pid ya no corre), ofrece "Restore" / "Cancel"; restaurar la carga como
   proyecto con cambios. Guardar borra la copia (`remove_backup(model, false)`); cerrar bien borra la carpeta
   (`set_backup_path("")`).

## Hecho
- Cambios sin guardar (`apps/gui/src/app/history.rs`): cada estado de la escena tiene un número que ningún otro tuvo
  (el tiempo de snapshot de Bambu); el proyecto no tiene cambios mientras la escena está en el estado guardado, así
  que deshacer hasta él vuelve a estar limpio, como `has_real_change_from`. Los ajustes (perfil, filamentos, un
  valor, el tipo de placa) cuentan hasta guardar (`put_other_changes`). Los trazos de pintura después del primero de
  una sesión y deshacer pintura no son pasos propios: igual marcan cambios. Abrir un 3MF o `.bread` solo, en lugar
  de la placa, empieza sin cambios (`load_project` → `up_to_date(true, …)`); importar modelos son cambios.
- Al cerrar (`apps/gui/src/app/backup.rs`): la ventana (botón, Alt+F4) y el instalador de una actualización en el
  escritorio piden Guardar / No guardar / Cancelar si hay cambios. Guardar va a "Guardar" de siempre: un proyecto
  de `.bread` se guarda en su archivo; si no, el diálogo de archivo (cancelarlo no cierra). Cierra cuando termina
  bien ese guardado (no otro: cada guardado tiene su número) y el proyecto no cambió mientras; si falla, o cambió,
  no cierra. Escape y el fondo son Cancelar. Todo cierre espera los guardados en curso (un Ctrl+S, por ejemplo):
  la ventana queda y dice "Guardando el proyecto antes de cerrar…"; si uno falla, no cierra. Un guardado que termina
  con el proyecto ya cambiado no borra la copia de respaldo.
- Lo mismo antes de poner otro proyecto en lugar de este (Bambu: `close_with_confirm` en `load_project` y
  `new_project`): abrir en lugar de la placa (el selector, el ejemplo, un link de MakerWorld, lo que llega al celular
  para abrir en su lugar), abrir un `.gcode.3mf` (que abre solo) y recuperar una copia. No guardar o Guardar borran
  la copia del proyecto anterior (`set_backup_path("")`); agregar un modelo a la placa no pregunta. Las capturas que
  no son `--only backup` abren archivos en el lugar de placas editadas como parte de su guion: no preguntan.
- Copia de respaldo: cada `backup_interval` segundos (10 por defecto, interruptor encendido: los de Bambu), si el
  proyecto cambió desde la última copia, se escribe en `<datos de nudl>/backup/<pid>-<inicio>/project.3mf`
  (`%APPDATA%\nudl\backup` en Windows; la carpeta de la app en Android) en otro hilo, y se renombra sobre la
  anterior. Guardar borra el proyecto de la copia; cerrar limpio (sin cambios, No guardar, o Guardar) borra la
  carpeta. Al arrancar, la copia más nueva de una sesión que ya no corre se ofrece: Recuperar (abre una copia de
  ella en lugar de la placa, con cambios, y la vuelve a copiar enseguida, `backup_soon`; la carpeta de la sesión
  caída se borra recién cuando lo recuperado está en la placa, y si no abre se avisa y se vuelve a ofrecer en el
  próximo arranque) o Descartar (la borra). Configuración:
  "Copia de respaldo automática" y "Cada N s" (escritorio y celular).
- Android: copia al pasar a segundo plano (el sondeo de `hasWindowFocus` que ya estaba) y antes de abrir el
  instalador de una actualización.
- Pruebas: `cargo test -p nudl-gui -- backup history` (marcas de cambio, ida y vuelta de la copia con ajustes por
  objeto, rangos, perfil de capas, pintura, modificador, filamentos, giro y escala, dos placas y un objeto fuera);
  `--screenshot <dir> --only backup --open <modelo>` (también `--phone`, `--lang es`): `backup-restore.png`,
  `backup-close.png`, líneas `backup shot:` ok/WRONG (también una copia que no abre, abrir en lugar de la placa con
  cambios, un guardado en curso al cerrar y uno viejo que termina antes que el del aviso).

## Diferencias con Bambu
- Una carpeta por sesión (`backup/<pid>-<inicio>`) en la carpeta de datos de nudl, no la del temporal que nombra
  `last_backup_path`: nudl puede tener varias ventanas abiertas a la vez. Una sesión está viva mientras tiene su
  `lock.txt` abierto (Windows, sin compartir); Bambu lee el pid y compara el nombre del proceso, que confunde un pid
  reusado. En Android corre un solo proceso: toda carpeta ajena es de una sesión muerta.
- La copia es el 3MF de nudl entero (Bambu escribe las mallas aparte a medida que cambian). Lo que ese 3MF no
  guarda va al lado en `backup.json`: los filamentos de cada objeto (#73), las orejas de borde y el perfil de capas
  exacto (el archivo tiene los 6 decimales de Bambu).
- Recuperar trae el giro y la escala aplicados a la malla, como cuando nudl abre cualquier 3MF: la misma geometría
  en el mismo lugar, pero los campos de rotación y escala muestran 0° y 100 %.
- Escape o un clic afuera no contestan "Recuperar el proyecto" (en Bambu, Escape es Cancelar y borra la copia).
- Sin "Recordar mi elección" (`save_project_choise`) en el aviso de cierre: un "No guardar" recordado perdería
  trabajo sin preguntar, y haría falta su opción en Configuración para deshacerlo.
- Bambu no tiene instalador que reinicie la app; antes de los reinicios que hace él (el idioma) pregunta si
  guardar, y eso hace nudl antes de instalar en el escritorio. En Android el instalador reemplaza el proceso sin
  cerrarlo: se copia antes y se ofrece al volver.

## Lo que queda
- Probarlo en un celular real: que Android mate la app (deslizarla de las recientes, falta de memoria) con cambios
  y que al volver ofrezca recuperarla; la copia al pasar a segundo plano.
- Un proyecto abierto de un `.bread` vuelve como proyecto nuevo, sin el vínculo con su archivo: Guardar pide dónde,
  y guardarlo como `.bread` encima del original deja solo los datos de nudl (lo de otros programas queda en el
  original mientras no se lo pise).
- La copia se escribe en un orden que, si nudl se cae entre los dos renombres, junta el `backup.json` nuevo con el
  `project.3mf` anterior: renombrar primero el proyecto, o guardar en `backup.json` cuántos objetos describe y
  descartarlo si no coincide.
- Al recuperar, los datos de `backup.json` (filamentos, orejas, perfil exacto) no están en disco hasta la primera
  copia nueva: si nudl se cae antes, la recuperación siguiente los pierde.
- Un hilo de guardado que entra en pánico no avisa: su número queda "en curso" y todo cierre espera para siempre
  (y un Guardar del aviso queda pendiente). El hilo tiene que contestar siempre, como los de abrir (`guard.rs`).
- Si el `remove_dir_all` del cierre limpio falla a mitad, puede quedar un proyecto que se eligió no guardar y que
  se ofrece al arrancar.
- Casos sin copia nueva: No guardar y después un instalador que no arranca (la copia se borró y no se vuelve a
  escribir hasta otro cambio); borrar todos los objetos (la escena vacía no se copia y queda la copia anterior);
  Android al pasar a segundo plano mientras se abre, acomoda o empaqueta, o con el interruptor apagado (también
  antes de instalar una actualización).
- La copia reescribe el 3MF entero cada 10 s mientras hay cambios: unos 44 MB por vez en un proyecto de 20 Benchys.
  Escribir las mallas aparte, como Bambu, solo cuando cambian.
