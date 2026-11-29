/*
 * SPDX-FileCopyrightText: 2026 MyMiniFactory Ltd, 2026 CTRLback SCCL
 * SPDX-License-Identifier: AGPL-3.0-only
 */

//! Breadslicer's transform gizmo (move arrows and plane squares, rotate
//! rings, scale cubes and the centre ball), ported from SoulCrafted Slicer's
//! `crates/render/src/gizmo/` and `mesh_render/gizmo_*` so both apps look and
//! behave the same.
//!
//! Pure-CPU helpers (world-aligned axes, screen-constant scale, ray hit tests
//! against the handles, the drag math, Ctrl/Shift steps) are renderer-agnostic
//! and unit-tested without a `wgpu::Device`; `geometry`, `entries` and `gpu`
//! draw it; `drag` turns a drag into an edit of nudl's objects
//! (`app/gizmo_input.rs` drives it from the pointer).
//!
//! Changes from Breadslicer: nudl's `OrbitCamera` (perspective only, one
//! field of view) instead of Breadslicer's, the pivot is the selection's box
//! centre (`app/selection.rs`) instead of `pivot_for_leaf`, no tool gizmos
//! (its cut plane) and no preferences (the desktop draws the outline style,
//! the phone the focused one, larger).

pub(crate) mod axis;
mod buffers;
pub(crate) mod dimensions;
pub(crate) mod drag;
pub(crate) mod drag_math;
pub(crate) mod entries;
pub(crate) mod geometry;
pub(crate) mod gpu;
pub(crate) mod hit_test;
pub(crate) mod look;
pub(crate) mod modifiers;
pub(crate) mod picking;
mod pipeline;
pub(crate) mod style;
mod tolerances;

use glam::Vec3;

use crate::camera::OrbitCamera;

use self::dimensions::HANDLE_PIXEL_LENGTH;
#[cfg(test)]
use self::dimensions::HANDLE_PIXEL_RADIUS;

/// Returns the world-space shaft length that makes the gizmo at `pivot` span
/// `HANDLE_PIXEL_LENGTH` pixels on screen. Returns `None` when `pivot` is not
/// in front of the eye.
pub(crate) fn gizmo_scale(camera: &OrbitCamera, pivot: Vec3, fov_y: f32, viewport_h: f32) -> Option<f32> {
    camera
        .world_per_pixel_at(pivot, fov_y, viewport_h)
        .map(|world_per_pixel| world_per_pixel * HANDLE_PIXEL_LENGTH)
}

/// [`gizmo_scale`] for a gizmo drawn at `size` (1 at 100 %, #276).
pub(crate) fn gizmo_scale_sized(camera: &OrbitCamera, pivot: Vec3, fov_y: f32, viewport_h: f32, size: f32) -> Option<f32> {
    gizmo_scale(camera, pivot, fov_y, viewport_h).map(|s| s * size)
}

/// Returns the world-space radius of the translate hit cylinder that spans
/// `HANDLE_PIXEL_RADIUS` pixels on screen at `pivot`. Returns `None` when
/// `pivot` is not in front of the eye.
#[cfg(test)]
pub(crate) fn hit_radius_world(camera: &OrbitCamera, pivot: Vec3, fov_y: f32, viewport_h: f32) -> Option<f32> {
    camera
        .world_per_pixel_at(pivot, fov_y, viewport_h)
        .map(|world_per_pixel| world_per_pixel * HANDLE_PIXEL_RADIUS)
}

#[cfg(test)]
mod scale_tests {
    use super::*;
    use float_cmp::assert_approx_eq;

    use crate::camera::FOV_Y;

    fn cam_at_distance(d: f32) -> OrbitCamera {
        OrbitCamera {
            target: Vec3::ZERO,
            yaw: 0.3,
            pitch: 0.4,
            distance: d,
        }
    }

    #[test]
    fn gizmo_scale_grows_with_camera_distance() {
        let near = gizmo_scale(&cam_at_distance(2.0), Vec3::ZERO, 1.0, 480.0).unwrap();
        let far = gizmo_scale(&cam_at_distance(20.0), Vec3::ZERO, 1.0, 480.0).unwrap();
        // 10 times farther gives 10 times more world units per pixel, so 10
        // times the scale.
        assert!(far > near * 9.0 && far < near * 11.0);
    }

    #[test]
    fn gizmo_scale_shrinks_with_viewport_height() {
        let small_h = gizmo_scale(&cam_at_distance(5.0), Vec3::ZERO, 1.0, 240.0).unwrap();
        let big_h = gizmo_scale(&cam_at_distance(5.0), Vec3::ZERO, 1.0, 1080.0).unwrap();
        assert!(big_h < small_h);
    }

    #[test]
    fn hit_radius_spans_handle_pixel_radius_off_the_orbit_target_plane() {
        // Front view from -Y (nudl's yaw -90°, level). The pivot is 10 mm in
        // front of the plane through the orbit target.
        let camera = OrbitCamera {
            target: Vec3::ZERO,
            yaw: -std::f32::consts::FRAC_PI_2,
            pitch: 0.0,
            distance: 300.0,
        };
        let (w, h) = (1024.0, 768.0);
        let pivot = Vec3::new(0.0, -10.0, 0.0);
        let radius = hit_radius_world(&camera, pivot, FOV_Y, h).unwrap();

        let (x0, _) = picking::project_world_to_screen(&camera, w, h, pivot).unwrap();
        let rim = pivot + Vec3::X * radius;
        let (x1, _) = picking::project_world_to_screen(&camera, w, h, rim).unwrap();
        assert_approx_eq!(f32, (x1 - x0).abs(), HANDLE_PIXEL_RADIUS, epsilon = 1e-2);
    }

    #[test]
    fn scale_and_hit_radius_are_none_for_a_pivot_behind_the_eye() {
        let camera = cam_at_distance(5.0);
        let behind = camera.eye() + (camera.eye() - camera.target);
        assert!(gizmo_scale(&camera, behind, 1.0, 480.0).is_none());
        assert!(hit_radius_world(&camera, behind, 1.0, 480.0).is_none());
    }
}
