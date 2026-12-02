---
title: Vista desde abajo de la cama
milestone: M6 · La app a la par de Bambu Studio
labels: [app, escena, android]
depends: []
---
## Bambu
`GLCanvas3D::_render` dibuja la cama con `bottom = !camera.is_looking_downward()` (la cámara mira hacia arriba).
Con `bottom`, `PartPlateList::render_instance` no dibuja el fondo de la placa, las zonas excluidas ni el logo
(`render_logo` solo sin `bottom`), y la grilla va en `LINE_BOTTOM_COLOR` (gris claro 0.8 al 40 %); los íconos y
números de placa van con fondo transparente. Los objetos opacos se dibujan antes que la cama, así que desde abajo se
ven a través de ella. Lo mismo en Preview (`_render_gcode` después de la cama) y en cada placa.

## Hecho
- 2026-12-01: desde abajo (el ojo bajo el piso de la cama, `render::seen_from_below`; Bambu mira la dirección de
  la cámara, el lado del ojo es lo que decide qué cara se ve) la cama se dibuja al final, sin piso y sin escribir
  profundidad, solo las líneas tenues (`fs_bed_under`: grilla gris clara, borde, frente y placa activa en ámbar),
  en todas las placas. Modelo, recorridos, soportes, volúmenes y gizmo se ven; desde arriba nada cambia (capturas
  idénticas píxel a píxel). El clic desde abajo elige el objeto que se ve; en la placa vacía suelta la selección.
- Prueba: `render::tests::objects_and_toolpaths_show_from_below` (dibuja con la GPU y lee píxeles; sin GPU se
  saltea). Capturas: `nudl-gui --screenshot <dir> --only below [--phone] --open <modelo>` (arriba y abajo, modelo y
  recorridos, `below shot:` con los clics y el tiempo de cuadro).

## Falta
- Probarlo en un celular real (Vulkan): el escritorio con `--phone` usa DX12; el shader es el mismo WGSL.

## Criterio de aceptación
En el celular, girando la vista por debajo de la cama, el modelo y los recorridos se ven a través de ella con la
grilla tenue, y tocar el modelo lo selecciona.
