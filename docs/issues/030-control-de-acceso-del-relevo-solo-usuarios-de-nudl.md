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

## Lo que dejó #21
Cada daemon y cada celular ya tienen una clave iroh propia (el daemon en `%APPDATA%\nudl\bridge-key`, el celular la
guarda la app): un relevo propio puede permitir solo esas claves (lista de ids de endpoint de las cuentas activas).
El tráfico por el relevo es QUIC cifrado de punta a punta: el relevo ve claves y bytes, nunca el contenido.
