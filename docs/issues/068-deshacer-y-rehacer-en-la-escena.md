---
title: "Deshacer y rehacer en la escena"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, escena]
depends: []
---
## Bambu
`GUI/UndoRedo.cpp`, `Plater::undo` / `redo` / `undo_redo_to` y `Plater::TakeSnapshot` en cada operación (mover,
girar, escalar, borrar, duplicar, acomodar, ajustes) con la lista del historial.

## nudl hoy
Solo se deshace el pincel de soporte (`apps/gui/src/paint.rs`, Ctrl+Z/Y), y su historial se borra al agregar o
quitar objetos. Ninguna edición del plato se deshace, en escritorio ni en el celular.

## Criterio de aceptación
Cada operación del plato se deshace y rehace (prueba por operación en `State`); en el celular, un botón.
