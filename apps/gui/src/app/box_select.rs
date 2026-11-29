/*
 * SPDX-FileCopyrightText: 2026 SynrgStudio
 * SPDX-License-Identifier: AGPL-3.0-only
 */

//! The objects a selection box touches on screen, from Breadslicer's
//! `viewport/box_select.rs`, on nudl's bed-space meshes.
//!
//! Shift + left drag draws a box on the view; on release, every object
//! whose picture on screen touches the box joins the selection. Touching,
//! not lying fully inside: a box drawn over part of a crowded plate takes
//! what it covers without having to reach around whole models.
//!
//! An object touches the box when one of its triangles, as the camera
//! projects it, overlaps the box. Most objects are settled by their box
//! alone: one whose box lands off the box on screen is out, and one whose
//! box lands wholly inside is in. Only those in between walk their vertices,
//! stopping at the first one inside the box, and then their triangles.

use std::sync::Arc;

use glam::{Mat4, Vec3, Vec4};
use nudl_model::WorldMesh;

use crate::camera::OrbitCamera;

/// A box on screen, in logical pixels, `min` the top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ScreenRect {
    pub(super) min: [f32; 2],
    pub(super) max: [f32; 2],
}

impl ScreenRect {
    /// The box with corners `a` and `b`, in any order.
    pub(super) fn spanning(a: [f32; 2], b: [f32; 2]) -> Self {
        Self {
            min: [a[0].min(b[0]), a[1].min(b[1])],
            max: [a[0].max(b[0]), a[1].max(b[1])],
        }
    }

    fn holds(&self, p: [f32; 2]) -> bool {
        (self.min[0]..=self.max[0]).contains(&p[0]) && (self.min[1]..=self.max[1]).contains(&p[1])
    }
}

/// Projects world points onto the viewport as the renderer draws them.
struct Projector {
    view_proj: Mat4,
    eye: Vec3,
    forward: Vec3,
    size: [f32; 2],
}

impl Projector {
    fn new(camera: &OrbitCamera, width: f32, height: f32) -> Self {
        Self {
            view_proj: camera.view_proj(width / height.max(1.0)),
            eye: camera.eye(),
            forward: camera.target - camera.eye(),
            size: [width, height],
        }
    }

    /// The pixel `p` lands on; `None` behind the eye.
    fn project(&self, p: Vec3) -> Option<[f32; 2]> {
        let clip = self.view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
        if clip.w <= 0.0 || (p - self.eye).dot(self.forward) <= 0.0 {
            return None;
        }
        let (x, y) = (clip.x / clip.w, clip.y / clip.w);
        let pixel = [(x + 1.0) * 0.5 * self.size[0], (1.0 - y) * 0.5 * self.size[1]];
        pixel.iter().all(|c| c.is_finite()).then_some(pixel)
    }
}

/// The objects, in plate order, whose picture the box `rect` touches.
pub(super) fn touching(world: &[Arc<WorldMesh>], camera: &OrbitCamera, viewport: [f32; 2], rect: ScreenRect) -> Vec<usize> {
    let projector = Projector::new(camera, viewport[0], viewport[1]);
    (0..world.len()).filter(|&i| touches(&world[i], &projector, rect)).collect()
}

/// Whether the picture of `w` touches `rect`.
fn touches(w: &WorldMesh, projector: &Projector, rect: ScreenRect) -> bool {
    let corners = (0..8).map(|k| {
        Vec3::new(
            (if k & 1 == 0 { w.min[0] } else { w.max[0] }) as f32,
            (if k & 2 == 0 { w.min[1] } else { w.max[1] }) as f32,
            (if k & 4 == 0 { w.min[2] } else { w.max[2] }) as f32,
        )
    });
    // The picture of the object's box holds the object's: off the box it is
    // out, wholly inside it is in. With a corner behind the eye it says
    // nothing, and the triangles decide.
    if let Some(shadow) = corners.map(|c| projector.project(c)).collect::<Option<Vec<_>>>() {
        let (mut min, mut max) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
        for p in shadow {
            for k in 0..2 {
                min[k] = min[k].min(p[k]);
                max[k] = max[k].max(p[k]);
            }
        }
        if max[0] < rect.min[0] || min[0] > rect.max[0] || max[1] < rect.min[1] || min[1] > rect.max[1] {
            return false;
        }
        if rect.holds(min) && rect.holds(max) {
            return true;
        }
    }
    let mesh = &w.mesh;
    let mut pixels: Vec<Option<[f32; 2]>> = Vec::with_capacity(mesh.vertices().len());
    for v in mesh.vertices() {
        let pixel = projector.project(Vec3::new(v[0], v[1], v[2]));
        if pixel.is_some_and(|p| rect.holds(p)) {
            return true;
        }
        pixels.push(pixel);
    }
    mesh.faces().iter().any(|face| {
        let corner = |k: usize| pixels.get(usize::from(face.vertices[k])).copied().flatten();
        match (corner(0), corner(1), corner(2)) {
            (Some(a), Some(b), Some(c)) => triangle_touches(a, b, c, rect),
            _ => false,
        }
    })
}

