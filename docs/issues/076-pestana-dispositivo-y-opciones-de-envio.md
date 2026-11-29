---
title: "Pestaña Dispositivo en el escritorio y opciones de envío (AMS)"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, impresora]
depends: [#18]
---
## Bambu
`GUI/Monitor.cpp` / `StatusPanel.cpp`: estado, cámara, temperaturas, controles, HMS (`HMSPanel.cpp`), AMS
(`AMSSetting.cpp`), historial y archivos (`MediaFilePanel.cpp`). `SelectMachine.cpp` + `AmsMappingPopup.cpp`: al
enviar, elegir la placa, usar AMS sí/no y mapear cada filamento a una bandeja.

## nudl hoy
Escritorio: diálogo de impresoras con una línea de estado y las casillas de nivelado, vibración, flujo y timelapse.
El celular (pestaña Impresoras) ya tiene estado, HMS, pausa/parar, velocidad, luz, cámara y archivos de la SD.
Nadie tiene vista del AMS ni mapeo: con varios filamentos se manda el mapeo identidad
(`crates/send/src/job.rs`); con uno, no se puede elegir bandeja ni apagar el AMS.

## Criterio de aceptación
El escritorio muestra lo mismo que la pestaña del celular (con el puente de prueba `standin_bridge`); el mapeo
elegido llega en el comando de impresión como en Bambu (prueba contra el servidor MQTT falso).
