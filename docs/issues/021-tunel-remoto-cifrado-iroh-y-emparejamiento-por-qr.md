---
title: Túnel remoto cifrado (iroh) y emparejamiento por QR
milestone: M3 · Puente remoto y nudl en Android
labels: [puente, remoto]
depends: [#17]
---
## Qué hacer
- Endpoint `iroh` en el daemon: conexión QUIC directa (atraviesa NAT) cifrada de punta a punta, con relevo
  como respaldo; el relevo nunca puede leer el tráfico.
- Emparejar un celular escaneando un QR que muestra la PC (intercambio de claves públicas); lista de
  celulares emparejados con revocación.
- Empezar con los relevos públicos de iroh.

## Criterio de aceptación
Desde datos móviles (fuera de la red de casa) un cliente emparejado ve el estado del A1 y manda un trabajo;
uno no emparejado no puede conectarse.
