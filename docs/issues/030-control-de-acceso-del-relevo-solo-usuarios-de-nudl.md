---
title: Control de acceso del relevo: solo usuarios de nudl Remoto
milestone: M5 · nudl Remoto (servicio) y lanzamiento
labels: [remoto, infra]
depends: [#21, #22]
---
## Contexto
Un relevo propio administra su propio acceso: sin control, cualquiera con iroh puede usarlo.

## Qué hacer
Que el relevo acepte solo claves de dispositivos con suscripción activa (lista permitida o verificación contra el
servidor de cuentas, #31) y que revocar una cuenta corte sus dispositivos. Medir tráfico por cuenta. Un relevo por
región según dónde estén los usuarios (empezar con uno).
