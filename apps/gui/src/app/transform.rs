//! The object panel's mirror buttons and per-axis scale (issue #65).
//!
//! A [`Placement`](nudl_model::Placement) is a rotation after a scale along
//! the object's own axes, so a scale along a world axis is a scale along the
//! object's axis that lies most along it (exact for turns by quarter
//! turns, which is what Bambu's fields show as well). A mirror is baked
//! into the object's mesh: mirroring world axis `w` of `R S v` is
//! `(M_w R D_k) S (D_k v)` with `D_k` the flip of the object's own axis `k`,
//! so the rotation stays a rotation, the scale stays positive and the mesh
//! (centred on its box) is flipped along `k`, its faces re-listed so they
//! still face out; its painted supports and volumes follow. Bambu reads such
//! a plate back the same (`save_project` writes the mesh as it is).

use std::rc::Rc;
use std::sync::Arc;

use nudl_model::{Object, Volume};
use sc_mesh_core::{IndexedMesh, IndexedTriangle, Vertex};

use super::App;
use crate::gizmo::drag::local_axis_along;

/// `mesh` flipped along its own axis `k`, faces re-listed `[a, c, b]`
/// (what `PaintData::with_reversed_winding` expects).
fn flipped(mesh: &IndexedMesh, k: usize) -> IndexedMesh {
    let vertices = mesh
        .vertices()
        .iter()
        .map(|v| {
            let mut p = [v[0], v[1], v[2]];
            p[k] = -p[k];
            Vertex::new(p)
        })
        .collect();
    let faces = mesh
        .faces()
        .iter()
        .map(|t| {
            let [a, b, c] = t.vertices.map(|i| u32::try_from(usize::from(i)).unwrap_or(0));
            IndexedTriangle::from_raw_indices([a, c, b])
        })
        .collect();
    IndexedMesh::new(None, vertices, faces)
}

/// Mirrors object `o` along world axis `w` (0 X, 1 Y, 2 Z) about its own
/// centre.
pub(super) fn mirror(o: &mut Object, w: usize) {
    let k = local_axis_along(&o.placement.rotation, w);
    let mut r = o.placement.rotation;
    // R D_k: column k flips; then M_w: row w flips.
    for row in &mut r {
        row[k] = -row[k];
    }
    r[w] = r[w].map(|v| -v);
    o.placement.rotation = r;
    o.mesh = Arc::new(flipped(&o.mesh, k));
    if !o.fuzzy_paint.is_empty() {
        o.fuzzy_paint = Arc::new(o.fuzzy_paint.with_reversed_winding());
    }
    if !o.support_paint.is_empty() {
        o.support_paint = Arc::new(o.support_paint.with_reversed_winding());
    }
    if !o.volumes.is_empty() {
        let volumes: Vec<Volume> = o
            .volumes
            .iter()
            .map(|v| Volume {
                mesh: Arc::new(flipped(&v.mesh, k)),
                ..v.clone()
            })
            .collect();
        o.volumes = Arc::new(volumes);
    }
}

/// The scale along world axis `k` of a placement, as a percentage.
pub(super) fn world_scale_pct(p: &nudl_model::Placement, k: usize) -> f64 {
    p.scale[local_axis_along(&p.rotation, k)] * 100.0
}

