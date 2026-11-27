//! Picking in the 3D view: the ray under the cursor, which object it hits
//! and where, and where it meets a horizontal plane (for dragging).

use glam::{Mat4, Vec3, Vec4};
use rayon::prelude::*;
use sc_mesh_core::IndexedMesh;

use crate::camera::OrbitCamera;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Ray {
    pub(crate) origin: Vec3,
    pub(crate) dir: Vec3,
}

/// The ray through the point `(x, y)` of a viewport `w` x `h` (logical
/// pixels, y down).
pub(crate) fn ray(camera: &OrbitCamera, x: f32, y: f32, w: f32, h: f32) -> Ray {
    let inv: Mat4 = camera.view_proj(w / h.max(1.0)).inverse();
    let nx = 2.0 * x / w.max(1.0) - 1.0;
    let ny = 1.0 - 2.0 * y / h.max(1.0);
    let at = |z: f32| {
        let p = inv * Vec4::new(nx, ny, z, 1.0);
        p.truncate() / p.w
    };
    let (near, far) = (at(0.0), at(1.0));
    Ray {
        origin: near,
        dir: (far - near).normalize_or_zero(),
    }
}

/// Where `ray` meets the plane `Z = z`, if ahead.
pub(crate) fn on_plane(ray: Ray, z: f32) -> Option<Vec3> {
    if ray.dir.z.abs() < 1e-6 {
        return None;
    }
    let t = (z - ray.origin.z) / ray.dir.z;
    (t > 0.0).then(|| ray.origin + ray.dir * t)
}

/// A hit on a mesh: distance along the ray and the face's normal.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Hit {
    pub(crate) t: f32,
    pub(crate) normal: Vec3,
}

fn hits_box(ray: Ray, lo: [f64; 3], hi: [f64; 3]) -> bool {
    let (mut t0, mut t1) = (0.0_f32, f32::MAX);
    for k in 0..3 {
        let d = ray.dir[k];
        let (a, b) = (lo[k] as f32 - 0.5, hi[k] as f32 + 0.5);
        if d.abs() < 1e-9 {
            if ray.origin[k] < a || ray.origin[k] > b {
                return false;
            }
            continue;
        }
        let (mut ta, mut tb) = ((a - ray.origin[k]) / d, (b - ray.origin[k]) / d);
        if ta > tb {
            std::mem::swap(&mut ta, &mut tb);
        }
        t0 = t0.max(ta);
        t1 = t1.min(tb);
        if t0 > t1 {
            return false;
        }
    }
    true
}

/// The nearest triangle of `mesh` (bounds `lo`, `hi`) under `ray`
/// (Möller-Trumbore).
pub(crate) fn hit_mesh(ray: Ray, mesh: &IndexedMesh, lo: [f64; 3], hi: [f64; 3]) -> Option<Hit> {
    if !hits_box(ray, lo, hi) {
        return None;
    }
    let v = mesh.vertices();
    mesh.faces()
        .par_iter()
        .with_min_len(4096)
        .filter_map(|f| {
            let [a, b, c] = f.vertices.map(|i| {
                let p = v[usize::from(i)];
                Vec3::new(p[0], p[1], p[2])
            });
            let (e1, e2) = (b - a, c - a);
            let p = ray.dir.cross(e2);
            let det = e1.dot(p);
            if det.abs() < 1e-12 {
                return None;
            }
            let inv = 1.0 / det;
            let s = ray.origin - a;
            let u = s.dot(p) * inv;
            if !(0.0..=1.0).contains(&u) {
                return None;
            }
            let q = s.cross(e1);
            let w = ray.dir.dot(q) * inv;
            if w < 0.0 || u + w > 1.0 {
                return None;
            }
            let t = e2.dot(q) * inv;
            (t > 0.0).then(|| Hit {
                t,
                normal: e1.cross(e2).normalize_or_zero(),
            })
        })
        .min_by(|x, y| x.t.total_cmp(&y.t))
}

/// Where the world point `p` shows in a viewport `w` x `h` (logical pixels,
/// y down), if it is in front of the camera.
pub(crate) fn project(camera: &OrbitCamera, p: Vec3, w: f32, h: f32) -> Option<(f32, f32)> {
    let c = camera.view_proj(w / h.max(1.0)) * p.extend(1.0);
    if c.w <= 1e-6 {
        return None;
    }
    Some(((c.x / c.w + 1.0) * 0.5 * w, (1.0 - c.y / c.w) * 0.5 * h))
}
