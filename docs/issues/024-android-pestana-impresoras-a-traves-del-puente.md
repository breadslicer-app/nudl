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

## El cliente remoto (#21, ya está)
- Dependencia para Android: `nudl-bridge = { workspace = true, default-features = false, features = ["remote"] }`
  (sin el daemon, sin `nudl-send`; compila para `aarch64-linux-android`). Todo es bloqueante: llamarlo desde un hilo.
- Identidad del celular: `nudl_bridge::remote::DeviceKey::generate()` una vez; guardar `to_hex()` en el almacenamiento
  privado de la app (quien la tiene *es* ese celular) y releerla con `DeviceKey::from_hex`.
- Emparejar: escanear el QR de `nudl bridge pair` (texto `nudl://pair?v=1&...`; registrar ese esquema hace que la
  cámara del sistema abra la app), `Ticket::parse(texto)`, `remote::pair(&key, &ticket, "nombre del celular")` →
  `PairedDaemon` (serde: guardarlo como JSON junto a la clave). El código sirve una vez y 10 min; los errores vienen
  como `ClientError::Refused` con `unauthorized` y un mensaje en inglés (vencido, usado, incorrecto).
- Conectar: `remote::connect(&key, &daemon, "nudl Android")` → `RemoteClient`, el mismo `Client` que el escritorio
  (`printers`, `subscribe` + `next_event`, `print`, `pause/resume/stop`, `control`, `list_files`, `download`,
  `files(.. Print/Delete)`, `camera_start` + `next_frame` + `camera_stop`). `client.transport().relayed()` dice si va
  por el relevo (mostrarlo; la cámara se limita a 2 fps así) y `.rtt()` la latencia. Tras `connect`, pasar el
  `Welcome` de un `hello` a `daemon.update_from(..)` y guardar si cambió el relevo.
- Un dispositivo revocado (`nudl bridge revoke`) ve la conexión cerrada y `connect` le da `unauthorized`: volver a
  la pantalla de emparejar. Reconectar con backoff si se cae la red (no hay reconexión automática dentro del cliente).
- Probar sin celular: `nudl remote pair --local` y `nudl remote --via iroh status|camera|files` hacen lo mismo que la app.

## Criterio de aceptación
Desde fuera de casa: cortar en el celular, enviar, ver la cámara y pausar/cancelar.
