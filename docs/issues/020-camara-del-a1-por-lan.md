---
title: Cámara del A1 por LAN
milestone: M3 · Puente remoto y nudl en Android
labels: [puente, impresora]
depends: []
---
## Contexto
Según la documentación del protocolo, el A1 sirve la cámara por LAN en el puerto 6000 como JPEG sueltos
sobre TLS, autenticando con el código de acceso. Puede requerir activar la vista en vivo LAN en la impresora.

## Qué hacer
Verificarlo en el A1 del usuario, leer el stream en el daemon y reenviarlo por el túnel. Medir FPS y latencia.

## Dónde va (el puente, #17, ya está)
`Request::Camera { printer, op: CameraOp }` (`Start`/`Stop`) es un stub en `crates/bridge/src/protocol.rs`. Cada
JPEG puede ir como frame de datos con el id del pedido `Start` (máximo 4 MB por frame, `frame::MAX_DATA`). Una
conexión a la cámara por impresora en el daemon, repartida a los clientes, como el MQTT.
