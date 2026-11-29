/*
 * SPDX-FileCopyrightText: 2026 MyMiniFactory Ltd, 2026 CTRLback SCCL
 * SPDX-License-Identifier: AGPL-3.0-only
 */

//! A gizmo drag, from Breadslicer's `viewport/gizmo_drag.rs` and the hit
//! arbitration of `viewport/gizmo_fsm.rs` (`front_most_handle`), on nudl's
//! objects.
//!
//! Breadslicer composes a `Transform3D` per scene leaf; nudl's objects are a
//! [`Placement`] (rotation, scale along the object's own axes, the footprint's
//! centre on the bed) that always rests on the bed. So a drag gives an
//! [`Edit`] about the pivot (a move, a turn about a world axis, a scale along
//! world axes), and [`placed`] applies it to each selected object from the
//! placement it had at the press: the selection moves, turns or scales as one
//! piece about its common centre, and each object drops back onto the bed.
//! Composing from the press keeps long drags free of drift.

use glam::Vec3;
use nudl_model::{M3, Placement};

use super::axis::Axis;
use super::dimensions::{HANDLE_PIXEL_LENGTH, HANDLE_PIXEL_RADIUS, RING_HIT_PIXELS};
use super::drag_math::{self, ScreenTurn};
use super::entries::{GizmoDragVisual, GizmoHover, GizmoVisibility};
use super::hit_test;
use super::look::{Family, GizmoLook};
use super::modifiers::DragModifiers;
use super::picking::{self, Ray};
use crate::camera::{FOV_Y, OrbitCamera};

/// Per-operation drag state, as Breadslicer's `DragOp`:
///
/// - `Translate` moves along an axis; `anchor` is the closest point on the
///   axis at the press.
/// - `Plane` moves in the plane through `origin` perpendicular to `normal`:
///   the XY square, or the body of a model pressed and dragged (`body`),
///   through the grabbed point so it stays under the cursor.
/// - `Rotate` turns about the axis through the pivot, measured on screen
///   around the projected pivot (`turn`, `sign` from whether the ring faces
///   the camera), so a circle drawn on screen turns evenly; `start_angle` is
///   where the ring was grabbed (for the marks), `applied` the turn so far.
/// - `ScaleAxis` scales along an axis from the closest points on it at the
///   press and now.
/// - `ScaleUniform` (the centre ball) scales by the cursor's travel since
///   `press`: right or up grows, left or down shrinks.
#[derive(Copy, Clone, Debug)]
pub(crate) enum DragOp {
    Translate { axis: Axis, anchor: Vec3 },
    Plane { normal: Axis, origin: Vec3, anchor: Vec3, body: bool },
    Rotate { axis: Axis, start_angle: f32, turn: ScreenTurn, sign: f32, applied: f32 },
    ScaleAxis { axis: Axis, start_anchor: Vec3, current_anchor: Vec3 },
    ScaleUniform { press: (f32, f32) },
}

/// The handle a press or the hover is on.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum HandleHit {
    Translate(Axis),
    /// The plane square perpendicular to the axis.
    Plane(Axis),
    Rotate(Axis),
    ScaleAxis(Axis),
    ScaleUniform,
}

/// What a drag does to the selection so far, about the pivot.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum Edit {
    /// A move, mm (Z is dropped: objects rest on the bed).
    Move(Vec3),
    /// A turn about the world axis through the pivot, radians, right-handed.
    Turn { axis: Axis, radians: f64 },
    /// A scale along each world axis (1 = unchanged).
    Scale([f64; 3]),
}

/// Uniform scale factor of the centre ball for a cursor travel of
/// `(dx, dy)` pixels: doubles per shaft length to the right or up, halves
/// per shaft length to the left or down.
pub(crate) fn uniform_drag_factor(dx: f32, dy: f32) -> f32 {
    ((dx - dy) / HANDLE_PIXEL_LENGTH).exp2().clamp(1e-3, 1e3)
}

