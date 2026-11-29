//! Breadslicer's gizmo on the plate (`crate::gizmo`): where it stands (the
//! selection's box centre), what it shows (the outline style on the
//! desktop; on the phone the focused style, one tool at a time and larger,
//! with wider grabs for a finger), and the press → drag → release → abort
//! of a handle or of a model's body. A drag edits every selected object
//! about the common centre from where they were at the press, and is one
//! undo step. Ctrl snaps (1 mm, 15°, 10 %; with Shift 0.1 mm, 1°, 1 %),
//! Shift alone slows the drag down; the value shows next to the handle.

use std::rc::Rc;
use std::sync::Arc;

use glam::Vec3;
use nudl_model::Placement;
use slint::SharedString;

use super::history::Snapshot;
use super::{App, Drag};
use crate::camera::FOV_Y;
use crate::gizmo::axis::Axis;
use crate::gizmo::drag::{self, DragOp, Edit, HandleHit};
use crate::gizmo::entries::{GizmoFrame, GizmoHover, GizmoVisibility};
use crate::gizmo::look::{GizmoLook, GizmoStyle, GizmoTool};
use crate::gizmo::modifiers::{DragModifiers, PrecisionCursor};
use crate::gizmo::picking;

/// The phone's gizmo, larger than the desktop's.
const PHONE_SIZE: f32 = 1.15;
/// How much wider a finger grabs a handle than the mouse.
const PHONE_TOUCH: f32 = 1.8;

/// A gizmo drag in flight.
#[derive(Debug)]
pub(super) struct GizmoDrag {
    pub(super) op: DragOp,
    /// Where the gizmo stood at the press.
    pivot: Vec3,
    /// Each selected object at the press: index, placement, box centre.
    originals: Vec<(usize, Placement, [f64; 3])>,
    /// The plate at the press, for the undo step.
    before: Snapshot,
    cursor: PrecisionCursor,
    /// The edit so far (`None` until the pointer moved).
    pub(super) edit: Option<Edit>,
    /// How far the meshes were shifted so far (moves shift, no rebuild).
    shifted: Vec3,
}

/// The modifier keys of a pointer event.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Keys {
    pub(super) shift: bool,
    pub(super) ctrl: bool,
}

impl App {
    /// The gizmo's look: the outline style on the desktop, the focused
    /// style with the phone's chosen tool on the phone.
    pub(super) fn gizmo_look(&self) -> GizmoLook {
        if self.ui.get_phone() {
            GizmoLook {
                style: GizmoStyle::Focused,
                size: PHONE_SIZE,
                tool: self.st.borrow().gizmo_tool,
            }
        } else {
            GizmoLook::default()
        }
    }

    fn touch(&self) -> f32 {
        if self.ui.get_phone() { PHONE_TOUCH } else { 1.0 }
    }

    /// Whether the gizmo shows: something selected on the model view, not
    /// painting or laying on a face.
    pub(super) fn gizmo_shown(&self) -> bool {
        let st = self.st.borrow();
        !st.selection.is_empty()
            && st.paint.is_none()
            && !st.lay_mode
            && st.sliced.is_none()
            && st.anim.is_none()
            && !self.ui.get_show_paths()
    }

    /// The selection's box centre, bed space.
    pub(super) fn selection_pivot(&self) -> Option<Vec3> {
        let st = self.st.borrow();
        let (lo, hi) = super::selection::bounds(&st)?;
        Some(Vec3::new(
            ((lo[0] + hi[0]) / 2.0) as f32,
            ((lo[1] + hi[1]) / 2.0) as f32,
            ((lo[2] + hi[2]) / 2.0) as f32,
        ))
    }

    /// Where the gizmo stands now: at the press point while turning or
    /// scaling, following the selection while moving.
    fn gizmo_pivot_now(&self) -> Option<Vec3> {
        let st = self.st.borrow();
        match &st.gizmo {
            Some(g) => Some(match g.edit {
                Some(Edit::Move(d)) => g.pivot + Vec3::new(d.x, d.y, 0.0),
                _ => g.pivot,
            }),
            None => {
                drop(st);
                self.selection_pivot()
            }
        }
    }

