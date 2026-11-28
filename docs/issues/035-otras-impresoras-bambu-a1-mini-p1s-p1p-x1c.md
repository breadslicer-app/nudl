---
title: "Otras impresoras Bambu: P1S/P1P, X1C"
milestone: M5 · nudl Remoto (servicio) y lanzamiento
labels: [impresora]
depends: [#2]
---
## Qué hacer
Probar en impresoras reales lo que ya se ofrece: envío, cámara y comandos.

## Hecho
- A1 mini: nudl trae todos los perfiles de sistema de Bambu, así que el A1 mini (todas sus boquillas, con sus procesos y
  filamentos `@BBL A1M`) está en los selectores de escritorio y celular, con su cama de 180×180, sus placas (sin Cool ni
  Engineering) y su G-code de inicio y fin. Elegir o vincular un A1 mini elige su perfil, y no se manda G-code de A1 a un
  A1 mini ni al revés. Oráculo (Benchy, CLI de Bambu): inicio idéntico, mismas capas, gramos -0.2%, tiempo +4.8% (el
  A1 da +4.6%).
- P1P, P1S, X1, X1 Carbon y X1E (boquillas 0.2, 0.4 y 0.6) pasan la paridad con Bambu Studio
  (`scripts/parity_all_machines.py`) y están en los selectores; su timelapse va en el cambio de capa (no son "i3") y su
  ventilador auxiliar (`M106 P2`) sigue a Bambu. `nudl_profile::PRINTERS` tiene sus códigos LAN; el envío usa el mismo
  MQTT/FTPS. La cámara del X1 es RTSP: el puente contesta "sin cámara" en vez de fallar.
- Lo que no pasa (0.8 de P1/X1, H2S, A2L, P2S) y por qué: #43.

## Falta
- Probar el envío a un A1 mini, un P1S/P1P y un X1 reales (carpeta FTP, `project_file`, comandos con sus `fun`).
- Leer la cámara RTSP del X1.
- H2D/H2C (dos boquillas): necesitan que el motor corte para dos extrusores.