/// The edit for a move event, and the (possibly updated) op state: the
/// turn's unwrap counter changes per event. `ray` and `cursor` are the
/// gesture cursor (slowed down while Shift is held); `modifiers.snap` rounds
/// to steps. `None` when the cursor gives no usable point this event (the
/// object keeps its last pose).
pub(crate) fn apply_drag_move(
    op: DragOp,
    ray: &Ray,
    pivot: Vec3,
    cursor: (f32, f32),
    modifiers: DragModifiers,
) -> Option<(Edit, DragOp)> {
    match op {
        DragOp::Translate { axis, anchor } => {
            let now = drag_math::closest_point_on_axis(ray, pivot, axis)?;
            let along = modifiers.distance((now - anchor).dot(axis.world_dir()));
            Some((Edit::Move(axis.world_dir() * along), op))
        }
        DragOp::Plane { normal, origin, anchor, .. } => {
            let hit = drag_math::ray_hits_drag_plane(ray, origin, normal)?;
            let d = hit - anchor;
            let (u, v) = normal.plane_axes();
            let delta = [u, v]
                .iter()
                .fold(Vec3::ZERO, |acc, a| acc + a.world_dir() * modifiers.distance(d.dot(a.world_dir())));
            Some((Edit::Move(delta), op))
        }
        DragOp::Rotate { axis, start_angle, mut turn, sign, .. } => {
            let exact = modifiers.turn(sign * turn.update(cursor));
            let new_op = DragOp::Rotate {
                axis,
                start_angle,
                turn,
                sign,
                applied: exact as f32,
            };
            Some((Edit::Turn { axis, radians: exact }, new_op))
        }
        DragOp::ScaleAxis { axis, start_anchor, .. } => {
            let current_anchor = drag_math::closest_point_on_axis(ray, pivot, axis)?;
            let factor =
                modifiers.factor(drag_math::scale_factor_along_axis(start_anchor, current_anchor, pivot, axis));
            let mut f = [1.0; 3];
            f[axis.index()] = f64::from(factor);
            Some((
                Edit::Scale(f),
                DragOp::ScaleAxis {
                    axis,
                    start_anchor,
                    current_anchor,
                },
            ))
        }
        DragOp::ScaleUniform { press } => {
            let factor = modifiers.factor(uniform_drag_factor(cursor.0 - press.0, cursor.1 - press.1));
            Some((Edit::Scale([f64::from(factor); 3]), op))
        }
    }
}

/// How far around a plane square, in pixels, a press still grabs it.
const PLANE_HIT_MARGIN_PIXELS: f32 = 3.5;

