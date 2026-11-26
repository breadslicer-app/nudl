---
title: Túnel remoto cifrado (iroh) y emparejamiento por QR
milestone: M3 · Puente remoto y nudl en Android
labels: [puente, remoto]
depends: []
---
## Qué hacer
- Endpoint `iroh` en el daemon: conexión QUIC directa (atraviesa NAT) cifrada de punta a punta, con relevo
  como respaldo; el relevo nunca puede leer el tráfico.
- Emparejar un celular escaneando un QR que muestra la PC (intercambio de claves públicas); lista de
  celulares emparejados con revocación.
- Empezar con los relevos públicos de iroh.

## Cómo se enchufa al puente (#17, ya está)
- El puente es bloqueante (hilos, sin Tokio) y su núcleo no sabe de transportes: un transporte nuevo es un
  listener que, por cada conexión aceptada, llama `nudl_bridge::session::serve(&bridge, lector, escritor,
  &Peer::Remote { id: <clave del nodo> }, &Auth::Trusted)`. iroh ya autenticó al par (solo claves emparejadas
  pasan), así que no hace falta el token de `bridge.json`.
- iroh es async (Tokio): correr su `Endpoint` en un runtime propio dentro del daemon y pasar las dos mitades de un
  stream bidireccional (`SendStream`/`RecvStream`) como `Read`/`Write` bloqueantes (`tokio_util::io::SyncIoBridge`),
  en un hilo por conexión (`spawn_blocking`). Mismos frames, mismo protocolo versión 1.
- Cliente (Android, #24): `nudl_bridge::Client::new(lector, escritor)` + `hello` sirve igual; falta implementar
  `ReadTimeout` para la mitad de lectura del stream de iroh.
- `Shutdown` ya se niega a pares remotos (`forbidden`). El daemon nunca manda códigos de acceso, y `PrinterInfo` no lleva
  la IP de la impresora.
- El puerto local (`127.0.0.1:47118`) nunca se abre a la LAN: todo lo remoto entra solo por iroh.

## Criterio de aceptación
Desde datos móviles (fuera de la red de casa) un cliente emparejado ve el estado del A1 y manda un trabajo;
uno no emparejado no puede conectarse.
