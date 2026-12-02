---
title: "Ajustes de placa: tipo de cama, secuencia, orden de filamentos, nombre"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, placas]
depends: [#46, #47, #62]
---
## Bambu
`GUI/PartPlate.cpp` y `GUI/PlateSettingsDialog.cpp`: por placa el tipo de cama (`curr_bed_type`), la secuencia de
impresión (por capa / por objeto), el orden de filamentos de la primera capa y de las demás, vaso espiral, nombre y
bloqueo (el acomodar no la toca); se guardan en `Metadata/plate_N.json`.

## nudl hoy
Un solo tipo de cama global (combo "Placa"). Nada por placa; los `<plate>` de un 3MF se guardan sin aplicar. Los
ajustes por objeto sí se aplican (#60): lo de placa iría por encima de la configuración base, debajo de la de cada
objeto (`plate_job.rs` `slice_grouped`).

## Criterio de aceptación
Dos placas con camas y secuencias distintas se cortan como en Bambu (oráculo de cada placa) y se guardan y abren en
Bambu con los mismos ajustes.
