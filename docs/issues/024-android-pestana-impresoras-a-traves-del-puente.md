---
title: Android: pestaña Impresoras a través del puente
milestone: M3 · Puente remoto y nudl en Android
labels: [android, remoto]
depends: [#21]
---
## Qué hacer
La app Android ve las impresoras del daemon como si fueran locales: enviar lo cortado en el celular, estado
en vivo, cámara (#20), control (#18) y archivos (#19).

## Dónde va
- La pestaña ya existe: "Impresoras" (`phone-tab == 2`) en el árbol `if root.phone` de `apps/gui/ui/main.slint`,
  hoy con un texto de "pronto". El paquete cortado sale de `App::current_package` (`apps/gui/src/app.rs`).
- En el escritorio `apps/gui/src/printer.rs` ya habla con el daemon local (`nudl_bridge::LocalClient`). En Android
  `printer` es `apps/gui/src/printer_off.rs` (sin `nudl-send` ni `nudl-bridge`, `AVAILABLE = false`): el cliente
  remoto del puente reemplaza eso, y tiene que compilar para `aarch64-linux-android` y `x86_64-linux-android`
  (`scripts/build_android.sh`; C/C++ va con el clang del NDK, sin initial-exec TLS).
- El manifiesto (`apps/gui/android/AndroidManifest.xml`) no pide `INTERNET` todavía: agregarlo.

## Criterio de aceptación
Desde fuera de casa: cortar en el celular, enviar, ver la cámara y pausar/cancelar.
