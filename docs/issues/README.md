# Plan de nudl

Un archivo por issue (`NNN-*.md`, con título, milestone, etiquetas y dependencias en el encabezado). Para pasarlos a
GitHub cuando el repo tenga un remoto: `python -I scripts/issues_to_github.py --repo OWNER/REPO` (sin `--yes` solo
muestra lo que haría). Al cerrar un issue, borrá su archivo en el mismo commit.

## M0 · Validación en la impresora real (cierra el MVP)

- [#2](002-impresiones-fisicas-de-validacion.md) Impresiones físicas de validación

## M1 · Paridad con Bambu Studio

- [#4](004-arbol-organico-cuerpo-20-30-vs-bambu.md) Árbol orgánico: lo que queda vs Bambu (segunda ronda del port, placa de 20 Benchys)
- [#5](005-interfaz-de-soporte-corta-sobre-voladizos-pintados.md) Interfaz de soporte corta sobre voladizos pintados largos y finos
- [#6](006-hybrid-portar-connect-base-support.md) Hybrid: portar `connect_base_support`
- [#9](009-rellenos-que-faltan-crosshatch-adaptive-support-cu.md) Rellenos que faltan: crosshatch, adaptive/support cubic, 3D honeycomb, espirales
- [#10](010-soportes-balsa-planchado-del-soporte-y-bases-light.md) Soportes: balsa, planchado del soporte y base honeycomb
- [#11](011-pintado-de-color-ams-y-de-costura.md) Pintado de color (AMS) y de costura
- [#13](013-pincel-plano-de-corte-pincel-por-altura-y-herramie.md) Pincel: plano de corte, pincel por altura y herramienta de huecos
- [#41](041-app-y-cli-la-misma-malla-al-abrir.md) App y CLI: la misma malla al abrir (G-code idéntico)
- [#43](043-impresoras-que-no-pasan-la-paridad.md) Impresoras que todavía no pasan la paridad con Bambu Studio
- [#46](046-vaso-espiral.md) Vaso espiral (`spiral_mode`) (depende de #45)
- [#47](047-impresion-por-objeto.md) Impresión por objeto (`print_sequence = by object`) con chequeo de choques (depende de #45)
- [#48](048-pausa-cambio-de-color-y-gcode-en-una-capa.md) Pausa, cambio de color y G-code propio en una capa
- [#49](049-costura-bufanda.md) Costura bufanda (scarf seam)
- [#50](050-paredes-opciones-que-faltan.md) Paredes: opciones de `PerimeterGenerator` que faltan
- [#51](051-compensacion-dimensional-agujeros-y-contracci.md) Compensación dimensional: agujeros, contornos, círculos y contracción
- [#52](052-relleno-zonas-bloqueadas-crosszag-lockedzag.md) Relleno: zonas bloqueadas, crosszag/lockedzag y opciones de `Fill.cpp` (depende de #9)
- [#53](053-ventilador-enfriamiento-y-flujo.md) Ventilador, enfriamiento y flujo: opciones que faltan
- [#54](054-evitar-cruzar-paredes.md) Evitar cruzar paredes en los viajes (`reduce_crossing_wall`)
- [#55](055-gcode-de-otras-marcas.md) G-code de otras marcas: antes de capa, avance de presión, E absoluto, post-proceso (depende de #43)
- [#56](056-orejas-de-borde-y-escudo.md) Orejas de borde (automáticas y pintadas) y escudo contra corrientes (depende de #45)
- [#57](057-soporte-snug-filamento-de-soporte-y-opciones.md) Soporte: estilo snug, filamento de soporte y opciones sueltas
- [#58](058-fuzzy-skin-ruidos-modos-y-pincel.md) Fuzzy skin: tipos de ruido, modos y pincel
- [#59](059-altura-de-capa-variable.md) Altura de capa variable: lo que queda (.bread, textura de alturas, avisos)
- [#60](060-ajustes-por-objeto-que-no-son-de-region.md) Ajustes por objeto: lo que falta (velocidades del escritor, orden en la capa, archivos reales)
- [#61](061-torre-de-purga-como-la-de-bambu.md) Torre de purga como la de Bambu (costillas, chaflán, saltos)
- [#62](062-multimaterial-purga-en-objetos-y-filamento-p.md) Multi-material: purgar en relleno u objetos, filamento por función e interlocking (depende de #11, #61)
- [#63](063-timelapse-suave.md) Timelapse suave (`timelapse_type = 1`) (depende de #61)
- [#64](064-menu-de-calibracion.md) Menú Calibración: flujo, avance de presión, temperatura, retracción, VFA (depende de #48)
- [#81](081-saltar-objetos-etiquetas-m624.md) Saltar objetos en la impresora: etiquetas `M624`/`M625` en el G-code
- [#86](086-voladizos-sin-detectar-en-figuras.md) Voladizos sin detectar en figuras: 63–74% menos soporte que Bambu

## M2 · Rellenos propios de nudl

- [#14](014-relleno-zonal-rampa-de-densidad-modo-liviano.md) Relleno zonal: rampa de densidad (modo "liviano")
- [#15](015-lightning-pre-techo-zonal-soporte-solo-donde-hace.md) Lightning + pre-techo zonal ("soporte solo donde hace falta")
- [#16](016-zonal-tiras-t-1-angostas-con-vanos-de-3-4-mm.md) Zonal: tiras T-1 angostas con vanos de 3–4 mm

## M3 · Puente remoto y nudl en Android

- [#18](018-control-completo-por-mqtt.md) Control completo por MQTT: probarlo en el A1 real
- [#22](022-relevo-propio-iroh-relay-en-un-vps.md) Relevo propio (iroh-relay en un VPS)
- [#25](025-android-abrir-modelos-desde-compartir-archivos-y-m.md) Android: abrir modelos desde "Compartir", archivos y MakerWorld
- [#26](026-notificaciones-en-el-celular.md) Notificaciones en el celular
- [#79](079-celular-lo-que-hace-el-escritorio.md) Celular: lo que el escritorio hace y el celular no

## M4 · Limpieza de cama y cola de impresión

- [#27](027-boton-limpiar-cama-empujar-la-impresion-con-el-hot.md) Botón "Limpiar cama": empujar la impresión con el hotend (depende de #18)
- [#28](028-cola-de-impresion-con-limpieza-automatica.md) Cola de impresión con limpieza automática (depende de #27)

## M5 · nudl Remoto (servicio) y lanzamiento

- [#30](030-control-de-acceso-del-relevo-solo-usuarios-de-nudl.md) Control de acceso del relevo: solo usuarios de nudl Remoto (depende de #22)
- [#31](031-cuentas-y-cobro-de-nudl-remoto.md) Cuentas y cobro de nudl Remoto (depende de #30)
- [#32](032-cumplir-la-agpl-codigo-publico-y-avisos.md) Cumplir la AGPL: código público y avisos
- [#33](033-terminos-privacidad-y-descargo-de-responsabilidad.md) Términos, privacidad y descargo de responsabilidad
- [#34](034-distribucion-instalador-de-windows-apk-google-play.md) Distribución: instalador firmado y Google Play
- [#35](035-otras-impresoras-bambu-a1-mini-p1s-p1p-x1c.md) Otras impresoras Bambu: P1S/P1P, X1C (depende de #2; A1 mini, P1 y X1 ya se ofrecen: falta probarlos)
- [#36](036-beta-cerrada-con-5-10-usuarios.md) Beta cerrada con 5–10 usuarios (depende de #27, #30)
- [#37](037-sitio-web-y-guia-de-uso.md) Sitio web y guía de uso (depende de #32)
- [#40](040-publicar-la-primera-version.md) Publicar la primera versión (instalador de Windows y APK) y estrenar el actualizador

## M6 · La app a la par de Bambu Studio

- [#66](066-herramienta-de-corte.md) Herramienta de corte (plano, conectores, a partes) (depende de #44)
- [#67](067-lista-de-objetos-partes-y-modificadores.md) Lista de objetos con partes y modificadores, dividir y unir (depende de #60)
- [#69](069-texto-y-svg.md) Texto en relieve y SVG (depende de #67)
- [#70](070-medir-y-ensamblar.md) Medir y vista de ensamblaje
- [#71](071-simplificar-y-booleanas.md) Simplificar malla y operaciones booleanas (depende de #44)
- [#72](072-vista-previa-leyenda-esquemas-y-estadisticas.md) Vista previa: leyenda, esquemas de color, estadísticas y G-code suelto
- [#73](073-proyecto-3mf-completo-y-exportar-stl.md) Proyecto 3MF completo (perfiles y filamentos) y exportar STL/OBJ
- [#74](074-ajustes-de-placa.md) Ajustes de placa: tipo de cama, secuencia, orden de filamentos, nombre (depende de #46, #47, #62)
- [#75](075-opciones-de-acomodar.md) Opciones de acomodar (distancia, rotación, alinear a Y)
- [#76](076-pestana-dispositivo-y-opciones-de-envio.md) Pestaña Dispositivo en el escritorio y opciones de envío (AMS) (depende de #18)
- [#77](077-importar-step-amf-colores-de-obj-y-svg.md) Importar STEP, AMF, colores de OBJ y SVG (depende de #69)
- [#78](078-ajustes-descripciones-y-presets-propios.md) Ajustes: nombres y descripciones, comparar y guardar presets
- [#80](080-granja-camas-con-impresora-y-perfil.md) Modo Granja: cada cama con su impresora y su perfil, solo escritorio (depende de #74, #76, #28)
- [#82](082-abrir-links-de-makerworld.md) Abrir en nudl el botón "Abrir en Bambu Studio" de MakerWorld
- [#83](083-bread-lo-que-falta-al-guardar.md) `.bread`: lo que falta al guardar (volúmenes negativos, soportes de Breadslicer al mover, pintura en ahuecados) (depende de #71)
- [#84](084-vista-desde-abajo-de-la-cama.md) Vista desde abajo de la cama: probarla en un celular real
- [#85](085-recorridos-de-todas-las-placas.md) Recorridos de todas las placas a la vez: probarlo en un celular real, `.gcode.3mf` de varias placas
- [#87](087-cambios-sin-guardar-y-copia-de-respaldo.md) Cambios sin guardar: preguntar al cerrar y copia de respaldo para recuperar tras un cierre forzado
- [#88](088-recorridos-como-cordones-de-bambu.md) Recorridos dibujados como los cordones de Bambu (geometría y luz del visor de G-code)
- [#89](089-dialogo-de-inicio.md) Diálogo de inicio con archivos recientes: imagen en los 3MF de nudl, probarlo en un celular real
- [#90](090-barra-de-titulo-propia.md) Barra de título propia en Windows: probar a mano arrastrar, ajustar a los bordes y redimensionar
- [#91](091-lay-on-face.md) Apoyar sobre una cara: envolvente fuera del hilo de la interfaz, aviso sin caras, modo por triángulo, probarlo en un celular real

## Probar `nudl send` en Solo LAN

**Antes de empezar**
- Tarjeta SD puesta en el A1 (el archivo se sube ahí).
- Firmware del A1 01.05 o más nuevo (Configuración > Firmware).
- La PC en la misma red que la impresora.
- nudl compilado: `cargo build --profile quick-release -p nudl-cli -p nudl-gui` (queda en `target\quick-release\`).

**1. En el A1**
1. Configuración > WLAN: activar **Solo LAN** y después **Modo desarrollador**.
2. En esa pantalla anotar la **IP** y el **código de acceso** (8 caracteres). Anotarlos después de activar los modos.
3. Configuración > Dispositivo: anotar el **número de serie**.

**2. Encontrar y guardar la impresora**
```
nudl printers discover
nudl printers add <ip> <serie> <código> --name A1
nudl printers list
```
`discover` escucha 6 s (`--seconds N`) los anuncios de la impresora y deja armado el comando `add`. Si no la encuentra, igual se
puede guardar con `add` usando la IP de la pantalla (ver problemas abajo).

**3. Leer el estado (no imprime nada)**
```
nudl status
```
Tiene que mostrar el estado (`Idle`, `Finish`...) y las temperaturas de boquilla y cama. Esto prueba la conexión MQTT y el código.

**4. Cortar una pieza chica**
Algo de pocos minutos (un cuadrado de 20×20×2 mm o un llavero), con la placa que tenga puesta la impresora:
```
nudl slice pieza.stl -o prueba.gcode.3mf --bed textured
```
(`--bed textured|smooth|cool|engineering`; con un perfil propio: `--process "0.20mm Standard @Damian"`).
`nudl slice` ya corre el chequeo de seguridad sobre lo que genera.

**5. Enviar y seguir**
```
nudl send prueba.gcode.3mf
nudl status --watch
```
`send` chequea el archivo (no envía si falla), lo sube mostrando el porcentaje y lo arranca. Respuestas posibles:
- `Printing: the printer reports ...`: arrancó.
- `The printer accepted the job`: lo aceptó; mirar la pantalla.
- `The job was sent but the printer did not confirm it`: casi siempre el Modo desarrollador está apagado o la
  impresora tiene un diálogo abierto en pantalla.

Primera vez: quedarse cerca de la impresora. La nivelación y la calibración están activadas por defecto
(`--no-leveling` y `--no-vibration-cali` las saltean; el timelapse y la calibración de flujo dinámico van apagados salvo `--timelapse` o `--flow-cali`).

**6. Desde la app**
Repetir con el botón "Enviar a la impresora" de `nudl-gui` (la impresora guardada en el paso 2 aparece en el diálogo).

**Si algo falla**

| Síntoma | Causa probable |
|---|---|
| `discover` no encuentra nada | El firewall de Windows bloquea UDP 2021 para `nudl.exe`, o la PC está en otra subred. Guardarla igual con `add`. |
| `status` o `send` se quedan esperando / fallan al conectar | Código de acceso viejo (se anota después de activar Solo LAN), IP cambiada, o Modo desarrollador apagado. |
| Falla la subida | Sin SD, SD llena o protegida. |
| La impresora se queja de la placa | `--bed` distinto de la placa puesta. |

Pasar la salida completa de la consola (nunca muestra el código de acceso). No compartir `%APPDATA%\nudl\printers.json`:
tiene el código.

## Probar el puente (`nudl bridge`)

El daemon tiene la única conexión MQTT con cada impresora guardada y la reparte a los clientes (`nudl remote`, la
app); el A1 acepta 4 clientes LAN a la vez. Escucha solo en `127.0.0.1`.

```
nudl bridge                     (en una consola; o `nudl bridge install` para que arranque al iniciar sesión)
nudl remote status
nudl remote watch               (estado en vivo; Ctrl+C para salir)
nudl remote send prueba.gcode.3mf
nudl remote pause | resume | stop
nudl bridge stop
```
`nudl remote send` toma las mismas opciones que `nudl send` (`--timelapse`, `--flow-cali`, `--no-leveling`,
`--no-vibration-cali`, `--force`); el daemon corre `nudl check` y no envía un archivo que falla salvo `--force`.
Con el daemon andando, la app consulta y envía a través de él. El registro queda en `%APPDATA%\nudl\bridge.log`
(nunca tiene el código de acceso).

**Control, archivos y cámara** (por la conexión del daemon):
```
nudl remote control light on|off | speed 1-4 | fan part 0-100 | nozzle 220 | bed 60 | home | move z 1 | load | unload
nudl remote files [timelapse]      nudl remote download timelapse/<archivo>.mp4      nudl remote delete <ruta>
nudl remote reprint <archivo>.gcode.3mf      nudl remote camera --seconds 10 [--save carpeta]
```
La cámara del A1 da ~0,4 cuadros por segundo de 1536×1080 (~100 KB cada uno) con la impresora quieta.

## Probar el acceso remoto (iroh)

Fuera de casa el celular llega al daemon por iroh: QUIC cifrado de punta a punta, directo cuando los routers lo
permiten y si no a través de un relevo (hoy el público de n0) que no puede leer nada. Solo entran los dispositivos
emparejados.
```
nudl bridge pair                  (muestra un QR: el celular lo escanea; vale una vez y 10 minutos)
nudl bridge devices               (los emparejados, y cuáles están conectados)
nudl bridge revoke <nombre>       (lo saca: se corta al instante y ya no entra)
nudl bridge status                (id, relevo conectado, dispositivos conectados)
```
Sin celular, la PC puede hacer de celular: `nudl remote pair --local` y después `nudl remote --via iroh status`
(o `camera`, `files`...); `nudl remote unpair` y `nudl bridge revoke` lo deshacen. El QR también queda como imagen
en `%APPDATA%\nudl\bridge-pair.png` mientras vale (se borra solo); no compartirlo.
