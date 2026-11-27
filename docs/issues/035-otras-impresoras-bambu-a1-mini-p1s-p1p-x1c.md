---
title: Otras impresoras Bambu: P1S/P1P, X1C
milestone: M5 · nudl Remoto (servicio) y lanzamiento
labels: [impresora]
depends: [#2]
---
## Qué hacer
Perfiles, oráculos y prueba real de envío por cada modelo (protocolo LAN, cámara, plantillas de G-code).

## Hecho
- A1 mini: nudl trae todos los perfiles de sistema de Bambu (`profiles/bbl-system.gz`), así que el A1 mini (todas sus
  boquillas, con sus procesos y filamentos `@BBL A1M`) está en los selectores de escritorio y celular, con su cama de
  180×180, sus placas (sin Cool ni Engineering) y su G-code de inicio y fin. Elegir o vincular un A1 mini elige su
  perfil, y no se manda G-code de A1 a un A1 mini ni al revés. Oráculo (Benchy, CLI de Bambu): inicio idéntico, mismas
  capas, gramos -0.2%, tiempo +4.8% (el A1 da +4.6%).

## Falta
- P1S/P1P, X1C, H2…: su movimiento, cámara y AMS difieren y no están manejados. Para sumarlos, agregarlos a
  `nudl_profile::PRINTERS` (los perfiles ya están) y probar envío, cámara y comandos.
- Probar el envío a un A1 mini real.
