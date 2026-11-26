---
title: Android: abrir modelos desde "Compartir", archivos y MakerWorld
milestone: M3 · Puente remoto y nudl en Android
labels: [android]
depends: []
---
## Hecho
El selector de archivos del sistema (Abrir) y los intents VIEW/SEND/SEND_MULTIPLE para STL/OBJ/3MF (y
`application/octet-stream`) ya están: `NudlActivity.java` copia el modelo a `files/inbox` y la app lo abre.
Probado con un `content://` de MediaStore en el emulador.

## Qué falta
- Probar "Compartir" y "Abrir con" desde un navegador, Drive y un administrador de archivos en un celular real.
- MakerWorld: abrir un modelo desde su web o app (enlace del modelo o descarga del 3MF) directo en nudl.
- Un 3MF con varias placas o perfiles: hoy se abre solo la geometría (como en el escritorio).
