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
- `3mf`: a ZIP entry may not inflate past the size it declares (`package::read_part_bytes`): reading
  stops one byte past the claim and fails with `PartRead`, and the buffer is no longer preallocated
  from the claim. An entry claiming 8 bytes and holding 600 MB of zeros took the app to 1.9 GB; it
  now costs 9 bytes. The cap tests that relied on a lying-low claim reaching the caps say so.
