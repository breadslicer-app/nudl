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
- 2026-12-03: el visor avanzado portado (`render.rs`: `PathSegment`, `PRISM_INDICES`, `vs_paths`/`fs_paths`;
  `geometry::toolpath_mesh`). Un segmento es una instancia de 40 bytes (inicio con la Z de la capa, fin, el inicio
  del segmento anterior cuando se une, ancho y alto, color); el prisma de 16 triángulos se arma en el shader como
  en `gcode.vs`. Se une con el anterior cuando el último segmento dibujado en la capa termina donde empieza este (a
  lo largo del recorrido y de un recorrido al siguiente sin viaje); un viaje o una capa nueva corta. Sin la
  separación de 0,01 mm entre capas que tenían las cajas: el rombo de una capa toca el de abajo, como en Bambu.
  Luz de `gcode.fs` (la matriz de vista va en los uniformes). Colores, rango de capas, todas las placas (#85),
  presupuestos y teléfono, sin cambios; el desplazamiento de cada placa pasó de una instancia a un uniforme con
  offset dinámico (las instancias son ahora los segmentos).
- Medido con `--only paths` y `--only allplates` (escritorio, la misma PC, antes `aef63cf`, después `311a7e8`):

  | caso | segmentos | GPU antes | GPU después | malla antes | malla después |
  |---|---|---|---|---|---|
  | Abbot (figura, 238 capas) | 162 645 | 32,5 MB | 6,5 MB | 9 ms | 2 ms |
  | `vlh.3mf` (altura variable, 490 capas) | 170 799 | 34,2 MB | 6,8 MB | 9 ms | 2 ms |
  | Benchy | 89 399 | 18 MB | 3,6 MB | 4 ms | 1 ms |
  | 20 placas de Benchy a la vez | ~1,8 M | 362 MB | 72,5 MB | | |
  | 36 placas de Benchy a la vez | ~3,2 M | 653 MB | 130 MB | | |

  Subida a la GPU 6 → 1 ms por placa. Cuadro (mediana, 3 corridas, 36 placas, cortadas a media altura): todas las
  placas 2,0–2,7 → 1,4 ms; una placa 0,3–0,8 → 0,9 ms; los picos p95 de 15–22 ms con todas las placas están en los
  dos.
- Pruebas: `geometry::tests::joints_share_the_corners_and_a_travel_breaks_the_path` (la cuña de la unión cae en
  las esquinas del final del anterior; un cambio de función sin viaje no corta, un viaje y una capa nueva sí),
  `the_section_is_a_rhombus_capped_at_both_ends`, `a_closed_path_draws_its_closing_segment`, y en GPU
  `render::tests::the_joint_fills_the_outside_of_a_corner` (el exterior de una esquina se pinta solo con la unión).
- Capturas: `nudl-gui --screenshot <dir> --only paths [--phone] --open <modelo>` (`paths-plate.png`,
  `paths-close.png`, `paths-closer.png` y líneas `paths shot:` con bytes y tiempos de cuadro).

## Desvíos de Bambu
- Sin segmento anterior, `gcode.vs` deja los vértices 8 y 9 en el centro del final con la normal sin fijar (sus
  triángulos quedan dentro del prisma); nudl los pliega sobre las esquinas del inicio como la copia en CPU de Bambu
  (`do_export`). Lo que se ve es igual.
- Arcos de un `.gcode.3mf` leído: Bambu da a todos los tramos de un arco el `has_prev` del primero (un arco
  después de un viaje queda sin cuñas, con rendijas); nudl lee los arcos como puntos de un recorrido y une todos
  los tramos.
- Segmentos de menos de 0,1 µm no se dibujan (Bambu dibuja uno degenerado); la unión sigue por encima de ellos.
- El alto de la línea es el de antes en nudl (el de la capa; el del recorrido en objetos con su propia altura,
  #60; un puente redondo, el de la capa), no el que el `GCodeProcessor` de Bambu calcula por movimiento.
- No hay captura de Bambu al lado: su GUI de 02.07 no acepta `--datadir` (comentado en `BambuStudio.cpp`) y abrir
  un archivo ahí reescribe la configuración del usuario.

## Falta
- Costo por cuadro en el teléfono: un segmento son 16 triángulos (antes 6) y 40 bytes (antes 200). Los
  presupuestos siguen en bytes, así que el de todas las placas a la vez deja mostrar 5 veces más segmentos que
  antes: en el teléfono, 512 MB son ~13 M segmentos, ~215 M triángulos por cuadro (antes ~2,7 M y ~16 M). En el
  escritorio el cuadro no empeoró hasta 36 placas; en un teléfono real no está medido. Propuesta: medir en el
  celular y, si hace falta, que `SHOWN_BUDGET` en Android cuente segmentos (o bajarlo a ~110 MB, el mismo techo
  de segmentos que antes) en lugar de dejar de dibujar detalle.
- Lo que Bambu hace en el mismo shader y nudl no tiene: gris neutro para las capas de abajo con "solo la capa de
  arriba", colores por rango (velocidad, ancho, altura...), viajes y retracciones (#72).
- Visto de paso, sin tocar: `cargo clippy` avisa un import sin usar en `libs/print-primitives`
  (`tests_scale_compensation.rs`); el check de Android avisa `app::release` sin usar.

## Criterio de aceptación
De cerca, un perímetro curvo se ve como un cordón continuo con luz suave, sin escalones ni huecos en las uniones,
como en Bambu Studio; las placas grandes no tardan más ni ocupan más GPU que antes.
