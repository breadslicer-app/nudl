---
title: "App y CLI: la misma malla al abrir (G-code idéntico)"
milestone: M1 · Paridad con Bambu Studio
labels: [app, modelo]
depends: []
---
## Contexto
La app pone cada objeto en la cama desde su malla centrada y su `Placement` (`Object::world_mesh`); `nudl slice`
corre todo el archivo de una vez (`load_on_bed_volumes`). Los dos redondean los vértices en f32 de forma distinta
(~1 µm), y el G-code difiere en detalles: Benchy da 41 mil líneas distintas, el proyecto "shark" el mismo peso
(21,83 g) pero +3% de retracciones. Con medidas en milímetros enteros (`three-cubes.3mf`, los `vol-*` de
`scripts/make_volume_models.py`) ya es idéntico byte a byte, modificadores incluidos.

## Qué hacer
Que un plato recién abierto, sin mover, dé en la app exactamente los vértices del CLI (o que el CLI use el camino de
objetos de la app sin cambiar los md5 de los oráculos), y medirlo con `nudl-gui --open <modelo> --export a.gcode.3mf`
contra `nudl slice <modelo> --end-lift 15` con los mismos perfiles.

## Criterio de aceptación
Benchy y el proyecto shark dan el mismo `plate_1.gcode` en la app y en `nudl slice`.