/// The front-most handle under `ray` among those `look` shows, at its size
/// (`touch` widens every grab for a finger); with `lock_z` no Z arrow and only
/// the XY square. A scale cube sits on its own arrow's shaft and is smaller
/// than the arrow's hit cylinder, so where both hit, the cube wins.
pub(crate) fn front_most_handle(
    ray: &Ray,
    camera: &OrbitCamera,
    pivot: Vec3,
    viewport_h: f32,
    look: &GizmoLook,
    lock_z: bool,
    touch: f32,
) -> Option<(HandleHit, f32)> {
    let m = look.metrics();
    // One pixel of the gizmo, in world units at the pivot.
    let world_per_pixel = camera.world_per_pixel_at(pivot, FOV_Y, viewport_h)? * look.size;
    let scale = world_per_pixel * HANDLE_PIXEL_LENGTH;
    let cyl_radius = world_per_pixel * HANDLE_PIXEL_RADIUS * touch;
    let ring_radius_world = scale * m.ring_radius;
    let toward_eye = (camera.eye() - pivot).normalize_or_zero();
    let cube_world = world_per_pixel * (m.cube_px + m.cube_hit_margin_px * touch);
    let arrow_shown = |a: Axis| !(lock_z && a == Axis::Z);

    let mut best: Option<(HandleHit, f32)> = None;
    let mut consider = |hit: HandleHit, t: f32| match best {
        Some((_, prev_t)) if prev_t <= t => {}
        _ => best = Some((hit, t)),
    };
    let arrow = look
        .shows(Family::Arrows)
        .then(|| hit_test::hit_test_on(ray, pivot, scale, cyl_radius, arrow_shown))
        .flatten();
    let cube = look
        .shows(Family::Cubes)
        .then(|| hit_test::scale_hit_test(ray, pivot, scale, cube_world, m.cube_at))
        .flatten();
    match (arrow, cube) {
        (Some((a, _)), Some((c, t))) if a == c => consider(HandleHit::ScaleAxis(c), t),
        _ => {
            if let Some((axis, t)) = arrow {
                consider(HandleHit::Translate(axis), t);
            }
            if let Some((axis, t)) = cube {
                consider(HandleHit::ScaleAxis(axis), t);
            }
        }
    }
    if look.shows(Family::Planes) {
        let squares = hit_test::PlaneSquares {
            offset: world_per_pixel * m.plane_offset_px,
            side: world_per_pixel * m.plane_size_px,
            margin: world_per_pixel * PLANE_HIT_MARGIN_PIXELS * touch,
            view_dir: (camera.target - camera.eye()).normalize_or_zero(),
        };
        if let Some((normal, t)) = hit_test::plane_hit_test_on(ray, pivot, squares, |n| !lock_z || n == Axis::Z) {
            consider(HandleHit::Plane(normal), t);
        }
    }
    if look.shows(Family::Rings)
        && let Some((axis, t)) = hit_test::rotate_hit_test(
            ray,
            pivot,
            ring_radius_world,
            world_per_pixel * RING_HIT_PIXELS * touch,
            toward_eye,
        )
    {
        consider(HandleHit::Rotate(axis), t);
    }
    if look.shows(Family::Ball)
        && let Some(t) = hit_test::centre_hit_test(ray, pivot, world_per_pixel * m.ball_hit_px * touch)
    {
        consider(HandleHit::ScaleUniform, t);
    }
    best
}

/// The drag a press on handle `hit` starts, pressed at `press` (logical
/// pixels of a `w` x `h` view); `None` in a lock-out (the press is then a
/// plain click).
pub(crate) fn start_op(
    hit: HandleHit,
    ray: &Ray,
    camera: &OrbitCamera,
    pivot: Vec3,
    press: (f32, f32),
    (w, h): (f32, f32),
) -> Option<DragOp> {
    Some(match hit {
        HandleHit::Translate(axis) => DragOp::Translate {
            axis,
            anchor: drag_math::closest_point_on_axis(ray, pivot, axis)?,
        },
        HandleHit::Plane(normal) => DragOp::Plane {
            normal,
            origin: pivot,
            anchor: drag_math::ray_hits_drag_plane(ray, pivot, normal)?,
            body: false,
        },
        HandleHit::Rotate(axis) => {
            let start_angle = drag_math::rotate_drag_angle(ray, pivot, axis)?;
            let pivot_screen = picking::project_world_to_screen(camera, w, h, pivot)?;
            DragOp::Rotate {
                axis,
                start_angle,
                turn: ScreenTurn::new(pivot_screen, press),
                sign: drag_math::screen_turn_sign(axis, camera.eye() - pivot),
                applied: 0.0,
            }
        }
        HandleHit::ScaleAxis(axis) => {
            let start_anchor = drag_math::closest_point_on_axis(ray, pivot, axis)?;
            DragOp::ScaleAxis {
                axis,
                start_anchor,
                current_anchor: start_anchor,
            }
        }
        HandleHit::ScaleUniform => DragOp::ScaleUniform { press },
    })
}

/// The hover tint of handle `hit`.
pub(crate) fn hover_of(hit: HandleHit) -> GizmoHover {
    match hit {
        HandleHit::Translate(a) => GizmoHover::Translate(a),
        HandleHit::Plane(a) => GizmoHover::Plane(a),
        HandleHit::Rotate(a) => GizmoHover::Rotate(a),
        HandleHit::ScaleAxis(a) => GizmoHover::ScaleAxis(a),
        HandleHit::ScaleUniform => GizmoHover::ScaleUniform,
    }
}

