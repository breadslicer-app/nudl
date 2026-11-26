---
title: Control completo por MQTT
milestone: M3 · Puente remoto y nudl en Android
labels: [puente, impresora]
depends: []
---
## Qué hacer
En `crates/send` y el daemon: pausar, reanudar, cancelar (ya existen en `Monitor` y en el puente), nivel de
velocidad, luz, ventiladores, temperaturas, mover/homing de ejes, cargar/descargar filamento y líneas de G-code
(`gcode_line`, Modo desarrollador). Cada comando con su test contra el servidor MQTT falso.

## Dónde va (el puente, #17, ya está)
- Protocolo: `Request::Control { printer, command: ControlCommand }` en `crates/bridge/src/protocol.rs` ya existe
  como stub (`Speed`, `Light`, `GcodeLine`) y responde `not_implemented`; agregar variantes es compatible con la
  versión 1 del protocolo (los clientes viejos no las mandan).
- Daemon: `link::Command` y su `match` en `link.rs` (hoy `Pause`/`Resume`/`Stop`); cada comando sale por la única
  conexión MQTT del puente (`Monitor`), que necesita un método para publicar un JSON cualquiera.
- El servidor MQTT falso (`crates/send/tests/support`) ya puede mandar deltas (`Control::push`) para simular las
  respuestas de la impresora.

## Criterio de aceptación
Cada comando probado en el A1 real; HMS y errores mostrados en español.