impl App {
    /// Mirror X/Y/Z: every selected object flips along world axis `w`; with
    /// several, about their common centre (their places flip too).
    pub(super) fn mirror_selection(self: &Rc<Self>, w: usize) {
        let w = w.min(2);
        let Some((lo, hi)) = super::selection::bounds(&self.st.borrow()) else { return };
        self.checkpoint();
        self.paint_leave();
        self.paint_forget_history();
        let c = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
        {
            let mut st = self.st.borrow_mut();
            let several = st.selection.len() > 1;
            for i in st.selection.clone() {
                let o = &mut st.objects[i];
                mirror(o, w);
                if several && w < 2 {
                    o.placement.position[w] = 2.0 * c[w] - o.placement.position[w];
                }
                st.world[i] = Arc::new(st.objects[i].world_mesh());
            }
        }
        self.plate_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gizmo::axis::Axis;
    use crate::gizmo::drag::axis_matrix;

    /// An L-shaped object (a long bar and a stub at +X, +Y), off-centre so a
    /// mirror shows.
    fn ell() -> Object {
        let bar = crate::geometry::cuboid([0.0, 0.0, 0.0], [30.0, 5.0, 5.0]);
        let stub = crate::geometry::cuboid([25.0, 5.0, 0.0], [30.0, 15.0, 5.0]);
        let mesh = nudl_model::merge([&bar, &stub]);
        Object::new("ell".into(), mesh, [100.0, 100.0])
    }

    fn signed_volume(m: &IndexedMesh) -> f64 {
        let v = m.vertices();
        m.faces()
            .iter()
            .map(|t| {
                let [a, b, c] = t.vertices.map(|i| {
                    let p = v[usize::from(i)];
                    [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])]
                });
                (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                    + a[2] * (b[0] * c[1] - b[1] * c[0]))
                    / 6.0
            })
            .sum()
    }

    /// The centre of the vertices of the stub's far corner region: where
    /// the bed-space mesh is heaviest along x and y.
    fn mean(m: &IndexedMesh) -> [f64; 3] {
        let n = m.vertices().len() as f64;
        let mut s = [0.0; 3];
        for v in m.vertices() {
            for k in 0..3 {
                s[k] += f64::from(v[k]);
            }
        }
        s.map(|x| x / n)
    }

    #[test]
    fn a_mirror_flips_the_object_in_place_and_keeps_it_solid() {
        for turn in [0.0, 37.0, 90.0] {
            let mut o = ell();
            o.placement.rotation = axis_matrix(Axis::Z, f64::to_radians(turn));
            let before = o.world_mesh();
            let vol = signed_volume(&before.mesh);
            for w in 0..3 {
                let mut m = o.clone();
                mirror(&mut m, w);
                let after = m.world_mesh();
                // Still a rotation, a positive scale, outward faces.
                let r = m.placement.rotation;
                let det = r[0][0] * (r[1][1] * r[2][2] - r[1][2] * r[2][1]) - r[0][1] * (r[1][0] * r[2][2] - r[1][2] * r[2][0])
                    + r[0][2] * (r[1][0] * r[2][1] - r[1][1] * r[2][0]);
                assert!((det - 1.0).abs() < 1e-9, "turn {turn} axis {w}: det {det}");
                assert!((signed_volume(&after.mesh) - vol).abs() < 1e-3 * vol.abs(), "turn {turn} axis {w}");
                // The box stays; the mass flips across the centre along w only.
                for k in 0..3 {
                    assert!((after.min[k] - before.min[k]).abs() < 1e-3, "turn {turn} axis {w}");
                    assert!((after.max[k] - before.max[k]).abs() < 1e-3, "turn {turn} axis {w}");
                }
                let (mb, ma) = (mean(&before.mesh), mean(&after.mesh));
                let c = [0, 1, 2].map(|k| (before.min[k] + before.max[k]) / 2.0);
                for k in 0..3 {
                    let expect = if k == w { 2.0 * c[k] - mb[k] } else { mb[k] };
                    assert!((ma[k] - expect).abs() < 1e-3, "turn {turn} axis {w} k {k}: {} vs {expect}", ma[k]);
                }
                // Twice is the object again.
                let mut twice = m.clone();
                mirror(&mut twice, w);
                let back = mean(&twice.world_mesh().mesh);
                assert!((0..3).all(|k| (back[k] - mb[k]).abs() < 1e-3));
            }
        }
    }

    #[test]
    fn world_scale_follows_the_axis_an_object_lies_on() {
        let mut o = ell();
        o.placement.scale = [2.0, 1.0, 1.0];
        assert_eq!(world_scale_pct(&o.placement, 0), 200.0);
        o.placement.rotation = axis_matrix(Axis::Z, std::f64::consts::FRAC_PI_2);
        assert_eq!(world_scale_pct(&o.placement, 1), 200.0);
        assert_eq!(world_scale_pct(&o.placement, 0), 100.0);
    }
}