/// What the gizmo shows while `op` runs.
pub(crate) fn visibility_of(op: &DragOp) -> GizmoVisibility {
    match *op {
        DragOp::Translate { axis, .. } => GizmoVisibility::DraggingTranslate { axis },
        DragOp::Plane { normal, .. } => GizmoVisibility::DraggingPlane { normal },
        DragOp::Rotate { axis, .. } => GizmoVisibility::DraggingRotate { axis },
        DragOp::ScaleAxis { axis, .. } => GizmoVisibility::DraggingScaleAxis { axis },
        DragOp::ScaleUniform { .. } => GizmoVisibility::DraggingScaleUniform,
    }
}

/// The live drag visual of `op`: the slid scale cube, the turn's wedge.
pub(crate) fn drag_visual_of(op: &DragOp, pivot: Vec3) -> Option<GizmoDragVisual> {
    match *op {
        DragOp::ScaleAxis { axis, current_anchor, .. } => Some(GizmoDragVisual::ScaleAxis {
            axis,
            axial_distance: (current_anchor - pivot).dot(axis.world_dir()),
        }),
        DragOp::Rotate { axis, start_angle, applied, .. } => Some(GizmoDragVisual::Rotate {
            axis,
            start: start_angle,
            sweep: applied,
        }),
        _ => None,
    }
}

fn axis_name(a: Axis) -> &'static str {
    match a {
        Axis::X => "X",
        Axis::Y => "Y",
        Axis::Z => "Z",
    }
}

/// The value shown next to the handle while dragging: mm, ° or %.
pub(crate) fn readout(op: &DragOp, edit: &Edit) -> String {
    match (op, edit) {
        (DragOp::Translate { axis, .. }, Edit::Move(d)) => {
            format!("{} {:+.1} mm", axis_name(*axis), d.dot(axis.world_dir()))
        }
        (_, Edit::Move(d)) => format!("X {:+.1} · Y {:+.1} mm", d.x, d.y),
        (_, Edit::Turn { axis, radians }) => format!("{} {:+.1}°", axis_name(*axis), radians.to_degrees()),
        (DragOp::ScaleAxis { axis, .. }, Edit::Scale(f)) => {
            format!("{} {:.0} %", axis_name(*axis), f[axis.index()] * 100.0)
        }
        (_, Edit::Scale(f)) => format!("{:.0} %", f[0] * 100.0),
    }
}

/// The smallest scale a drag leaves along an object's axis.
const MIN_SCALE: f64 = 0.001;

/// The right-handed rotation by `radians` about world `axis`, row-major.
pub(crate) fn axis_matrix(axis: Axis, radians: f64) -> M3 {
    let (s, c) = radians.sin_cos();
    match axis {
        Axis::X => [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]],
        Axis::Y => [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]],
        Axis::Z => [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]],
    }
}

/// The object's own axis (scale is along those) that lies most along world
/// axis `k` under `rotation`: exact for a turn by quarter turns.
pub(crate) fn local_axis_along(rotation: &M3, k: usize) -> usize {
    (0..3)
        .max_by(|&a, &b| rotation[k][a].abs().total_cmp(&rotation[k][b].abs()))
        .unwrap_or(k)
}

fn mul(m: &M3, v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
}

