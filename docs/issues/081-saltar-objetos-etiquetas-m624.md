---
title: "Saltar objetos en la impresora: etiquetas M624/M625 en el G-code"
milestone: M1 · Paridad con Bambu Studio
labels: [gcode, paridad, placas]
depends: []
---
## Bambu
Con más de un objeto en la placa, Bambu Studio etiqueta cada tramo de cada objeto en el G-code (`GCode.cpp`,
`m_enable_label_object`): `; start printing object, unique label id: 101`, `M624 <base64>` (la máscara de 64 bits
de los objetos, en little endian) … `M625`, la lista `; model label id: 101,102` en la cabecera y
`; object ids of layer N start/end` alrededor del timelapse. `slice_info.config` dice `label_object_enabled = true`.
La impresora usa eso, la lista `<object identify_id>` y `pick_<n>.png` para dejar de imprimir un objeto a mitad de
la impresión.

## nudl hoy
El paquete ya lista cada objeto como Bambu (`<object identify_id>` en `slice_info.config`, `<model_instance>` en
`model_settings.config`, `pick_<n>.png` con el color de cada id, `top_<n>.png`; comparado con el oráculo de 3 placas
de su CLI), pero el G-code no tiene etiquetas: el motor no dice de qué objeto es cada trayectoria
(`WriterOptions::objects` solo etiqueta una placa de un objeto, para Klipper), así que `label_object_enabled` queda
en `false` y la impresora no ofrece saltar.

## Qué hace falta
- Que cada trayectoria de `LayerToolpaths` sepa su objeto (el motor ya trabaja por objeto en `slice_plate`).
- El orden de Bambu dentro de la capa (objeto por objeto) y sus bloques `M624`/`M625`; un test contra el oráculo de
  3 placas (`cube_a` y `cube_b` en la placa 1: 400 líneas `M624`).
- `nudl check`: que los ids del G-code coincidan con los de `slice_info.config`.
- Las md5 fijadas cambian solo para placas de varios objetos (las de un objeto no llevan etiquetas en Bambu).
