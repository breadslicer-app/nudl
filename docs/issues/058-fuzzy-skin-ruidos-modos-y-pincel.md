---
title: "Fuzzy skin: tipos de ruido, modos y pincel"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, app, paridad]
depends: []
---
## Bambu
`libslic3r/FuzzySkin.cpp` `get_noise_module` (libnoise: `fuzzy_skin_noise_type` classic / perlin / billow /
ridgedmulti / voronoi con `fuzzy_skin_scale`, `_octaves`, `_persistence`) y `fuzzy_skin_mode` displacement /
extrusion / combined. Pincel `GUI/Gizmos/GLGizmoFuzzySkin.cpp` (zonas pintadas en el 3MF).

## nudl hoy
`crates/engine/src/fuzzy.rs` hace el ruido clásico con desplazamiento; las demás claves solo están en
`REGION_KEYS`. No se lee la pintura de fuzzy skin del 3MF ni hay pincel.

## Criterio de aceptación
Oráculos `benchy-fuzzy-<ruido>` por tipo de ruido y modo: área exterior por capa ±3 %, gramos ±1 %; el clásico
sigue idéntico. Un 3MF con fuzzy pintado en Bambu da las mismas zonas.

## Hecho
- Motor (`crates/engine/src/fuzzy/`): `FuzzySkin.cpp` portado: ruidos classic / perlin / billow / ridgedmulti /
  voronoi (libnoise portado bit a bit y comparado con la biblioteca en C++), `fuzzy_skin_scale` / `_octaves` /
  `_persistence`, modos displacement / extrusion / combined en paredes Arachne,
  `fuzzy_skin_allows_overhang_slowdown`, y regiones con distinto fuzzy en las mismas paredes (PerimeterRegions con
  la LineSegmentation de Bambu).
- Pintura: el 3MF lee y guarda `paint_fuzzy_skin` (después de `paint_supports`, como Bambu); los objetos la llevan
  al cargar, reparar, espejar y guardar el proyecto. `crates/engine/src/mmu_segmentation.rs` porta
  `fuzzy_skin_segmentation_by_painting` (EdgeGrid, coloreado, grafo de Voronoi MMU_Graph, banda de una pared
  exterior de ancho) y `apply_fuzzy_skin_segmentation`: la banda pintada lleva `fuzzy_skin=all` aunque el ajuste
  esté en Ninguno; Deshabilitado la ignora.
- App: pincel de fuzzy skin como `GLGizmoFuzzySkin` sobre el de soportes (Ctrl+H; izquierdo añade, derecho o Shift
  quita; círculo, esfera, relleno; sin resaltar voladizos; deshacer propio). Avanzado muestra tipo, ruido y modo
  como listas y oculta las opciones como `ConfigManipulation` (escala si el ruido no es clásico, octavas si no es
  clásico ni voronoi, persistencia en perlin y billow; nada si está Deshabilitado). Fuzzy skin también es ajuste
  por objeto. Textos en español tomados de Bambu Studio.
- Oráculos en `scripts/oracle_suite.sh`: `benchy-fuzzy-*` (10) y `fuzzy-side-*`, `fuzzy-split-perlin` (un bloque
  con un lado pintado entero o con triángulos partidos; `scripts/make_paint_models.py`). Comparar con
  `python -I scripts/fuzzy_compare.py <bambu> <nudl> [--sides]`. Capturas: `nudl-gui --screenshot <dir> --only
  fuzzy [--phone] --open <modelo>`.

Resultados (nudl contra Bambu; pared exterior por capa; gramos de `nudl compare`):

| Oráculo | E ext. ±3 % | Área ext. ±3 % | E ext. total | Gramos |
|---|---|---|---|---|
| benchy-fuzzy-classic | 97 % | 86 % | −0,01 % | −0,1 % |
| benchy-fuzzy-perlin | 100 % | 100 % | −0,01 % | −0,1 % |
| benchy-fuzzy-billow | 100 % | 98 % | +0,01 % | −0,1 % |
| benchy-fuzzy-ridgedmulti | 100 % | 98 % | +0,01 % | −0,1 % |
| benchy-fuzzy-voronoi | 100 % | 100 % | +0,01 % | −0,1 % |
| benchy-fuzzy-arachne | 97 % | 87 % | +0,15 % | −0,4 % |
| benchy-fuzzy-classic-arachne-extrusion | 49 % | 100 % | +0,38 % | −0,3 % |
| benchy-fuzzy-perlin-arachne-displacement | 100 % | 100 % | +0,08 % | −0,4 % |
| benchy-fuzzy-perlin-arachne-extrusion | 95 % | 100 % | +0,13 % | −0,4 % |
| benchy-fuzzy-perlin-arachne-combined | 95 % | 100 % | +0,01 % | −0,4 % |
| fuzzy-side-perlin | 100 % | 100 % | +0,01 % | +0,1 % |
| fuzzy-side-classic | 100 % | 100 % | +0,07 % | +0,1 % |
| fuzzy-split-perlin | 100 % | 100 % | +0,01 % | +0,1 % |
| fuzzy-side-external-perlin | 100 % | 100 % | −0,09 % | +0,1 % |
| fuzzy-two-perlin | 100 % | 100 % | −0,01 % | +0,3 % |

