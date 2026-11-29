/*
 * SPDX-FileCopyrightText: 2026 MyMiniFactory Ltd, 2026 CTRLback SCCL
 * SPDX-License-Identifier: AGPL-3.0-only
 */

//! The bits of Breadslicer's `picking` module the gizmo reads (its `Ray` and
//! `ray_hits_aabb_t`), plus the ray and the projection on nudl's
//! [`OrbitCamera`] the gizmo's press and hover use.

use glam::Vec3;

use crate::camera::OrbitCamera;

/// A world-space ray; `direction` is unit length.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ray {
    pub(crate) origin: Vec3,
    pub(crate) direction: Vec3,
}

impl From<crate::pick::Ray> for Ray {
    fn from(r: crate::pick::Ray) -> Self {
        Self {
            origin: r.origin,
            direction: r.dir,
        }
    }
}

/// The ray through the logical pixel `(x, y)` of a `w` x `h` viewport.
pub(crate) fn ray_from_pixel(camera: &OrbitCamera, w: f32, h: f32, x: f32, y: f32) -> Ray {
    crate::pick::ray(camera, x, y, w, h).into()
}

/// Where `p` shows in a `w` x `h` viewport (logical pixels, y down), when it
/// is in front of the camera.
pub(crate) fn project_world_to_screen(camera: &OrbitCamera, w: f32, h: f32, p: Vec3) -> Option<(f32, f32)> {
    crate::pick::project(camera, p, w, h)
}

/// Slab test of `ray` against the box `min`..`max`: the entry parameter
/// (0 when the origin is inside), or `None` on a miss.
pub(crate) fn ray_hits_aabb_t(ray: &Ray, min: Vec3, max: Vec3) -> Option<f32> {
    // Direction components of 0 give ±inf in `inv_dir`, which pass through the
    // min/max chain: the slab is a hit when the origin is inside it and a miss
    // when it is not.
    let inv_dir = Vec3::new(1.0 / ray.direction.x, 1.0 / ray.direction.y, 1.0 / ray.direction.z);
    let t_low = (min - ray.origin) * inv_dir;
    let t_high = (max - ray.origin) * inv_dir;
    let t_enter = t_low.min(t_high).max_element();
    let t_exit = t_low.max(t_high).min_element();
    if t_exit < t_enter || t_exit < 0.0 {
        return None;
    }
    Some(t_enter.max(0.0))
}
