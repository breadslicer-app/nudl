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
- El link real (capturado del botón en la página de un modelo): `bambustudio://open?file=` y una URL https
  codificada en `makerworld.bblmw.com`, firmada (`at`, `exp` = `at` + 300, `key`, `uid`, `version`) y con
  `name=<archivo>.3mf` al final. Vale 5 minutos desde el clic y se baja con un GET simple, sin cookies ni sesión;
  vencido, el sitio responde 403 y nudl dice que el link venció y que se vuelva a hacer clic. Está como prueba en
  `link.rs` (`key` y `uid` de mentira).
- Ajustes (menú de la barra superior, solo Windows de escritorio): "Abrir los links de MakerWorld en nudl", apagado
  por defecto. Encendido escribe `HKCU\Software\Classes\bambustudio` con la forma de Bambu y el comando
  `"<nudl-gui.exe>" --makerworld-link "%1"` (gana sobre la clave de la máquina solo para este usuario, sin
  administrador; al arrancar, una clave de nudl anterior sin `--makerworld-link` se reescribe); apagado la borra y
  Bambu Studio vuelve a recibir los links. Si otra app (OrcaSlicer, Bambu) tenía su propia clave en HKCU, se guarda
  en `HKCU\Software\nudl\MakerWorldLinks\Saved` y vuelve al apagar. Nunca se toca HKLM ni la clave de Bambu. Debajo
  dice qué app recibe los links (primero la elección de Windows en Aplicaciones predeterminadas,
  `UrlAssociations\bambustudio\UserChoice`, que gana sobre la clave; solo se lee). Si el nudl de la clave ya no
  existe (actualización, reinstalación en otra carpeta), al arrancar la clave pasa a este exe; otra copia de nudl
  que sí existe (portátil, instalación vieja, build de desarrollo) se la queda, y su "apagar" no toca la de otra. Si
  otra app la tomó después, se respeta y la opción queda apagada.
- `nudl-gui "bambustudio://open?file=…"` (y `bambustudioopen://…`): las reglas de Bambu (`apps/gui/src/link.rs`),
  pero los sitios de confianza son nombres de dominio enteros comparados con el host de la URL, no un prefijo ni un
  pedazo del texto: `makerworld.com`, `makerworld.com.cn`, `bblmw.com` y sus subdominios (`makerworld.evil.example`
  o `makerworldfree.com` no pasan). Como en Bambu, cualquier bucket de `amazonaws.com` o `aliyuncs.com` es de
  confianza: quien suba un 3MF a un bucket propio ahí lo baja sin pregunta. Solo http(s). Las redirecciones se
  siguen a mano (hasta 5) y cada una pasa la misma prueba (o es el host que el usuario aceptó), nunca de https a
  http.
- El link tiene que venir solo en la línea de comandos (como Bambu, `input_files.size() == 1`). Windows le pasa al
  programa cualquier `bambustudio:…` (con o sin `//`) con sus comillas tal cual, así que un link con `"` y espacios
  se parte en varios argumentos. Con `--makerworld-link` la línea tiene que ser exactamente `--makerworld-link
  <link>` (una inyección siempre agrega argumentos: se rechaza); y además cualquier argumento que empiece con un
  esquema de URL (`^[A-Za-z][A-Za-z0-9+.-]+:`, no `C:`) tiene que venir solo y nunca es un archivo. Si hay algo
  más, no se abre nada. Las pruebas usan `--link` y `--link-answer`, solo con `--screenshot`.
- La descarga usa el cliente HTTP de la app en un hilo (`link/fetch.rs`: 500 MB como Bambu, tiempos de espera), con
  progreso y Cancelar sobre la vista 3D (también en el celular); Cancelar suelta en el acto, y 60 s sin recibir nada
  la dan por perdida (lo que llegue después se tira). Va a `%LOCALAPPDATA%\nudl\downloads` con el nombre de
  `&name=` (decodificado), `Content-Disposition` (RFC 6266/5987) o la URL, limpio (sin nombres de dispositivo de
  Windows). Un 3MF que declara más de 4 GiB descomprimido no se abre; un `.bread` tampoco (la suma de los `raw_len`
  de sus chunks, leída de los encabezados sin descomprimir; también al abrirlo a mano). Todo lector de ZIP (3MF,
  `.gcode.3mf`, bundles de presets, envío, puente) pasa por `nudl-zip`: cada entrada hasta su límite (16 MiB textos
  y miniaturas, 2 GiB una pieza o el G-code de una placa, 4 GiB en total) y nunca más allá del tamaño que declara
  (una entrada que dice 8 bytes y trae 600 MB se corta en 9); el lector de mallas (`sc-3mf`) cumple la misma regla.
  Después se abre como Archivo > Abrir, en lugar de la placa. Errores en avisos claros (sin conexión, link vencido
  (403), 404, no es un modelo, demasiado grande, redirigido a otro sitio, el sitio dejó de enviar).
- Los perfiles del autor (impresora, filamento, proceso) del 3MF no se cargan nunca (#73).
- Cada link abre una ventana nueva, como un archivo abierto desde el Explorador: nudl no tiene instancia única.
- El desinstalador corre `nudl-gui --makerworld-links off`; si no puede, hace lo mismo a mano (`LinksOffByHand`:
  devuelve la clave guardada y borra el estado de nudl). `scripts/test_installer_links.ps1` lo prueba con un
  instalador de prueba sobre claves propias.

## Qué falta
- Probar el botón real de MakerWorld en un navegador con la opción encendida: un clic fresco (el link vale 5
  minutos); las pruebas usaron un servidor local, el link real capturado y claves de registro de prueba.
- Instancia única (para todo lo que se abre desde afuera: archivos y links), así un segundo link va a la ventana
  abierta como en Bambu.
- Android: el filtro de intents está en #25.

## Criterio de aceptación
Con la opción encendida, "Abrir en Bambu Studio" en MakerWorld abre el modelo en nudl igual que abrir el 3MF
descargado a mano; apagada (o desinstalado nudl), lo abre Bambu Studio.
