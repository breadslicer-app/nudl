# Vendored crates

Taken from Breadslicer at commit `9fe0b788` (2026-11-14) and free to change
here. They keep their names (`sc-*`) and their Apache-2.0 headers.

| Crate | What nudl uses it for |
|---|---|
| `mesh-core` | Indexed meshes, validation and repair. |
| `scene` | The scene graph the loaders return; baking leaves to world space. |
| `3mf` | The OPC (zip) package and the 3MF model document. |
| `mesh-formats` | Loading STL, OBJ and 3MF. |
| `sl1cer` | Mesh to polygons per layer. nudl added `slice_mesh_at_heights`. |
| `print-primitives` | Needed by `sl1cer` (resin types). |
| `mesh-fixtures`, `scene-fixtures` | Test meshes. |

Changes made in nudl:
- `sl1cer`: `api::slice_mesh_at_heights` (FDM entry point: arbitrary layer heights). It drops faces
  with a zero-length edge before validating, as Bambu drops degenerate facets, instead of refusing
  the mesh.
- Painted supports: `3mf` keeps each triangle's Bambu `paint_supports` (or PrusaSlicer's
  `slic3rpe:custom_supports`) in `MeshData::support_paint` and writes it back; its fast triangle
  run also accepts Bambu's other painting attributes (`paint_color`, `paint_seam`,
  `paint_fuzzy_skin`, `face_property`), since every element a run refuses restarts it over the rest
  of the list (a painted project took minutes to load). `mesh-core`'s `MeshMetadata::support_paint`
  carries it per mesh (cleared where faces are split: shells, presupported); `mesh-formats` fills it
  from a 3MF object and writes it.
