---
title: Botón "Limpiar cama": empujar la impresión con el hotend
milestone: M4 · Limpieza de cama y cola de impresión
labels: [limpieza]
depends: [#18]
---
## Contexto
El usuario ya tiene probado en local un G-code que mueve el hotend para empujar la impresión fuera de la cama,
dentro de los márgenes de fuerza del A1 mientras la cama esté fría. **Falta ese G-code**: guardarlo como
rutina en nudl (no está en el repo).

## Qué hacer
- Rutina guardada (G-code del usuario) que el daemon manda con `gcode_line` o como trabajo chico.
- Se habilita solo si la impresora está en FINISH/IDLE, sin trabajo activo, y la cama está por debajo de un
  umbral configurable (lo fija el usuario según sus pruebas); el daemon lo verifica justo antes de mandarla.
- Pasa por `nudl check` antes de enviarse.
- Botón en la app de PC y en Android (a través del puente).

## Criterio de aceptación
En el A1: el botón no se habilita con la cama caliente; con la cama fría la pieza sale de la cama.
