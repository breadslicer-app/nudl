# Plan de nudl

Un archivo por issue (`NNN-*.md`, con título, milestone, etiquetas y dependencias en el encabezado). Para pasarlos a
GitHub cuando el repo tenga un remoto: `python -I scripts/issues_to_github.py --repo OWNER/REPO` (sin `--yes` solo
muestra lo que haría). Al cerrar un issue, borrá su archivo en el mismo commit.

## M0 · Validación en la impresora real (cierra el MVP)

- [#2](002-impresiones-fisicas-de-validacion.md) Impresiones físicas de validación
- [#3](003-app-abrir-un-gcode-3mf-da-scene-has-no-mesh-leaves.md) App: abrir un `.gcode.3mf` da "scene has no mesh leaves"

## M1 · Paridad con Bambu Studio

- [#4](004-arbol-organico-cuerpo-20-30-vs-bambu.md) Árbol orgánico: cuerpo +20–30% vs Bambu
- [#5](005-interfaz-de-soporte-corta-sobre-voladizos-pintados.md) Interfaz de soporte corta sobre voladizos pintados largos y finos
- [#6](006-hybrid-portar-connect-base-support.md) Hybrid: portar `connect_base_support`
- [#7](007-piezas-modificadoras-de-bambu-y-volumenes-de-forza.md) Piezas modificadoras de Bambu y volúmenes de forzar/bloquear soporte
- [#8](008-portar-el-relleno-lightning.md) Portar el relleno lightning
- [#9](009-rellenos-que-faltan-crosshatch-adaptive-support-cu.md) Rellenos que faltan: crosshatch, adaptive/support cubic, 3D honeycomb, espirales (depende de #8)
- [#10](010-soportes-balsa-planchado-del-soporte-y-bases-light.md) Soportes: balsa, planchado del soporte y bases lightning/honeycomb
- [#11](011-pintado-de-color-ams-y-de-costura.md) Pintado de color (AMS) y de costura
- [#12](012-benchy-girado-en-y-puente-sobre-aire-en-la-proa-a.md) Benchy girado en Y: puente sobre aire en la proa a z 17.8
- [#13](013-pincel-plano-de-corte-pincel-por-altura-y-herramie.md) Pincel: plano de corte, pincel por altura y herramienta de huecos
- [#29](029-tiempo-estimado-total-nudl-4-min-vs-bambu-8-min-40.md) Tiempo estimado total: nudl 4 min vs Bambu 8 min 40 s en el cubo

## M2 · Rellenos propios de nudl

- [#14](014-relleno-zonal-rampa-de-densidad-modo-liviano.md) Relleno zonal: rampa de densidad (modo "liviano")
- [#15](015-lightning-pre-techo-zonal-soporte-solo-donde-hace.md) Lightning + pre-techo zonal ("soporte solo donde hace falta") (depende de #8)
- [#16](016-zonal-tiras-t-1-angostas-con-vanos-de-3-4-mm.md) Zonal: tiras T-1 angostas con vanos de 3–4 mm

## M3 · Puente remoto y nudl en Android

- [#18](018-control-completo-por-mqtt.md) Control completo por MQTT
- [#19](019-archivos-de-la-sd-por-ftps.md) Archivos de la SD por FTPS
- [#20](020-camara-del-a1-por-lan.md) Cámara del A1 por LAN
- [#21](021-tunel-remoto-cifrado-iroh-y-emparejamiento-por-qr.md) Túnel remoto cifrado (iroh) y emparejamiento por QR
- [#22](022-relevo-propio-iroh-relay-en-un-vps.md) Relevo propio (iroh-relay en un VPS) (depende de #21)
- [#23](023-nudl-en-android-slint-motor-nativo.md) nudl en Android (Slint + motor nativo)
- [#24](024-android-pestana-impresoras-a-traves-del-puente.md) Android: pestaña Impresoras a través del puente (depende de #21, #23)
- [#25](025-android-abrir-modelos-desde-compartir-archivos-y-m.md) Android: abrir modelos desde "Compartir", archivos y MakerWorld (depende de #23)
- [#26](026-notificaciones-en-el-celular.md) Notificaciones en el celular (depende de #24)

## M4 · Limpieza de cama y cola de impresión

- [#27](027-boton-limpiar-cama-empujar-la-impresion-con-el-hot.md) Botón "Limpiar cama": empujar la impresión con el hotend (depende de #18)
- [#28](028-cola-de-impresion-con-limpieza-automatica.md) Cola de impresión con limpieza automática (depende de #27)

## M5 · nudl Remoto (servicio) y lanzamiento

- [#30](030-control-de-acceso-del-relevo-solo-usuarios-de-nudl.md) Control de acceso del relevo: solo usuarios de nudl Remoto (depende de #21, #22)
- [#31](031-cuentas-y-cobro-de-nudl-remoto.md) Cuentas y cobro de nudl Remoto (depende de #30)
- [#32](032-cumplir-la-agpl-codigo-publico-y-avisos.md) Cumplir la AGPL: código público y avisos
- [#33](033-terminos-privacidad-y-descargo-de-responsabilidad.md) Términos, privacidad y descargo de responsabilidad
- [#34](034-distribucion-instalador-de-windows-apk-google-play.md) Distribución: instalador de Windows, APK/Google Play y actualizaciones (depende de #23)
- [#35](035-otras-impresoras-bambu-a1-mini-p1s-p1p-x1c.md) Otras impresoras Bambu: A1 mini, P1S/P1P, X1C (depende de #2)
- [#36](036-beta-cerrada-con-5-10-usuarios.md) Beta cerrada con 5–10 usuarios (depende de #24, #27, #30)
- [#37](037-sitio-web-y-guia-de-uso.md) Sitio web y guía de uso (depende de #32)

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
Con el daemon andando, la app consulta y envía a través de él. El registro queda en `%APPDATA%
udlridge.log`
(nunca tiene el código de acceso).
