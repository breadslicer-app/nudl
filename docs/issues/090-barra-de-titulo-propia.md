---
title: Barra de título propia en Windows
milestone: M6 · La app a la par de Bambu Studio
labels: [app]
depends: [87]
---
## Breadslicer
Breadslicer dibuja su propia barra de título en Windows (#507, #151 de SoulCrafted-Slicer, `apps/slicer-gui`):
- `src/window_chrome.rs`: solo en Windows (`ON = cfg!(target_os = "windows")`); prende `custom-chrome` antes de
  mostrar la ventana. La barra arrastra la ventana con `drag_window` de winit (así Windows la ajusta a los bordes y la
  maximiza al llevarla arriba), Minimizar, Maximizar/Restaurar con `window-maximized` al día (también cuando la
  ventana se maximiza por fuera del botón: `note_size` en cada `Resized`), Cerrar manda `WindowEvent::CloseRequested`
  (corre el mismo manejador que el botón del sistema) y los bordes redimensionan con `drag_resize_window` y un
  `ResizeDirection` (0 N, 1 S, 2 E, 3 O, 4 NE, 5 NO, 6 SE, 7 SO). Con la ventana en pantalla, la sombra
  (`set_undecorated_shadow`).
- `ui/main-window.slint`: `no-frame: root.custom-chrome`; un doble clic en la barra maximiza o restaura; el contenido
  de la barra queda a la izquierda de los botones de la ventana, que siempre están en el borde derecho (a un tester se
  le perdió Cerrar bajo 1600 px), y la barra se pliega al angostarse (`bar-compact` bajo 1640 px, `bar-narrow` bajo
  1240): el nombre del archivo se acorta y después se va, los costados dejan su lugar, la separación y el ancho del
  chip de la impresora bajan. Los bordes (5 px, esquinas de 10) solo cuando no está maximizada.
- `ui/kit/framed-window.slint`: la misma barra para las demás ventanas (Acerca de), con un global `FrameState` cada
  una.

## Hecho
- 2026-12-03: `apps/gui/src/window_chrome.rs`, copia de la de Breadslicer (`wire`, `after_show`, `note_size`,
  `direction` y su prueba). Se prende en `run_desktop` antes de mostrar la ventana, salvo con `--phone`; en Android
  no se compila (el celular no cambia). Linux y macOS siguen con el marco del sistema. `note_size` corre en el
  `Resized` de winit, junto a los archivos soltados (`platform::on_window_events`: una ventana tiene un solo
  manejador de eventos de winit).
- `ui/main.slint`: `custom-chrome`, `window-maximized`, los callbacks, `no-frame`, el área de arrastre con doble clic,
  los botones (`CaptionButton` del kit) siempre al borde derecho y los bordes al final del árbol del escritorio. El
  título y el ícono de la ventana siguen puestos para la barra de tareas.
- Revisión: el botón de maximizar quedaba un paso atrás cuando Windows cambiaba el estado (Win+Abajo, arrastrar la
  barra hacia abajo): en Slint 1.18 el filtro de eventos de winit corre antes de que Slint actualice su propio
  `is_maximized`, así que `note_size` leía el estado anterior; la ventana restaurada quedaba sin bordes para
  redimensionar y con el ícono de Restaurar. Ahora lee el de winit (`with_winit_window`, que winit pone en `WM_SIZE`
  antes de mandar `Resized`) y no lee nada mientras está minimizada (una ventana maximizada vuelve maximizada). La
  corrida maximiza y restaura con `ShowWindow`, como Windows; con la lectura vieja da WRONG en esos dos pasos.
- Cerrar desde la barra pasa por la pregunta de #87 (`confirm_close`: Guardar / No guardar / Cancelar), probado:
  con cambios pregunta, Cancelar deja la ventana, No guardar cierra la app.
- La barra de nudl plegada, con los anchos medidos (`--only titlebar`, inglés y español, con y sin el botón de
  actualización): ancha, los costados de 280 px como antes y el nombre del modelo hasta 200 (necesita 964 px de
  ventana en inglés, 978 en español, con los botones de la ventana); `bar-compact` bajo 1000 px, costados de 220 y el
  nombre hasta 140 (858 en español); `bar-narrow` bajo 940 px, sin el nombre del modelo, costados sin ancho mínimo y
  separación de 10. El nombre de la impresora se recorta antes que el engranaje y el botón de actualización, que
  siempre se ven: el costado derecho no tiene tope (el nombre de la impresora sí: 280 px, 150 plegada). Bajo 940 con
  el botón de actualización la barra angosta muestra más del nombre de la impresora que la compacta.
- Revisión: con una etiqueta de actualización larga (`NUDL_UPDATE_DEMO=9.9.9-rc.1234567`, o "Descargando la
  actualización · 45% · Cancelar") el engranaje quedaba cortado a todo ancho desde 1000 px: el costado derecho tenía
  tope de 280 px en la barra ancha. Sacar el tope no alcanzaba: un `min-width` explícito reemplaza el mínimo de lo que
  el costado tiene, así que a 1000 px el costado seguía más angosto que el botón y el engranaje. Cada costado es ahora
  un `VerticalLayout` con un separador de alto 0 cuyo `preferred-width` es el ancho del pliegue (280, 220, 0): con
  lugar, los costados toman ese ancho y las pestañas quedan centradas; sin lugar, ceden hasta lo que contienen. De
  paso "nudl" ya no queda debajo de la primera pestaña en la barra angosta con una etiqueta larga.
- La ventana del escritorio no baja de 820 px de ancho (`desktop-min-width`): antes la barra la sostenía en ~820
  (inglés) y ahora, recortada, ya no; sin eso bajaba a 616 y la vista 3D desaparecía.
- `kit/framed-window.slint` sincronizado con el script (`scripts/sync_breadslicer_kit.sh`, que le cambia el ícono por
  el de nudl); nadie lo importa todavía.
- Textos: Minimizar, Maximizar, Restaurar y Cerrar en `strings.slint`, traducidos en el `.po`.
- Pruebas: `window_chrome::tests` (cada borde da su dirección, en el orden de `main.slint`; nada más da una).
- Capturas: `nudl-gui --screenshot <dir> --only titlebar [--open <modelo>] [--lang es]` (con `APPDATA` en una
  carpeta temporal; `NUDL_UPDATE_DEMO=<versión>` muestra el botón de actualización): `titlebar-bar-<ancho>.png` (la
  franja de la barra en 1920, 1600, 1280, 1000, 999, 960, 940, 939, 880 y el mínimo), `titlebar-bar-long-<ancho>.png`
  (lo mismo con la etiqueta de 45 caracteres de la descarga en español), `titlebar-wide.png`,
  `titlebar-compact.png`, `titlebar-narrow.png`, `titlebar-min.png`, `titlebar-maximized.png`,
  `titlebar-restored.png` y `titlebar-close.png`. Las líneas `titlebar shot:` dicen ok/WRONG: el contenido entra a la
  izquierda de los botones; el engranaje está dentro de ese lugar, a la derecha de las pestañas y centrado en la
  barra; Cerrar está dibujado en el borde derecho (a cada ancho y maximizada); Maximizar/Restaurar sigue a la ventana
  por el botón y por Windows (`ShowWindow`), también al volver de minimizada; Cerrar con cambios pregunta y Cancelar
  la deja; la corrida termina con el Cerrar de la barra y No guardar.
- `--only start`: el clic "afuera" del diálogo pasa a 12 px del borde en el escritorio (a 4 px caía en el borde que
  redimensiona).

## Desviaciones
- Sin `wire_framed!` ni `FrameState`: nudl tiene una sola ventana; sus diálogos (Ajustes, la pregunta al cerrar, el
  de inicio) se dibujan dentro de ella y, como en Breadslicer, tapan la barra mientras están abiertos.
- Sin menú que plegar: nudl no tiene barra de menú (Breadslicer pasa su menú a un botón en la esquina).
- Los cortes de plegado son de nudl (1000 y 940 px), medidos sobre su barra, no los 1640 y 1240 de Breadslicer.
- `note_size` y `after_show` miran `custom-chrome` y no `ON`, para que `--phone` en Windows no los use.
- El botón de restaurar dice "Restore Down" (como Windows) en vez de "Restore": "Restore" ya es "Recuperar" (la copia
  de respaldo, #87) y el `.po` no tiene contextos.

## Falta
- Mientras hay un popup abierto (Ajustes, las preguntas al cerrar y de recuperar, el panel para emparejar, el fondo
  del diálogo de inicio) la barra y los bordes no responden al mouse: así funcionan los popups de Slint, y Breadslicer
  hace lo mismo. Lo peor es el panel para emparejar (`main.slint`, `PcPairPanel`): la barra se ve viva pero no
  responde.
- La franja que redimensiona tapa los 5 px de arriba de las pestañas y de los botones de la ventana, y la esquina de
  10×10 la parte de arriba a la derecha de Cerrar (igual que en Breadslicer).
- El nombre del objeto en "Este objeto" se sale del panel a 1600 px (no es de la barra).
- Probar a mano lo que una corrida no puede hacer sin mover el mouse de verdad: arrastrar la ventana, ajustarla a un
  borde o arriba (Windows snap), el doble clic en la barra y redimensionar desde bordes y esquinas.
- Sin el menú de ajuste de Windows 11 al pasar sobre Maximizar ni el menú de la ventana con Alt+Espacio (tampoco en
  Breadslicer).
- La ventana recuerda su tamaño pero no si estaba maximizada (como antes de este cambio).
