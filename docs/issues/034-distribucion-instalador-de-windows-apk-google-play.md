---
title: Distribución: instalador de Windows, APK/Google Play y actualizaciones
milestone: M5 · nudl Remoto (servicio) y lanzamiento
labels: [lanzamiento, distribución]
depends: []
---
## Qué hacer
- Instalador de Windows de la app y el daemon, idealmente firmado. El daemon ya es `nudl-bridge.exe` (sin
  consola) y `nudl bridge install` lo registra al iniciar sesión (clave `HKCU\...\Run`, `crates/bridge/src/autostart.rs`):
  el instalador puede hacer lo mismo.
- Android: APK firmado para la beta; después Google Play (cuenta de desarrollador). Hoy
  `scripts/build_android.sh` firma con una clave de depuración: falta una clave de release (guardada fuera del repo)
  y, para Play, un App Bundle (`.aab`) y `targetSdkVersion` al día.
- Actualizaciones automáticas, con aviso, en las dos plataformas.