Con `--sides` (puntos de la pared exterior en +X, −X, +Y, −Y; el lado pintado es +X): fuzzy-side-perlin Bambu
3965 / 100 / 224 / 158, nudl 3962 / 100 / 224 / 154; fuzzy-split-perlin Bambu 410 / 200 / 24 / 36, nudl 418 / 200
/ 24 / 32. Las zonas pintadas coinciden. fuzzy-two (el bloque pintado al lado de otro sin pintar con voladizos): el
objeto sin pintar sale igual, movimiento por movimiento, que en el mismo proyecto sin pintura, en nudl y en Bambu.

Los gramos del encabezado del G-code quedan entre −0,7 % y −1,0 % de los de Bambu, igual que sin fuzzy skin (benchy
−0,68 %, benchy-arachne −0,96 %): no lo causa el fuzzy.

## Desviaciones
- Clásico: el azar es el de Rust, no el `rand()` de la biblioteca de C; por eso el área por capa del clásico queda
  en 86 % dentro de ±3 % aunque el total coincide. Con menos de 3 puntos de salida se deja el contorno de entrada.
  En Arachne clásico el recorrido de los puntos sigue el sentido de nudl.
- Arachne con fuzzy simplifica el contorno a la resolución completa, como Bambu: cambia el md5 de las pruebas
  Arachne con fuzzy.
- Pintura: las paredes se hacen con los cortes sin dividir (Bambu vuelve a unirlos con 10ε); la segmentación usa
  los cortes finales (ya compensados en XY y pata de elefante), Bambu los de antes de compensar; el orden usa
  `sort` donde Bambu usa `std::sort` (iguales salvo empates).
- Si el diagrama de Voronoi de una capa falla (el de Boost no falla en Bambu), esa capa queda sin pintar y se
  avisa en el registro; antes se caía todo el corte.
- `fuzzy_skin_allows_overhang_slowdown` se decide por isla, con las regiones de fuzzy que la tocan; Bambu lo decide
  por región de cada objeto. Iguales cuando cada objeto es una isla por capa; en un objeto de varias islas, las que
  la pintura no toca conservan las velocidades de voladizo, en Bambu no.
- Classic `classic-arachne-extrusion`: la E por capa queda en 49 % dentro de ±3 % (el área en 100 %) por el azar del
  clásico con el ancho variable de extrusion.

## Falta
- Guardar y abrir la pintura de fuzzy skin en `.bread` (hoy se avisa al guardar que no se guardó).
- El origen del ruido de cada isla (`island_origin`) puede tomar el centro de un objeto vecino (la misma heurística
  que `infill.rs`); habría que asignar las islas a su objeto por su huella.
- En capas pintadas todo alrededor, la resolución con que Arachne simplifica sale del fuzzy_skin de la región y no
  del de la región base (`arachne/mod.rs`; efecto mínimo).
- La tarjeta de ajustes por objeto ofrece solo `fuzzy_skin`, no todo el grupo de fuzzy skin como Bambu.
- Pincel en el celular (tampoco hay pincel de soportes en el celular).
- El aviso de Bambu al elegir extrusion o combined con paredes clásicas (ofrece pasar a Arachne).
- La lista de Avanzado sigue en orden alfabético, no en el orden de la pestaña de Bambu.
- Probar con un 3MF pintado a mano en la interfaz de Bambu Studio (el de prueba está escrito en el formato de Bambu y
  Bambu lo respeta en los oráculos, pero no se pintó con su pincel).
- Herramienta triángulo del pincel (tampoco está para soportes).
- La nota de Bambu de que la compensación XY no se aplica a la pintura.
