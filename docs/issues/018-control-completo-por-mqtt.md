---
title: Control completo por MQTT
milestone: M3 · Puente remoto y nudl en Android
labels: [puente, impresora]
depends: [#17]
---
## Qué hacer
En `crates/send` y el daemon: pausar, reanudar, cancelar (ya existen en `Monitor`), nivel de velocidad, luz,
ventiladores, temperaturas, mover/homing de ejes, cargar/descargar filamento y líneas de G-code
(`gcode_line`, Modo desarrollador). Cada comando con su test contra el servidor MQTT falso.

## Criterio de aceptación
Cada comando probado en el A1 real; HMS y errores mostrados en español.
