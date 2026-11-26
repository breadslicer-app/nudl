---
title: Cámara del A1 por LAN
milestone: M3 · Puente remoto y nudl en Android
labels: [puente, impresora]
depends: [#17]
---
## Contexto
Según la documentación del protocolo, el A1 sirve la cámara por LAN en el puerto 6000 como JPEG sueltos
sobre TLS, autenticando con el código de acceso. Puede requerir activar la vista en vivo LAN en la impresora.

## Qué hacer
Verificarlo en el A1 del usuario, leer el stream en el daemon y reenviarlo por el túnel. Medir FPS y latencia.
