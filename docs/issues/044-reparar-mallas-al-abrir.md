---
title: "Reparar mallas al abrir (agujeros, caras invertidas) como Bambu"
milestone: M1 · Paridad con Bambu Studio
labels: [modelo, paridad]
depends: []
---
## Bambu
`libslic3r/TriangleMesh.cpp` `trianglemesh_repair_on_import` (admesh: `stl_remove_unconnected_facets`,
`stl_fill_holes`, `stl_fix_normal_directions`, `stl_fix_normal_values`) corre en cada importación
(`TriangleMesh::from_stl(.., repair = true)`). La lista de objetos marca los errores reparados y "Reparar modelo"
(`GUI_ObjectList.cpp` `ObjectList::fix_through_netfabb`, servicio de Windows) arregla el resto.

## nudl hoy
No repara nada. Un cubo de 20 mm con una cara invertida o con un triángulo de menos no se corta:
`error: the mesh cannot be sliced: mesh manifold validation failed` (`3x InconsistentWindingOrder` /
`3x BoundaryEdge`). `libs/mesh-core` ya tiene `indexed_mesh/fix/watertight.rs` (cerrar agujeros, resolver aristas
no-variedad), pero nada lo llama al abrir. Muchos STL descargados tienen errores así.

## Criterio de aceptación
- Los dos cubos rotos (y un STL real con errores) se cortan como en Bambu: mismas capas y gramos ±1 % contra el
  oráculo de `scripts/bambu_oracle.sh`; la app y el CLI dicen cuántos errores repararon.
- Los modelos sanos no cambian (`scripts/pinned_md5.sh` antes/después).
