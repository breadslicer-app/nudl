---
title: Abrir en nudl el botón "Abrir en Bambu Studio" de MakerWorld
milestone: M6 · La app a la par de Bambu Studio
labels: [app, windows]
depends: []
---
## Bambu
El botón de MakerWorld abre `bambustudio://open?file=<URL del 3MF codificada>` en Windows (registrado por su
instalador para toda la máquina: `HKLM\Software\Classes\bambustudio`, `shell\open\command` =
`"…\bambu-studio.exe" "%1"`) y `bambustudioopen://<URL>` en macOS. `GUI_App.cpp` decodifica el link, toma lo que
sigue a `file=`, pregunta "This file is not from a trusted site, do you want to open it anyway?" si el sitio no es
`makerworld…`, `public-cdn.bblmw.com`, `amazonaws.com` ni `aliyuncs.com`, limpia la URL
(`sanitize_download_url`) y `Plater::import_model_id` baja el 3MF (nombre en `&name=`, hasta 500 MB) y lo abre.

## nudl hoy
- Ajustes (menú de la barra superior, solo Windows de escritorio): "Abrir los links de MakerWorld en nudl", apagado
  por defecto. Encendido escribe `HKCU\Software\Classes\bambustudio` con la misma forma de Bambu apuntando a
  `nudl-gui.exe` (gana sobre la clave de la máquina solo para este usuario, sin administrador); apagado la borra y
  Bambu Studio vuelve a recibir los links. Si otra app (OrcaSlicer, Bambu) tenía su propia clave en HKCU, se guarda
  en `HKCU\Software\nudl\MakerWorldLinks\Saved` y vuelve al apagar. Nunca se toca HKLM ni la clave de Bambu. Debajo
  dice qué app recibe los links. Si nudl cambió de carpeta (actualización, reinstalación), al arrancar la clave
  vuelve a apuntar a este exe; si otra app la tomó después, se respeta y la opción queda apagada.
- `nudl-gui "bambustudio://open?file=…"` (y `bambustudioopen://…`): las reglas de Bambu (`apps/gui/src/link.rs`),
  pero los sitios de confianza son nombres de dominio enteros comparados con el host de la URL, no un prefijo ni un
  pedazo del texto: `makerworld.com`, `makerworld.com.cn`, `bblmw.com` y sus subdominios (`makerworld.evil.example`
  o `makerworldfree.com` no pasan). Como en Bambu, cualquier bucket de `amazonaws.com` o `aliyuncs.com` es de
  confianza: quien suba un 3MF a un bucket propio ahí lo baja sin pregunta. Solo http(s). La descarga
  usa el cliente HTTP de la app en un hilo (`link/fetch.rs`: 500 MB como Bambu, tiempos de espera), con progreso y
  Cancelar sobre la vista 3D, en `%LOCALAPPDATA%\nudl\downloads` con el nombre de `&name=`, `Content-Disposition` o
  la URL (limpio); después se abre como Archivo > Abrir, en lugar de la placa. Errores en avisos claros (sin
  conexión, 403, 404, no es un modelo, demasiado grande).
- Los perfiles del autor (impresora, filamento, proceso) del 3MF no se cargan nunca (#73).
- Cada link abre una ventana nueva, como un archivo abierto desde el Explorador: nudl no tiene instancia única.
- El desinstalador corre `nudl-gui --makerworld-links off` (y borra la clave si todavía apunta a su carpeta).

## Qué falta
- Probar el botón real de MakerWorld en un navegador con la opción encendida (las pruebas usaron un servidor local
  y claves de registro de prueba).
- Instancia única (para todo lo que se abre desde afuera: archivos y links), así un segundo link va a la ventana
  abierta como en Bambu.
- Las descargas de MakerWorld piden la sesión del usuario en el navegador; si el link llega sin firma válida el
  sitio responde 403 y nudl lo dice.
- Android: el filtro de intents está en #25.

## Criterio de aceptación
Con la opción encendida, "Abrir en Bambu Studio" en MakerWorld abre el modelo en nudl igual que abrir el 3MF
descargado a mano; apagada (o desinstalado nudl), lo abre Bambu Studio.
