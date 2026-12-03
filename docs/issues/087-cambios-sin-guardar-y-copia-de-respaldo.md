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

## Qué hacer
- Seguir si el proyecto tiene cambios como Bambu (paso de la pila de deshacer guardado + cambios de ajustes), y
  que lo marque cada edición: agregar, borrar, mover, rotar, escalar, ajustes, ajustes por objeto, perfil de altura
  de capa, pintado.
- Preguntar al cerrar la ventana y antes de instalar una actualización: Guardar / No guardar / Cancelar.
- Copia de respaldo en la carpeta de datos de nudl, en el formato de proyecto de nudl, y ofrecer recuperarla al
  arrancar tras un cierre que no fue limpio. Interruptor e intervalo en Configuración (engranaje).
- Android: copia también al pasar a segundo plano.

## Criterio de aceptación
- Cerrar con cambios pregunta; Cancelar deja la ventana; No guardar cierra y borra la copia; Guardar guarda y
  cierra (sin archivo todavía: pide dónde, y cancelar ese diálogo no cierra).
- Escena vacía, o guardada y sin cambios desde entonces: cierra sin preguntar.
- Matar el proceso con cambios y volver a abrir ofrece restaurar, y lo restaurado es la escena de antes (objetos,
  posiciones, ajustes por objeto, perfil de capas, placas, pintado).
- Tests de marcas de cambio y de ida y vuelta de la copia; capturas del aviso de cierre y del de restaurar en
  escritorio y celular, en inglés y castellano.
