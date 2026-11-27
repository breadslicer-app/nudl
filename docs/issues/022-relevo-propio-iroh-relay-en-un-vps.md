---
title: Relevo propio (iroh-relay en un VPS)
milestone: M3 · Puente remoto y nudl en Android
labels: [remoto, infra]
depends: [#21]
---
## Qué hacer
Desplegar `iroh-relay` (de iroh 1.5, la versión del puente) en un VPS chico (Lightsail/Hetzner, ~USD 4–5/mes) con su
dominio y TLS, y hacer que daemon y app lo usen en lugar de los relevos públicos. Opcional: solo si los públicos
fallan o se quiere independencia.

## Cómo se enchufa (#21, ya está)
- El puente usa un solo relevo, fijo, y no usa descubrimiento: el ticket del QR lleva su URL y el celular la guarda.
  Hoy es `remote::DEFAULT_RELAY` (`https://use1-1.relay.n0.iroh.link./`, el de n0 en EE. UU. este; n0 no tiene
  relevo en Sudamérica).
- Cambiarlo: `nudl bridge relay https://relay.ejemplo.com` (queda en `%APPDATA%\nudl\bridge-settings.json`) o
  `--relay URL` al arrancar; reiniciar el puente. Los celulares emparejados se enteran en el `Welcome` de cada
  conexión (`relay`), pero solo si todavía llegan: cambiar de relevo con el viejo apagado obliga a emparejar de nuevo.
  Para mudarse sin eso: arrancar el nuevo, conectar los celulares una vez (guardan el relevo nuevo), apagar el viejo.
- Medir: el relevo público limita tráfico; la cámara por relevo ya va a 2 fps como máximo (`RELAY_MAX_FPS`).
