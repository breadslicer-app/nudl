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
Un solo tipo de cama global (combo "Placa"). Nada por placa (varias placas las hace otro trabajo en curso).

## Criterio de aceptación
Dos placas con camas y secuencias distintas se cortan como en Bambu (oráculo de cada placa) y se guardan y abren en
Bambu con los mismos ajustes.
