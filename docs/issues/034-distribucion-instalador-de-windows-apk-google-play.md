---
title: Distribución: instalador de Windows, APK/Google Play y actualizaciones
milestone: M5 · nudl Remoto (servicio) y lanzamiento
labels: [lanzamiento, distribución]
depends: [#23]
---
## Qué hacer
- Instalador de Windows de la app y el daemon, idealmente firmado. El daemon ya es `nudl-bridge.exe` (sin
  consola) y `nudl bridge install` lo registra al iniciar sesión (clave `HKCU\...\Run`, `crates/bridge/src/autostart.rs`):
  el instalador puede hacer lo mismo.
- Android: APK firmado para la beta; después Google Play (cuenta de desarrollador).
- Actualizaciones automáticas, con aviso, en las dos plataformas.