    /// What the renderer draws of the gizmo this frame.
    pub(super) fn gizmo_frame(&self) -> Option<GizmoFrame> {
        if !self.gizmo_shown() {
            return None;
        }
        let pivot = self.gizmo_pivot_now()?;
        let look = self.gizmo_look();
        let cam = self.camera.borrow();
        let h = self.ui.get_vp_height();
        let scale = crate::gizmo::gizmo_scale_sized(&cam, pivot, FOV_Y, h, look.size)?;
        let st = self.st.borrow();
        let (visibility, drag_visual) = match &st.gizmo {
            Some(g) if g.edit.is_some() || !matches!(g.op, DragOp::Plane { body: true, .. }) => {
                (drag::visibility_of(&g.op), drag::drag_visual_of(&g.op, g.pivot))
            }
            _ => (GizmoVisibility::Idle, None),
        };
        Some(GizmoFrame {
            pivot,
            scale,
            view_dir: (cam.target - cam.eye()).normalize_or_zero(),
            visibility,
            hover: st.gizmo_hover,
            drag_visual,
            look,
            lock_z: true,
        })
    }

    /// The handle under `(x, y)`, if the gizmo shows.
    fn handle_at(&self, x: f32, y: f32) -> Option<(HandleHit, Vec3, picking::Ray)> {
        if !self.gizmo_shown() {
            return None;
        }
        let pivot = self.selection_pivot()?;
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let cam = self.camera.borrow();
        let ray = picking::ray_from_pixel(&cam, w, h, x, y);
        let look = self.gizmo_look();
        let (hit, _) = drag::front_most_handle(&ray, &cam, pivot, h, &look, true, self.touch())?;
        Some((hit, pivot, ray))
    }

    /// The selection at a press: each object's index, placement and box
    /// centre, and the plate for the undo step.
    fn capture(&self) -> (Vec<(usize, Placement, [f64; 3])>, Snapshot) {
        let before = self.snapshot();
        let st = self.st.borrow();
        let originals = st
            .selection
            .iter()
            .map(|&i| {
                let w = &st.world[i];
                let c = [0, 1, 2].map(|k| (w.min[k] + w.max[k]) / 2.0);
                (i, st.objects[i].placement, c)
            })
            .collect();
        (originals, before)
    }

    /// A press at `(x, y)`: starts dragging the handle under it. Shift on
    /// the centre ball is a selection box instead (the ball sits on the
    /// selection). Returns whether a handle took the press.
    pub(super) fn gizmo_press(&self, x: f32, y: f32, keys: Keys) -> bool {
        let Some((hit, pivot, ray)) = self.handle_at(x, y) else { return false };
        if hit == HandleHit::ScaleUniform && keys.shift && !keys.ctrl {
            return false;
        }
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let op = {
            let cam = self.camera.borrow();
            drag::start_op(hit, &ray, &cam, pivot, (x, y), (w, h))
        };
        let Some(op) = op else { return false };
        let (originals, before) = self.capture();
        let mut st = self.st.borrow_mut();
        st.gizmo = Some(GizmoDrag {
            op,
            pivot,
            originals,
            before,
            cursor: PrecisionCursor::new([x, y], keys.shift),
            edit: None,
            shifted: Vec3::ZERO,
        });
        st.gizmo_hover = Some(drag::hover_of(hit));
        st.drag = Some(Drag::Gizmo { at: (x, y), keys });
        true
    }

    /// A press on the body of a selected object at bed point `grab`: a drag
    /// from here moves the selection level, the grabbed point under the
    /// cursor (Breadslicer's body drag).
    pub(super) fn gizmo_body_press(&self, grab: Vec3, x: f32, y: f32, keys: Keys) {
        let Some(pivot) = self.selection_pivot() else { return };
        let (originals, before) = self.capture();
        self.st.borrow_mut().gizmo = Some(GizmoDrag {
            op: DragOp::Plane {
                normal: Axis::Z,
                origin: grab,
                anchor: grab,
                body: true,
            },
            pivot,
            originals,
            before,
            cursor: PrecisionCursor::new([x, y], keys.shift),
            edit: None,
            shifted: Vec3::ZERO,
        });
    }

