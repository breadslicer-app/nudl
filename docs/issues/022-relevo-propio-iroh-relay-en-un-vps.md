---
title: Relevo propio (iroh-relay en un VPS)
milestone: M3 · Puente remoto y nudl en Android
labels: [remoto, infra]
depends: [#21]
---
## Qué hacer
Desplegar `iroh-relay` en un VPS chico (Lightsail/Hetzner, ~USD 4–5/mes) con su dominio y TLS, y hacer que
daemon y app lo usen en lugar de los relevos públicos. Opcional: solo si los públicos fallan o se quiere
independencia.