/// Object placement `original` (its box centre `centre`, bed space, at the
/// press) after `edit` about `pivot`: the selection moves, turns or scales
/// as one piece, so an object off the pivot travels about it; the bed puts
/// it back on Z = 0 (`Object::world_mesh`).
pub(crate) fn placed(original: &Placement, centre: [f64; 3], pivot: Vec3, edit: &Edit) -> Placement {
    let p = [f64::from(pivot.x), f64::from(pivot.y), f64::from(pivot.z)];
    let rel = [centre[0] - p[0], centre[1] - p[1], centre[2] - p[2]];
    let mut out = *original;
    match *edit {
        Edit::Move(d) => {
            out.position[0] += f64::from(d.x);
            out.position[1] += f64::from(d.y);
        }
        Edit::Turn { axis, radians } => {
            let r = axis_matrix(axis, radians);
            out.rotate(&r);
            let q = mul(&r, rel);
            out.position = [p[0] + q[0], p[1] + q[1]];
        }
        Edit::Scale(f) => {
            if (f[0] - f[1]).abs() < 1e-12 && (f[1] - f[2]).abs() < 1e-12 {
                out.scale = out.scale.map(|s| (s * f[0]).max(MIN_SCALE));
            } else {
                for (k, &fk) in f.iter().enumerate() {
                    if (fk - 1.0).abs() > 1e-12 {
                        let j = local_axis_along(&original.rotation, k);
                        out.scale[j] = (out.scale[j] * fk).max(MIN_SCALE);
                    }
                }
            }
            out.position = [p[0] + rel[0] * f[0], p[1] + rel[1] * f[1]];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use float_cmp::assert_approx_eq;

    const NO_KEYS: DragModifiers = DragModifiers { snap: false, fine: false };

    fn ray_from(origin: Vec3, target: Vec3) -> Ray {
        Ray {
            origin,
            direction: (target - origin).normalize(),
        }
    }

    /// A rotate drag of a ring facing the camera, pressed at `press` around
    /// the projected pivot `pivot_screen`.
    fn rotate_op(axis: Axis, pivot_screen: (f32, f32), press: (f32, f32)) -> DragOp {
        DragOp::Rotate {
            axis,
            start_angle: 0.0,
            turn: ScreenTurn::new(pivot_screen, press),
            sign: -1.0,
            applied: 0.0,
        }
    }

    fn moved(e: Edit) -> Vec3 {
        match e {
            Edit::Move(d) => d,
            other => panic!("expected a move, got {other:?}"),
        }
    }

    #[test]
    fn translate_op_moves_along_its_axis() {
        let op = DragOp::Translate {
            axis: Axis::X,
            anchor: Vec3::new(1.0, 0.0, 0.0),
        };
        // A ray whose closest point on the X axis is (1.5, 0, 0).
        let ray = ray_from(Vec3::new(1.5, -3.0, 0.0), Vec3::new(1.5, 0.0, 0.0));
        let (e, _) = apply_drag_move(op, &ray, Vec3::ZERO, (0.0, 0.0), NO_KEYS).unwrap();
        let d = moved(e);
        assert_approx_eq!(f32, d.x, 0.5, epsilon = 1e-4);
        assert_approx_eq!(f32, d.y, 0.0, epsilon = 1e-4);
        assert_approx_eq!(f32, d.z, 0.0, epsilon = 1e-4);
    }

    #[test]
    fn a_plane_drag_moves_in_its_two_axes_and_keeps_the_grab_under_the_cursor() {
        let op = DragOp::Plane {
            normal: Axis::Z,
            origin: Vec3::ZERO,
            anchor: Vec3::new(1.0, 1.0, 0.0),
            body: false,
        };
        let target = Vec3::new(2.5, -0.5, 0.0);
        let ray = ray_from(Vec3::new(0.3, 0.2, 10.0), target);
        let (e, _) = apply_drag_move(op, &ray, Vec3::ZERO, (0.0, 0.0), NO_KEYS).unwrap();
        let d = moved(e);
        assert_approx_eq!(f32, d.x, 1.5, epsilon = 1e-4);
        assert_approx_eq!(f32, d.y, -1.5, epsilon = 1e-4);
        assert_eq!(d.z, 0.0);
    }

    #[test]
    fn ctrl_snaps_every_drag_to_its_step() {
        let snap = DragModifiers { snap: true, fine: false };
        // Move: 0.5 + 2.37 along X snaps to 2 mm from the press.
        let op = DragOp::Translate {
            axis: Axis::X,
            anchor: Vec3::new(0.5, 0.0, 0.0),
        };
        let ray = ray_from(Vec3::new(2.87, -3.0, 0.0), Vec3::new(2.87, 0.0, 0.0));
        let (e, _) = apply_drag_move(op, &ray, Vec3::ZERO, (0.0, 0.0), snap).unwrap();
        assert_approx_eq!(f32, moved(e).x, 2.0, epsilon = 1e-5);

        // Rotate: a 20° turn on screen snaps to 15°, and `applied` says so.
        let op = rotate_op(Axis::Z, (100.0, 100.0), (200.0, 100.0));
        let a = 20f32.to_radians();
        let (e, new_op) =
            apply_drag_move(op, &ray, Vec3::ZERO, (100.0 + 100.0 * a.cos(), 100.0 - 100.0 * a.sin()), snap).unwrap();
        match e {
            Edit::Turn { axis, radians } => {
                assert_eq!(axis, Axis::Z);
                assert_approx_eq!(f64, radians, 15f64.to_radians(), epsilon = 1e-6);
            }
            other => panic!("expected a turn, got {other:?}"),
        }
        match new_op {
            DragOp::Rotate { applied, .. } => assert_approx_eq!(f32, applied, 15f32.to_radians(), epsilon = 1e-6),
            other => panic!("expected Rotate, got {other:?}"),
        }

        // Scale along an axis: x1.73 snaps to x1.7.
        let op = DragOp::ScaleAxis {
            axis: Axis::X,
            start_anchor: Vec3::new(1.0, 0.0, 0.0),
            current_anchor: Vec3::new(1.0, 0.0, 0.0),
        };
        let ray = ray_from(Vec3::new(1.73, -3.0, 0.0), Vec3::new(1.73, 0.0, 0.0));
        let (e, _) = apply_drag_move(op, &ray, Vec3::ZERO, (0.0, 0.0), snap).unwrap();
        match e {
            Edit::Scale(f) => {
                assert_approx_eq!(f64, f[0], 1.7, epsilon = 1e-5);
                assert_eq!((f[1], f[2]), (1.0, 1.0));
            }
            other => panic!("expected a scale, got {other:?}"),
        }
    }

    #[test]
    fn a_quarter_turn_on_screen_turns_a_quarter_and_a_ring_facing_away_the_other_way() {
        let ray = ray_from(Vec3::new(5.0, 0.0, 1.0), Vec3::new(0.0, 0.0, 1.0));
        let (e, _) =
            apply_drag_move(rotate_op(Axis::X, (100.0, 100.0), (200.0, 100.0)), &ray, Vec3::ZERO, (100.0, 0.0), NO_KEYS)
                .unwrap();
        assert!(matches!(e, Edit::Turn { axis: Axis::X, radians } if (radians - std::f64::consts::FRAC_PI_2).abs() < 1e-4));
        let away = DragOp::Rotate {
            axis: Axis::X,
            start_angle: 0.0,
            turn: ScreenTurn::new((100.0, 100.0), (200.0, 100.0)),
            sign: 1.0,
            applied: 0.0,
        };
        let (e, _) = apply_drag_move(away, &ray, Vec3::ZERO, (100.0, 0.0), NO_KEYS).unwrap();
        assert!(matches!(e, Edit::Turn { radians, .. } if (radians + std::f64::consts::FRAC_PI_2).abs() < 1e-4));
    }

    #[test]
    fn centre_ball_doubles_per_shaft_length_right_or_up() {
        let op = DragOp::ScaleUniform { press: (100.0, 100.0) };
        let ray = ray_from(Vec3::new(0.0, -3.0, 0.0), Vec3::ZERO);
        for ((x, y), expected) in [
            ((100.0 + HANDLE_PIXEL_LENGTH, 100.0), 2.0),
            ((100.0, 100.0 - HANDLE_PIXEL_LENGTH), 2.0),
            ((100.0 - HANDLE_PIXEL_LENGTH, 100.0), 0.5),
        ] {
            let (e, _) = apply_drag_move(op, &ray, Vec3::ZERO, (x, y), NO_KEYS).unwrap();
            match e {
                Edit::Scale(f) => f.iter().for_each(|&v| assert_approx_eq!(f64, v, expected, epsilon = 1e-4)),
                other => panic!("expected a scale, got {other:?}"),
            }
        }
    }

    #[test]
    fn readouts_carry_their_units() {
        let t = DragOp::Translate {
            axis: Axis::Y,
            anchor: Vec3::ZERO,
        };
        assert_eq!(readout(&t, &Edit::Move(Vec3::new(0.0, 12.34, 0.0))), "Y +12.3 mm");
        let r = rotate_op(Axis::Z, (0.0, 0.0), (1.0, 0.0));
        assert_eq!(
            readout(&r, &Edit::Turn { axis: Axis::Z, radians: -45f64.to_radians() }),
            "Z -45.0°"
        );
        assert_eq!(readout(&DragOp::ScaleUniform { press: (0.0, 0.0) }, &Edit::Scale([1.5; 3])), "150 %");
    }

    fn placement(position: [f64; 2]) -> Placement {
        Placement {
            position,
            ..Placement::default()
        }
    }

    #[test]
    fn a_group_turns_about_its_common_centre_as_one_piece() {
        // Two objects 20 mm either side of the pivot along X: a quarter turn
        // about Z puts them either side along Y, each turned a quarter too.
        let pivot = Vec3::new(100.0, 100.0, 5.0);
        let edit = Edit::Turn {
            axis: Axis::Z,
            radians: std::f64::consts::FRAC_PI_2,
        };
        let a = placed(&placement([80.0, 100.0]), [80.0, 100.0, 5.0], pivot, &edit);
        let b = placed(&placement([120.0, 100.0]), [120.0, 100.0, 5.0], pivot, &edit);
        assert_approx_eq!(f64, a.position[0], 100.0, epsilon = 1e-9);
        assert_approx_eq!(f64, a.position[1], 80.0, epsilon = 1e-9);
        assert_approx_eq!(f64, b.position[1], 120.0, epsilon = 1e-9);
        let z = nudl_model::euler_deg(&a.rotation)[2];
        assert_approx_eq!(f64, z, 90.0, epsilon = 1e-9);
        // One object turns in place about its own centre.
        let one = placed(&placement([50.0, 60.0]), [50.0, 60.0, 5.0], Vec3::new(50.0, 60.0, 5.0), &edit);
        assert_eq!(one.position, [50.0, 60.0]);
    }

    #[test]
    fn a_group_scales_about_its_centre_and_along_the_axis_it_lies_on() {
        let pivot = Vec3::new(100.0, 100.0, 5.0);
        // A uniform 2x: an object 10 mm off goes 20 mm off.
        let p = placed(&placement([110.0, 100.0]), [110.0, 100.0, 5.0], pivot, &Edit::Scale([2.0; 3]));
        assert_eq!(p.position, [120.0, 100.0]);
        assert_eq!(p.scale, [2.0; 3]);
        // World X on an object turned a quarter about Z is its own Y.
        let mut turned = placement([100.0, 100.0]);
        turned.rotation = axis_matrix(Axis::Z, std::f64::consts::FRAC_PI_2);
        let s = placed(&turned, [100.0, 100.0, 5.0], pivot, &Edit::Scale([1.5, 1.0, 1.0]));
        assert_approx_eq!(f64, s.scale[1], 1.5, epsilon = 1e-12);
        assert_eq!((s.scale[0], s.scale[2]), (1.0, 1.0));
        // A scale never collapses an object.
        let tiny = placed(&placement([0.0, 0.0]), [0.0; 3], Vec3::ZERO, &Edit::Scale([1e-9, 1.0, 1.0]));
        assert!(tiny.scale[0] >= MIN_SCALE);
    }

    #[test]
    fn a_body_drag_stays_level_and_ctrl_snaps_each_axis() {
        let op = DragOp::Plane {
            normal: Axis::Z,
            origin: Vec3::new(0.0, 0.0, 4.0),
            anchor: Vec3::new(0.0, 0.0, 4.0),
            body: true,
        };
        let ray = ray_from(Vec3::new(10.0, 10.0, 50.0), Vec3::new(2.3, 1.8, 4.0));
        let (e, _) = apply_drag_move(op, &ray, Vec3::ZERO, (0.0, 0.0), DragModifiers { snap: true, fine: false }).unwrap();
        let d = moved(e);
        assert_eq!((d.x, d.y, d.z), (2.0, 2.0, 0.0));
    }
}
