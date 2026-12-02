---
title: "Árbol orgánico: lo que queda vs Bambu (segunda ronda del port, placa de 20 Benchys)"
milestone: M1 · Paridad con Bambu Studio
labels: [soportes, paridad]
depends: []
---
## Contexto
El árbol orgánico es un port de `TreeSupport3D.cpp`, `TreeModelVolumes.cpp` y `SupportCommon.cpp` de Bambu 02.07:
cada función lleva en un comentario el archivo y la función de Bambu que copia. No quedan pasadas propias de nudl
en el árbol.

Contra los oráculos de Bambu (13 modelos, diferencia capa por capa, `.local/tree-review2/diffrun.sh`):

| Modelo | Gramos | Cuerpo | Área de soporte | Flotando nudl/Bambu |
|---|---|---|---|---|
| repisa | −0,5% | −2,5% | −2,2% | 0/0 |
| arco | −1,6% | −8,2% | −7,4% | 0/0 |
| hongo | −1,0% | −3,8% | −3,0% | 0/0 |
| Benchy | = | +0,9% | +0,6% | 0/0 |
| deephole | = | −2,3% | −2,2% | 0/0 |
| holebridge | −0,7% | −4,7% | −4,7% | 0/0 |
| ringslab | −0,3% | −1,2% | −1,0% | 0/0 |
| pillars | −1,9% | −0,6% | −2,3% | 0/0 |
| steps | +0,9% | +3,2% | +1,5% | 1/1 |
| cavity-small | +0,2% | = | −0,5% | 0/0 |
| cavity-8mm | −1,1% | −6,1% | −6,2% | 0/0 |
| hook-over-bed | −2,3% | −7,0% | −6,0% | 0/0 |
| inter-one-mesh | −1,2% | −3,4% | −4,2% | 0/0 |

Gramos dentro de ±2% en 12 de 13 (hook-over-bed −2,3%). Cuerpo entre −8,2% y +3,2%: desde las restricciones de pared
(K) el árbol de nudl queda por debajo de Bambu. La mayor parte es la primera capa y las ramas bajas (arco Z 0,2:
272 frente a 394 mm²); la candidata es la fusión de punto fijo de nudl (J), que junta más áreas que la de Bambu.

## Portado tal cual
- Volúmenes: `ceilRadius` con radios ignorables, `getRadiusNextCeil`, evitación Slow/Fast/FastSafe con la colisión sin
  agujeros (`calculateCollisionHolefree`), `placeable` de radio 0 sin encoger, `max_move − 2`.
