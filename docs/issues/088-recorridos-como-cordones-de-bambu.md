---
title: Recorridos dibujados como los cordones de Bambu (geometría y luz del visor de G-code)
milestone: M6 · La app a la par de Bambu Studio
labels: [app, vista-previa, render]
depends: []
---
## El problema
En Recorridos cada segmento de cada extrusión es una caja suelta (8 vértices, techo y dos lados, sombreado plano
por cara con derivadas de pantalla). Un perímetro curvo hecho de muchos segmentos cortos se ve como una pared de
ladrillos: escalones y huecos en cada esquina y un tono distinto por segmento. En Bambu Studio cada recorrido se ve
como un cordón continuo con luz suave. La impresión está bien; es solo el dibujo.

## Bambu
En 02.07 el visor de G-code tiene dos renderizadores (`GCodeViewer::get_renderer`, `GCodeViewer.cpp`):
`gcode::AdvancedRenderer` cuando `enable_advanced_gcode_viewer_` está activo (por defecto: `AppConfig.cpp` lo pone
en `true`) y el GL es 3.1 o más, y `gcode::LegacyRenderer` (el viejo `load_toolpaths` con vértices compartidos y
normales suavizadas) si no. Lo que el usuario ve en Bambu es el avanzado, así que se porta ese:
- `AdvancedRenderer::initialize_triangular_prism` + `resources/shaders/140/gcode.vs`: una instancia por segmento,
  10 vértices armados en el shader. Sección en rombo: arriba en la Z del movimiento, abajo a `Z - alto`, los
  costados a `±ancho/2` a media altura; cada esquina con su normal (arriba, derecha, abajo, izquierda), que se
  interpola (sombreado Gouraud: el rombo se ve redondo). Tapas planas en los dos extremos del segmento.
- La unión con el segmento anterior (`add_segment`, `has_prev`): si el segmento anterior dibujado termina donde
  empieza este, dos vértices más (8 y 9) en el inicio con la dirección del anterior cierran la cuña de la esquina
  (triángulos `0 3 8`, `8 3 2`, `0 9 1`, `1 9 2`); como llevan la normal del anterior, la luz pasa suave de un
  segmento al otro.
- Qué corta un recorrido: un viaje (no se dibuja, así que el segmento anterior dibujado termina en otro lado) o
  cualquier salto; un cambio de función sin viaje no corta (los segmentos siguen pegados, cada uno con su color).
- Luz (`gcode.fs`): en espacio de cámara (`normal_matrix`), ambiente 0.3, luz de arriba `(-0.6, 0.6, 1)/1.31` con
  difusa 0.48 y especular 0.075 (brillo 20), luz de frente `(1, 0.2, 1)/1.43` con difusa 0.18. `emission_factor`
  no se fija para `gcode` (queda en 0).

## Hecho
(se completa al cerrar el trabajo)

## Falta
(se completa al cerrar el trabajo)

## Criterio de aceptación
De cerca, un perímetro curvo se ve como un cordón continuo con luz suave, sin escalones ni huecos en las uniones,
como en Bambu Studio; las placas grandes no tardan más ni ocupan más GPU que antes.