/// Whether the triangle `a b c` on screen overlaps `rect`: no axis of
/// either separates them.
fn triangle_touches(a: [f32; 2], b: [f32; 2], c: [f32; 2], rect: ScreenRect) -> bool {
    let tri = [a, b, c];
    for k in 0..2 {
        let lo = a[k].min(b[k]).min(c[k]);
        let hi = a[k].max(b[k]).max(c[k]);
        if hi < rect.min[k] || lo > rect.max[k] {
            return false;
        }
    }
    let corners = [rect.min, [rect.max[0], rect.min[1]], rect.max, [rect.min[0], rect.max[1]]];
    for i in 0..3 {
        let (p, q) = (tri[i], tri[(i + 1) % 3]);
        let n = [q[1] - p[1], p[0] - q[0]];
        let along = |v: [f32; 2]| n[0] * v[0] + n[1] * v[1];
        let span = |pts: &mut dyn Iterator<Item = [f32; 2]>| {
            pts.map(along).fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), x| (lo.min(x), hi.max(x)))
        };
        let (t_lo, t_hi) = span(&mut tri.iter().copied());
        let (r_lo, r_hi) = span(&mut corners.iter().copied());
        if t_hi < r_lo || r_hi < t_lo {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_model::Object;

    const VIEW: [f32; 2] = [400.0, 300.0];

    /// Cubes of side `size` centred on the bed at each point, with a camera
    /// looking straight down at the origin.
    fn plate(cubes: &[([f64; 2], f64)]) -> (Vec<Arc<WorldMesh>>, OrbitCamera) {
        let world = cubes
            .iter()
            .map(|&(at, size)| {
                let mesh = crate::geometry::cuboid([0.0; 3], [size; 3]);
                Arc::new(Object::new("c".into(), mesh, at).world_mesh())
            })
            .collect();
        let camera = OrbitCamera {
            target: Vec3::ZERO,
            yaw: -std::f32::consts::FRAC_PI_2,
            pitch: 1.55,
            distance: 60.0,
        };
        (world, camera)
    }

    fn pixel_of(camera: &OrbitCamera, p: [f32; 3]) -> [f32; 2] {
        let (x, y) = crate::pick::project(camera, Vec3::from(p), VIEW[0], VIEW[1]).expect("in view");
        [x, y]
    }

    fn touched(world: &[Arc<WorldMesh>], camera: &OrbitCamera, a: [f32; 2], b: [f32; 2]) -> Vec<usize> {
        touching(world, camera, VIEW, ScreenRect::spanning(a, b))
    }

    #[test]
    fn a_box_takes_what_it_touches_and_leaves_the_rest() {
        let (world, camera) = plate(&[([-8.0, 0.0], 2.0), ([8.0, 0.0], 2.0)]);
        // Around the left cube only.
        let a = pixel_of(&camera, [-11.0, 3.0, 0.0]);
        let b = pixel_of(&camera, [-5.0, -3.0, 0.0]);
        assert_eq!(touched(&world, &camera, a, b), vec![0]);
        // Over part of each: both, whichever corner it starts from.
        let a = pixel_of(&camera, [8.2, 0.2, 2.0]);
        let b = pixel_of(&camera, [-8.2, -0.2, 2.0]);
        assert_eq!(touched(&world, &camera, a, b), vec![0, 1]);
        // Between them: nothing.
        let a = pixel_of(&camera, [-4.0, 3.0, 0.0]);
        let b = pixel_of(&camera, [4.0, -3.0, 0.0]);
        assert!(touched(&world, &camera, a, b).is_empty());
    }

    #[test]
    fn a_box_inside_one_face_touches_its_object() {
        // A big cube: the box holds none of its vertices, nor its box's
        // corners, and still lies on it.
        let (world, camera) = plate(&[([0.0, 0.0], 20.0)]);
        let a = pixel_of(&camera, [-1.0, 1.0, 20.0]);
        let b = pixel_of(&camera, [1.0, -1.0, 20.0]);
        assert_eq!(touched(&world, &camera, a, b), vec![0]);
    }

    #[test]
    fn a_triangle_crossing_the_box_without_a_corner_in_it_touches() {
        let rect = ScreenRect::spanning([0.0, 0.0], [10.0, 10.0]);
        // A long thin triangle through the middle of the box.
        assert!(triangle_touches([-50.0, 4.0], [60.0, 5.0], [-50.0, 6.0], rect));
        // Off a corner of the box, with boxes that overlap: only the
        // triangle's long edge separates them.
        assert!(!triangle_touches([5.0, -10.0], [25.0, -10.0], [25.0, 10.0], rect));
        // Off to one side.
        assert!(!triangle_touches([12.0, 0.0], [30.0, 0.0], [30.0, -18.0], rect));
    }
}
