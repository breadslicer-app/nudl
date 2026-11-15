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