    /// The pointer moved to `(x, y)` while a gizmo drag runs.
    pub(super) fn gizmo_move(&self, x: f32, y: f32, keys: Keys) {
        let modifiers = DragModifiers {
            snap: keys.ctrl,
            fine: keys.shift,
        };
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let result = {
            let mut st = self.st.borrow_mut();
            let Some(g) = st.gizmo.as_mut() else { return };
            let [cx, cy] = g.cursor.map([x, y], modifiers.fine);
            let ray = picking::ray_from_pixel(&self.camera.borrow(), w, h, cx, cy);
            drag::apply_drag_move(g.op, &ray, g.pivot, (cx, cy), modifiers).map(|(edit, op)| {
                g.op = op;
                g.edit = Some(edit);
                drag::readout(&op, &edit)
            })
        };
        let Some(text) = result else { return };
        // Where the dragged objects stood among the plates: the lists are
        // made again only when that changes (onto another plate, over an
        // edge), the transform fields every move.
        let before: Vec<(Option<usize>, bool)> = {
            let st = self.st.borrow();
            st.selection.iter().map(|&i| st.member(i)).collect()
        };
        self.apply_gizmo_edit();
        let n = self.st.borrow().selection.len();
        let label = if n > 1 { format!("{n} · {text}") } else { text };
        self.show_gizmo_label(&label, x, y);
        let moved_out = {
            let st = self.st.borrow();
            st.selection.iter().map(|&i| st.member(i)).ne(before)
        };
        if moved_out {
            self.refresh_scene();
        } else {
            self.refresh_transform();
        }
        self.upload_model();
        self.request_render();
    }

    /// Puts the drag's edit on the selected objects, from their press
    /// placement: a move shifts the meshes, a turn or a scale rebuilds them.
    fn apply_gizmo_edit(&self) {
        let mut guard = self.st.borrow_mut();
        let st = &mut *guard;
        let Some(g) = st.gizmo.as_mut() else { return };
        let Some(edit) = g.edit else { return };
        match edit {
            Edit::Move(d) => {
                let step = Vec3::new(d.x, d.y, 0.0) - g.shifted;
                g.shifted = Vec3::new(d.x, d.y, 0.0);
                for &(i, p, c) in &g.originals {
                    st.objects[i].placement = drag::placed(&p, c, g.pivot, &edit);
                    if step != Vec3::ZERO {
                        let w = Arc::make_mut(&mut st.world[i]);
                        for v in &mut w.mesh.vertices {
                            v[0] += step.x;
                            v[1] += step.y;
                        }
                        let (fx, fy) = (f64::from(step.x), f64::from(step.y));
                        w.min[0] += fx;
                        w.max[0] += fx;
                        w.min[1] += fy;
                        w.max[1] += fy;
                    }
                }
            }
            _ => {
                for &(i, p, c) in &g.originals {
                    st.objects[i].placement = drag::placed(&p, c, g.pivot, &edit);
                    st.world[i] = Arc::new(st.objects[i].world_mesh());
                }
            }
        }
    }

    /// The value chip next to the handle (logical view pixels), or none.
    pub(super) fn show_gizmo_label(&self, text: &str, x: f32, y: f32) {
        self.ui.set_gizmo_label(text.into());
        // Above a finger on the phone, beside the cursor on the desktop.
        let (dx, dy) = if self.ui.get_phone() { (0.0, -64.0) } else { (18.0, -30.0) };
        self.ui.set_gizmo_label_x(x + dx);
        self.ui.set_gizmo_label_y(y + dy);
    }

