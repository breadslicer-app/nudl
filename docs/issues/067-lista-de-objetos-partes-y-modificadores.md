---
title: "Lista de objetos con partes y modificadores, dividir y unir"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, escena, modelo]
depends: [#60]
---
## Bambu
`GUI/GUI_ObjectList.cpp`: árbol de objetos, partes, modificadores, volúmenes negativos, forzar/bloquear soporte y
rangos de altura (`load_subobject`, `load_generic_subobject` con primitivas, `add_layer_range_after_current`),
ajustes por objeto/parte (`GUI_ObjectSettings.cpp`, `GUI_ObjectLayers.cpp`), filamento y nombre por parte;
`Plater::split_object` / `split_volume` / `merge`.

## nudl hoy
Lista plana con nombre, filamento por objeto y aviso de fuera de la cama. Los volúmenes de un 3MF se dibujan y se
aplican (`slicer.rs`, `crates/model/src/volumes.rs`) pero no se pueden crear, editar ni listar; no hay dividir ni
unir.

## Criterio de aceptación
Agregar un modificador (cubo) con otra densidad de relleno, un negativo y un rango de altura desde la app, guardar,
y que Bambu abra el 3MF y corte igual (oráculo `vol-*`).
