---
title: nudl en Android (Slint + motor nativo)
milestone: M3 · Puente remoto y nudl en Android
labels: [android]
depends: []
---
## Qué hacer
Compilar la app (Slint + wgpu) y el motor para Android (`cargo-apk`/`xbuild`, arm64), con una interfaz
táctil basada en el modo Lite: abrir modelo, perfil, ajustes rápidos, vista previa y exportar.
Medir el tiempo de corte del Benchy en el celular.

## Criterio de aceptación
APK instalable que corta un Benchy en el celular y muestra los recorridos.
