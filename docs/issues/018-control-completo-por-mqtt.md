---
title: Control completo por MQTT: probarlo en el A1 real
milestone: M3 · Puente remoto y nudl en Android
labels: [puente, impresora]
depends: []
---
## Qué queda
El control ya está en el puente (`Request::Control`, `nudl remote control ...`, por la única conexión MQTT del
daemon) y probado contra el servidor MQTT falso: velocidad, luz, ventiladores, temperaturas, homing, mover ejes,
cargar/descargar filamento y G-code. Con los payloads de Bambu Studio: comandos MQTT solo si los bits `fun` del A1 los
ofrecen (32 homing, 38 ejes, 39 cama), si no `gcode_line`. Nunca se probó en el A1 real (moverlo o calentarlo no se
hace sin el usuario).

## Probar a mano (con la impresora vacía y a la vista; `nudl bridge` corriendo)
1. `nudl remote control light off`, luego `light on`.
2. `nudl remote control speed 2` (en una impresión: el nivel cambia en la pantalla).
3. `nudl remote control fan part 50`, luego `fan part 0`.
4. `nudl remote control nozzle 50`, mirar que suba, luego `nozzle 0`. Igual `bed 40` / `bed 0`.
5. `nudl remote control home` (hace homing completo).
6. `nudl remote control move x 10`, `move x -10`, `move y 10` (la cama va hacia adelante, como en Bambu Studio),
   `move z 1` (el cabezal sube 1 mm).
7. Con filamento en el carrete externo y la boquilla caliente: `nudl remote control unload`, luego
   `nudl remote control load --temp 220`.
8. `nudl remote control gcode "M400"` (no hace nada visible; sirve para ver que no da error).
9. Mirar en `nudl remote status` / el log (`%APPDATA%\nudl\bridge.log`) que no haya HMS nuevos.

Anotar cualquier comando que el A1 ignore: puede pedir el protocolo nuevo (`fun`) en lugar del G-code.

## Criterio de aceptación
Cada comando probado en el A1 real; HMS y errores mostrados en español (en la app, #24).
