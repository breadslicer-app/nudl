---
title: Distribución: instalador firmado y Google Play
milestone: M5 · nudl Remoto (servicio) y lanzamiento
labels: [lanzamiento, distribución]
depends: []
---
Hecho: el instalador de Windows (`packaging/windows/nudl.iss`, con el puente al iniciar sesión), el APK firmado con
la clave de release (`scripts/build_android.sh --release`), `scripts/release.sh` y el actualizador en las dos
plataformas (`apps/gui/src/update.rs`). La primera versión publicada es #40.

## Qué hacer
- Firmar el instalador y los .exe (Authenticode): sin firma, SmartScreen avisa al abrirlo.
- Google Play (cuenta de desarrollador): un App Bundle (`.aab`) y `targetSdkVersion` al día. Play firma con su
  propia clave: subir la de release como clave de carga, o quien venga del APK tendrá que reinstalar.