    /// The button came up: a drag that changed something is one undo step
    /// and the plate slices again. Returns whether a drag was in flight.
    pub(super) fn gizmo_release(self: &Rc<Self>) -> bool {
        let Some(g) = self.st.borrow_mut().gizmo.take() else { return false };
        self.ui.set_gizmo_label(SharedString::new());
        if g.edit.is_some_and(|e| e != Edit::Move(Vec3::ZERO)) {
            self.record_step(g.before);
            self.plate_changed();
        } else {
            self.request_render();
        }
        true
    }

    /// Drops a drag in flight, the objects back where they were at the
    /// press (Esc, an undo, two fingers).
    pub(super) fn gizmo_abort(&self) -> bool {
        let Some(g) = self.st.borrow_mut().gizmo.take() else { return false };
        self.ui.set_gizmo_label(SharedString::new());
        if g.edit.is_some() {
            let mut st = self.st.borrow_mut();
            for &(i, p, _) in &g.originals {
                if i < st.objects.len() {
                    st.objects[i].placement = p;
                    st.world[i] = Arc::new(st.objects[i].world_mesh());
                }
            }
        }
        if matches!(self.st.borrow().drag, Some(Drag::Gizmo { .. } | Drag::Object { .. })) {
            self.st.borrow_mut().drag = None;
        }
        self.refresh_scene();
        self.upload_model();
        self.request_render();
        true
    }

    /// The mouse moved with no button: the handle under it lights.
    pub(super) fn gizmo_hover(&self, x: f32, y: f32) {
        if self.st.borrow().gizmo.is_some() {
            return;
        }
        let hover: Option<GizmoHover> = self.handle_at(x, y).map(|(h, _, _)| drag::hover_of(h));
        let changed = {
            let mut st = self.st.borrow_mut();
            std::mem::replace(&mut st.gizmo_hover, hover) != hover
        };
        if changed {
            self.request_render();
        }
    }

    /// The phone's tool chips: what its gizmo shows.
    pub(super) fn set_gizmo_tool(&self, tool: i32) {
        let tool = match tool {
            1 => GizmoTool::Rotate,
            2 => GizmoTool::Scale,
            _ => GizmoTool::Move,
        };
        self.st.borrow_mut().gizmo_tool = tool;
        self.ui.set_gizmo_tool(match tool {
            GizmoTool::Move => 0,
            GizmoTool::Rotate => 1,
            GizmoTool::Scale => 2,
        });
        self.request_render();
    }

    /// Where handle `hit` is on screen, for the screenshot runs that drive
    /// the gizmo as a mouse or a finger would: a point along an arrow, on a
    /// ring's front, at a cube, on the ball.
    pub(super) fn handle_spot(&self, hit: HandleHit) -> Option<(f32, f32)> {
        use crate::gizmo::dimensions::HANDLE_PIXEL_LENGTH;
        let pivot = self.selection_pivot()?;
        let look = self.gizmo_look();
        let m = look.metrics();
        let cam = self.camera.borrow();
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let len = cam.world_per_pixel_at(pivot, FOV_Y, h)? * look.size * HANDLE_PIXEL_LENGTH;
        let at = match hit {
            HandleHit::Translate(a) => pivot + a.world_dir() * len * 0.8,
            HandleHit::ScaleAxis(a) => pivot + a.world_dir() * len * m.cube_at,
            HandleHit::ScaleUniform => pivot,
            HandleHit::Plane(n) => {
                let (u, v) = n.plane_axes();
                let view = (cam.target - cam.eye()).normalize_or_zero();
                let (su, sv) = crate::gizmo::hit_test::plane_quadrant(n, view);
                let off = len * m.plane_offset_px / HANDLE_PIXEL_LENGTH;
                pivot + u.world_dir() * su * off + v.world_dir() * sv * off
            }
            HandleHit::Rotate(a) => {
                // The point of the ring nearest the eye.
                let toward = cam.eye() - pivot;
                let flat = (toward - a.world_dir() * toward.dot(a.world_dir())).normalize_or_zero();
                pivot + flat * len * m.ring_radius
            }
        };
        picking::project_world_to_screen(&cam, w, h, at)
    }
}
