---
title: Cumplir la AGPL: código público y avisos
milestone: M5 · nudl Remoto (servicio) y lanzamiento
labels: [lanzamiento, licencia]
depends: []
---
## Qué hacer
- Publicar el código (repo público) antes de distribuir la app o el daemon.
- En la app: "Acerca de" con licencia, enlace al código y avisos de terceros (`NOTICE`, crates de `libs/`, Bambu Studio).
- Revisar las licencias de todas las dependencias (`cargo deny` o similar).
