---
title: "Abrir un .gcode.3mf grande cierra la app (buffer de recorridos > 256 MB)"
milestone: M1 · Paridad con Bambu Studio
labels: [app, android]
depends: []
---
## Contexto
Un `.gcode.3mf` abierto tal cual (`sliced_loaded` en `apps/gui/src/app.rs`) arma la malla de recorridos de todas las
capas con `geometry::toolpath_mesh(&file.print, None, None)` y la sube en un solo buffer (`render.rs`, etiqueta
`toolpaths`). Con una cama llena (20 Benchys, ~500 mil recorridos) ese buffer pesa ~297 MB, más que el máximo de wgpu
(268 435 456 bytes), y la app entra en pánico: `Device::create_buffer ... greater than the maximum buffer size`. Se ve
con `nudl-gui --phone --open 3DBenchy.stl --screenshot <dir>` en el paso que reabre el plato lleno como archivo cortado.
En el celular el límite puede ser menor.

## Qué hacer
Partir la malla de recorridos en varios buffers (por tramos de capas) o achicar los vértices, y nunca pedir un buffer
más grande que `device.limits().max_buffer_size`.

## Criterio de aceptación
El flujo de capturas del celular con Benchy termina sin pánico y muestra el plato lleno en Recorridos.
