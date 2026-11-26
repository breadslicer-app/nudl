---
title: Probar `nudl send` y `nudl status` en el A1 en Solo LAN
milestone: M0 · Validación en la impresora real (cierra el MVP)
labels: [impresora, envío]
depends: []
---
## Contexto
`crates/send` sube el `.gcode.3mf` por FTPS (puerto 990) y lo arranca por MQTT (8883) con `project_file`.
Solo está probado contra servidores falsos (`crates/send/tests/support`); nunca contra un A1 real.

## Qué hacer
Seguir la guía de `docs/issues/README.md` (sección "Probar nudl send"): descubrir, guardar, `nudl status`,
enviar una pieza chica, seguirla con `nudl status --watch`, y repetir desde el botón "Enviar a la impresora"
de la app.

## Criterio de aceptación
- `nudl status` lee el estado del A1 (IDLE, temperaturas).
- `nudl send` sube, el A1 arranca solo y la salida dice "Printing" o "accepted".
- La pieza sale bien; cualquier diferencia con la misma pieza cortada en Bambu queda anotada.
- Lo que falle se arregla con un test nuevo en `crates/send/tests` que reproduzca lo que respondió el A1.
