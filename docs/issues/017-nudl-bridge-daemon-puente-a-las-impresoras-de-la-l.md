---
title: `nudl bridge`: daemon puente a las impresoras de la LAN
milestone: M3 · Puente remoto y nudl en Android
labels: [puente]
depends: [#1]
---
## Qué hacer
Un daemon en la PC que:
- se conecta por MQTT a cada impresora guardada (`%APPDATA%\nudl\printers.json`) y mantiene su estado en vivo;
- expone una API única para estado, control, archivos, cámara y envío (#18, #19, #20), usada luego por el
  túnel (#21) y la app Android (#23);
- arranca con Windows (bandeja o servicio) y reconecta solo;
- el código de acceso de las impresoras nunca sale de la PC.

## Criterio de aceptación
Con el A1 en Solo LAN, un cliente de prueba en la PC ve el estado en vivo y envía un trabajo a través del daemon.
