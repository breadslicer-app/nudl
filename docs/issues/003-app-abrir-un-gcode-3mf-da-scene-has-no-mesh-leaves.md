---
title: App: abrir un `.gcode.3mf` da "scene has no mesh leaves"
milestone: M0 · Validación en la impresora real (cierra el MVP)
labels: [app]
depends: []
---
## Contexto
Abrir un `.gcode.3mf` en la app muestra un error crudo en inglés.

## Qué hacer
Mínimo: un mensaje claro en español ("Es un archivo ya cortado: …"). Mejor: abrirlo en la vista de
recorridos (visor de G-code) y permitir enviarlo a la impresora sin re-cortar.

## Criterio de aceptación
Abrir `1-benchy.gcode.3mf` muestra sus recorridos o un mensaje claro, nunca el error crudo.