- Puntas: `generate_initial_areas`, `sample_overhang_area`, `generate_support_infill_lines` (con `FillSupportBase` y
  `Fill::connect_base_support`, #6) y `ensure_maximum_distance_polyline` (`SCALED_EPSILON`, `support_angle`).
- Crecimiento: `increase_areas_one_layer`, `increase_single_area` (alcance del radio y pie), estados FastSafe. Los
  movimientos son `safe_offset_inc` contra la restricción de pared (`calculateWallRestrictions`), sin otro
  simplificado: el `polygons_simplify(increased, 0,025)` de `increase_single_area` descarta su resultado en Bambu.
  `min_feature_size` entra como Bambu lo lee, el porcentaje tomado como mm (25% da 25 mm).
- Límite de inglete 1,2 donde Bambu lo usa: colisión, encogido de lo colocable, prohibido de las puntas y la prueba
  de −0,025 mm al fusionar.
- Apoyo: `create_nodes_from_area`, `set_to_model_contact_simple`, `set_to_model_contact_to_model_gracious`.
- Dibujo: `organic_draw_branches` (TreeVisitor, `extrude_branch`, `slice_mesh` con las partes de
  `TriangleMeshSlicer.cpp`, `bottom_extra_slices`), `smooth_outward` (`MutablePolygon.cpp`), `polygons_simplify`,
  pisos solo si `support_interface_bottom_layers > 0`, áreas de enfriamiento.
- Recorridos: `generate_support_toolpaths`, `tree_supports_generate_paths`, `draw_perimeters`,
  `fill_expolygons_generate_paths` / `_with_sheath`, `generate_raft_base` sin balsa, orden de `extrude_support`.

## Quitado de nudl
`rest_or_drop`, `extend_roots`, las rodajas de tubo por capa, el zig-zag de FillRectilinear de las puntas, el
rayado y encadenado propios de `infill.rs`, `drop_floating` y `carry_gaps_down`. Las dos últimas no cambian
nada:
- `drop_floating` no cambia ninguna salida (114 de regresión, 13 del diferencial).
- `carry_gaps_down` solo tocaba steps y las placas `inter`. Sin ella imprimen unos mm sobre nada junto a la cama,
  como el oráculo de Bambu: en steps, 25 mm en Z 1,8–2,4 frente a 19 mm en Z 1,2 y 2,6.

## Desviaciones que quedan
- Anclas de `tree_supports_generate_paths`: clipper2 no tiene coordenada Z. El lazo de origen de cada punto se
  busca por coordenadas, y falta `ShortestEdgeLength` de Clipper 1 (unos 2 µm).
- Clipper2 contra Clipper 6.4: los vértices de las uniones redondeadas no salen idénticos.
- Interfaces en rejilla y concéntricas: salen rectilíneas. Rectilíneo, intercalado y auto son exactos.
- Sin portar, porque nudl no los tiene:
  - pisos con flujo de puente (el orgánico nunca los usa);
  - `support_interface_loop_pattern`;
  - balsas y planchado de soporte;
  - capas de interfaz base solubles.
- Escritor: los recorridos sobre áreas de enfriamiento encienden el ventilador de voladizo, pero no salen de la
  ralentización por enfriamiento (`overhang_threshold_participating_cooling`).
- Encadenado: nudl toma el más cercano primero, en vez de `chain_segments_greedy_constrained_reversals`. Las
  restricciones de inversión y de colección sí son las de Bambu.
- El árbol hybrid (`support/hybrid/paths.rs`) tiene su propia copia de `tree_supports_generate_paths`.
- Relleno disperso: `lerp` trunca como el de Bambu (`Point.hpp`). En 6 salidas sin soporte (Benchy, mini, arachne)
  cambia el último dígito de unos centros de arco.

## Qué hacer
- Placa de 20 Benchys, cada una con su altura de capa (`rr-benchy-20-own`): un techo a Z 26,99 (X196,3 Y130) queda
  sin rama debajo, con 4 avisos.
  - Viene del port de `smooth_outward` (sí en s5, no en s4).
  - La misma Benchy sola no lo tiene, ni en la cama ni con sus vecinas inmediatas.
  - Otra combinación de 11 objetos flota en otra Benchy (X51,5 Y97,4, Z 29).
  - No vienen de `separate_supports` ni de la evitación de otros objetos; la salida es determinista.
  - Bambu la reparte en dos placas con otra disposición, así que no hay oráculo directo.
- Segunda ronda del port (referencias a la auditoría del port):
  - G (§9): `generate_interface_layers`. Proyectar los contactos superiores sobre las ramas de abajo, separar
    contacto, interfaz e interfaz base, y llevar los pisos hacia arriba. Es la candidata para el techo que falta en
    Benchy a Z 33,6 (interfaz −6,5%) y para el cuerpo de cavity-small (+6,7%, sobre todo la primera capa).
  - J (§5.1): orden de fusión con el AABB y divide y vencerás, sin punto fijo. Bambu depende del número de hilos,
    así que solo puede ser aproximado.
  - N (§3.2): `extra_outset` y `remaining_overhang` en `generate_initial_areas`.
  - O (§1.2), lo que queda: `polygons_simplify` (Douglas-Peucker y unión) en vez del simplify de Clipper2 en los
    volúmenes (colisión, sin agujeros, evitación) y contornos simplificados de entrada.
  - §5.2: el `safe_offset_inc` de `intersect_small_with_bigger` al fusionar.
  - Q (§3.3): estado y filtro de las puntas de línea de techo (`evaluate_point_for_next_layer_function`).
- Hechos: R (§5.3, `elephant_foot_increases` sin redondear tras fusionar), K (§2.2, §4.2, restricciones de pared y
  `safe_offset_inc` en el crecimiento), P (§1.3, inglete 1,2) y O en el crecimiento (§4.4). Arreglan el techo sobre
  nada de Benchy a 0,10 mm (Z 33,8): sus puntas iban a la cama por un canal que la evitación cerraba (0,004, 0,003…
  0 mm²), la rama se borraba en Z 13 y quedaba el techo. Con P solo bajaba de 19,4 a 5,6 mm; con K, 0. La placa de
  20 Benchys con una sola altura (`benchy-20-plain`) flotaba en 11 de 20 alturas entre 0,08 y 0,21 mm; ahora en ninguna
  de 0,08 a 0,27 mm.
- Soporte sobre nada fuera del orgánico (`nudl check`, 16 avisos en 114 salidas; 12 sin contar los 4 de la placa
  de 20 Benchys):
  - hybrid y slim: los mismos avisos, en las mismas capas, que los oráculos de Bambu.
  - strong: la interfaz densa sobre la base rala pasa el umbral de 5 mm en nudl y no en Bambu.

## Criterio de aceptación
- Gramos y cuerpo dentro de ±2% de Bambu en los 13 oráculos (gramos, 12 de 13; cuerpo, 4 de 13).
- md5 de los casos sin soporte sin cambios (salvo los centros de arco del relleno disperso).
- Ningún `support-floating` donde el oráculo de Bambu no lo tiene; falta la placa de 20 Benchys.
