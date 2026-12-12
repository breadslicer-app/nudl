//! Support and fuzzy skin painting in the window (Bambu Studio's "Support
//! painting" and "Fuzzy skin painting" gizmos,
//! `GLGizmoPainterBase::gizmo_event`): entering and leaving, the mouse and
//! the wheel, the panel's settings, undo, saving the plate as a project, and
//! the overlay's upload. The painting itself is `crate::paint`.
//!
//! A stroke paints the object's `TriangleSelector` on every mouse event and
//! re-uploads only the overlay chunks it touched; the object's
//! `support_paint` or `fuzzy_paint` (what the slicer reads) is written once,
//! when the button comes up, and that is what slices again.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use nudl_model::nudl_paint::{Affine, PaintData, State as PaintState};
use rayon::prelude::*;
use sc_mesh_core::IndexedMesh;
use slint::ComponentHandle as _;

use super::{App, plate_name, with_app};
use crate::paint::{self, Geometry, History, MeshHit, ObjectPaint, PaintTarget, Tool};
use crate::render::CursorRing;

/// Breadslicer's brush ring (`surface_brush.rs`): white to paint, red to
/// erase.
const RING_PAINT: [f32; 4] = [1.0, 1.0, 1.0, 0.95];
const RING_ERASE: [f32; 4] = [0.93, 0.47, 0.47, 0.95];

/// What painting an object starts from: its index, mesh, geometry,
/// painting and placement.
type PaintInput = (usize, Arc<IndexedMesh>, Arc<Geometry>, Arc<PaintData>, Affine);

/// Support painting, while on.
pub(super) struct PaintMode {
    objects: Vec<ObjectPaint>,
    /// Each object's mesh, to tell when the plate changed under the brush.
    meshes: Vec<Arc<IndexedMesh>>,
    /// The first overlay chunk of each object.
    chunk_base: Vec<usize>,
    stroke: Option<Stroke>,
    /// Shift was down at the last mouse event: the ring shows erasing.
    erase: bool,
    /// The last hover hit (object position, hit), for the ring and the
    /// smart fill's mark.
    hover: Option<(usize, MeshHit)>,
}

impl PaintMode {
    /// Whether a press is painting.
    pub(super) fn stroking(&self) -> bool {
        self.stroke.is_some()
    }
}

/// A press that is painting.
struct Stroke {
    state: PaintState,
    /// Where the last event hit (Bambu's `m_last_mouse_click`), in logical
    /// pixels; `None` after a miss.
    last: Option<(f32, f32)>,
    /// Objects painted (positions in `PaintMode::objects`).
    touched: Vec<usize>,
    started: Instant,
    times: Timings,
}

/// What a stroke cost, for the log.
#[derive(Default)]
struct Timings {
    steps: u32,
    paint: (f64, f64),
    upload: (f64, f64),
    frames: u32,
    frame: (f64, f64),
    /// The step waiting for its frame.
    pending: Option<Instant>,
}

fn add(acc: &mut (f64, f64), ms: f64) {
    acc.0 += ms;
    acc.1 = acc.1.max(ms);
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// The undo history of `target`'s painting.
fn history(st: &mut super::State, target: PaintTarget) -> &mut History {
    match target {
        PaintTarget::Supports => &mut st.paint_history,
        PaintTarget::FuzzySkin => &mut st.fuzzy_history,
    }
}

impl App {
    pub(super) fn painting(&self) -> bool {
        self.st.borrow().paint.is_some()
    }

    pub(super) fn paint_toggle(self: &Rc<Self>) {
        self.paint_toggle_target(PaintTarget::Supports);
    }

    /// Starts painting `target`, or stops when it is being painted (painting
    /// the other one switches to it).
    pub(super) fn paint_toggle_target(self: &Rc<Self>, target: PaintTarget) {
        let same = self.st.borrow().paint_target == target;
        if self.painting() {
            self.paint_leave();
            if same {
                return;
            }
        }
        self.st.borrow_mut().paint_target = target;
        self.paint_enter();
    }

    /// Starts painting the selected object, or every object when none is.
    pub(super) fn paint_enter(self: &Rc<Self>) {
        self.layer_paint_abort();
        let t = Instant::now();
        self.st.borrow_mut().paint_logged = false;
        let (which, missing, threshold) = {
            let mut st = self.st.borrow_mut();
            let n = st.objects.len();
            if n == 0 {
                return;
            }
            let which: Vec<usize> = if st.selection.is_empty() {
                (0..n).collect()
            } else {
                st.selection.clone()
            };
            st.geometry_cache.retain(|(m, _)| Arc::strong_count(m) > 1);
            let mut missing: Vec<Arc<IndexedMesh>> = Vec::new();
            for &i in &which {
                let m = &st.objects[i].mesh;
                if !st.geometry_cache.iter().any(|(c, _)| Arc::ptr_eq(c, m)) && !missing.iter().any(|c| Arc::ptr_eq(c, m)) {
                    missing.push(m.clone());
                }
            }
            drop(st);
            // Bambu's fuzzy skin gizmo shows no overhangs (`use_slope(false)`).
            let threshold = match self.st.borrow().paint_target {
                PaintTarget::Supports => self.effective().f64_or("support_threshold_angle", 30.0),
                PaintTarget::FuzzySkin => 0.0,
            };
            (which, missing, threshold)
        };
        let built: Vec<(Arc<IndexedMesh>, Arc<Geometry>)> = missing
            .into_par_iter()
            .map(|m| {
                let g = Arc::new(Geometry::new(&m));
                (m, g)
            })
            .collect();
        let geometry_ms = ms(t);
        let t1 = Instant::now();
        let inputs: Vec<PaintInput> = {
            let mut st = self.st.borrow_mut();
            st.geometry_cache.extend(built);
            let target = st.paint_target;
            which
                .iter()
                .map(|&i| {
                    let o = &st.objects[i];
                    let g = st
                        .geometry_cache
                        .iter()
                        .find(|(c, _)| Arc::ptr_eq(c, &o.mesh))
                        .map(|(_, g)| g.clone())
                        .unwrap_or_else(|| Arc::new(Geometry::new(&o.mesh)));
                    (i, o.mesh.clone(), g, target.of(o).clone(), o.world_affine())
                })
                .collect()
        };
        let meshes: Vec<Arc<IndexedMesh>> = inputs.iter().map(|x| x.1.clone()).collect();
        let objects: Vec<ObjectPaint> = inputs
            .into_par_iter()
            .map(|(i, _, g, p, a)| ObjectPaint::new(i, g, &p, a))
            .collect();
        let selector_ms = ms(t1);
        let faces: usize = objects.iter().map(|o| o.geometry.faces.len()).sum();
        let mut chunk_base = Vec::with_capacity(objects.len());
        let mut next = 0;
        for o in &objects {
            chunk_base.push(next);
            next += o.chunk_count();
        }
        {
            let mut st = self.st.borrow_mut();
            // Bambu starts the highlight at the support threshold angle.
            st.brush.overhang_deg = threshold.clamp(0.0, 90.0) as f32;
            st.paint = Some(PaintMode {
                objects,
                meshes,
                chunk_base,
                stroke: None,
                erase: false,
                hover: None,
            });
            st.lay_mode = false;
        }
        self.ui.set_lay_mode(false);
        self.ui.set_show_paths(false);
        self.ui.set_paint_fuzzy(self.st.borrow().paint_target == PaintTarget::FuzzySkin);
        self.ui.set_paint_mode(true);
        self.refresh_brush();
        self.upload_model();
        let upload_ms = self.paint_upload();
        eprintln!(
            "[nudl-gui] paint mode: {} object(s), {faces} faces; geometry + BVH {geometry_ms:.0} ms, selectors {selector_ms:.0} ms, overlay {upload_ms:.0} ms",
            which.len()
        );
        self.request_render();
    }

    pub(super) fn paint_leave(&self) {
        let was = self.st.borrow_mut().paint.take().is_some();
        if !was {
            return;
        }
        self.renderer.borrow_mut().clear_paint();
        self.ui.set_paint_mode(false);
        self.upload_model();
        self.request_render();
    }

    /// The panel and the overhang highlight from the brush's settings.
    pub(super) fn refresh_brush(&self) {
        let (b, undo, redo) = {
            let mut st = self.st.borrow_mut();
            let target = st.paint_target;
            let h = history(&mut st, target);
            let (undo, redo) = (h.can_undo(), h.can_redo());
            (st.brush, undo, redo)
        };
        self.ui.set_paint_tool(b.tool.index());
        self.ui.set_paint_radius(b.radius);
        self.ui.set_paint_fill_angle(b.fill_angle);
        self.ui.set_paint_overhang(b.overhang_deg);
        self.ui.set_paint_overhangs_only(b.overhangs_only);
        self.ui.set_paint_left_blocks(b.left_blocks);
        self.ui.set_can_undo(undo);
        self.ui.set_can_redo(redo);
        self.renderer.borrow_mut().set_slope(b.slope_normal_z());
        self.paint_ring();
    }

    /// The panel changed a setting.
    pub(super) fn paint_settings_changed(&self) {
        let tool = Tool::from_index(self.ui.get_paint_tool());
        {
            let mut st = self.st.borrow_mut();
            let b = &mut st.brush;
            b.tool = tool;
            b.radius = self.ui.get_paint_radius().clamp(paint::RADIUS_MIN, paint::RADIUS_MAX);
            b.fill_angle = self.ui.get_paint_fill_angle().clamp(0.0, paint::FILL_ANGLE_MAX);
            b.overhang_deg = self.ui.get_paint_overhang().clamp(0.0, 90.0);
            b.overhangs_only = self.ui.get_paint_overhangs_only();
            b.left_blocks = self.ui.get_paint_left_blocks();
            let brush = *b;
            if let Some(pm) = st.paint.as_mut() {
                // The smart fill's mark follows the angle; other tools drop it.
                let hover = pm.hover;
                for (k, o) in pm.objects.iter_mut().enumerate() {
                    match (tool, hover) {
                        (Tool::Fill, Some((h, hit))) if h == k => o.fill_hover(&hit, &brush, true),
                        _ => o.fill_unhover(),
                    }
                }
            }
        }
        self.refresh_brush();
        self.paint_upload();
        self.request_render();
    }

    /// Alt (or Ctrl) + wheel: the brush's size, or the smart fill's angle.
    pub(super) fn paint_wheel(&self, dy: f32) {
        let up = dy > 0.0;
        {
            let mut st = self.st.borrow_mut();
            let b = &mut st.brush;
            if b.tool == Tool::Fill {
                let step = if up { paint::FILL_ANGLE_STEP } else { -paint::FILL_ANGLE_STEP };
                b.fill_angle = (b.fill_angle + step).clamp(0.0, paint::FILL_ANGLE_MAX);
            } else {
                let step = if up { paint::RADIUS_STEP } else { -paint::RADIUS_STEP };
                b.radius = (b.radius + step).clamp(paint::RADIUS_MIN, paint::RADIUS_MAX);
            }
        }
        self.refresh_brush();
        self.paint_settings_changed();
    }

    /// Rebuilds the overlay chunks that changed; returns the time it took.
    pub(super) fn paint_upload(&self) -> f64 {
        let t = Instant::now();
        let mut st = self.st.borrow_mut();
        let Some(pm) = st.paint.as_mut() else { return 0.0 };
        let mut jobs: Vec<(usize, usize, usize)> = Vec::new();
        for (k, o) in pm.objects.iter_mut().enumerate() {
            for c in o.take_dirty() {
                jobs.push((pm.chunk_base[k] + c, k, c));
            }
        }
        if jobs.is_empty() {
            return 0.0;
        }
        let objects = &pm.objects;
        let built: Vec<(usize, Vec<crate::render::Vertex>)> =
            jobs.par_iter().map(|&(id, k, c)| (id, objects[k].chunk_vertices(c))).collect();
        let mut r = self.renderer.borrow_mut();
        for (id, v) in built {
            r.set_paint_chunk(id, &v);
        }
        ms(t)
    }

    /// The ring under the mouse, from the last hover or stroke hit.
    fn paint_ring(&self) {
        let st = self.st.borrow();
        let ring = st.paint.as_ref().and_then(|pm| {
            let kind = st.brush.tool.cursor()?;
            let (k, hit) = pm.hover?;
            let center = pm.objects[k].to_world(hit.point);
            let eye = self.camera.borrow().eye();
            Some(CursorRing {
                center: center.to_array(),
                radius: st.brush.radius,
                dir: (center - eye).normalize_or_zero().to_array(),
                sphere: kind == nudl_model::nudl_paint::CursorKind::Sphere,
                color: if pm.erase || pm.stroke.as_ref().is_some_and(|s| s.state == PaintState::NONE) {
                    RING_ERASE
                } else {
                    RING_PAINT
                },
            })
        });
        self.renderer.borrow_mut().set_cursor(ring);
    }

    /// A press in paint mode. Returns whether it painted (it hit an
    /// object); a miss leaves the press to the view (turn, pan).
    pub(super) fn paint_down(self: &Rc<Self>, button: i32, x: f32, y: f32, shift: bool) -> bool {
        if button == 1 {
            return false;
        }
        let ray = self.view_ray(x, y);
        let eye = self.camera.borrow().eye();
        let t = Instant::now();
        {
            let mut st = self.st.borrow_mut();
            let brush = st.brush;
            let target = st.paint_target;
            let Some(pm) = st.paint.as_mut() else { return false };
            let Some((k, hit)) = paint::pick(&pm.objects, ray) else { return false };
            let state = target.state_for(&brush, button, shift);
            let o = &mut pm.objects[k];
            match brush.tool.cursor() {
                Some(kind) => o.brush(kind, &[hit], eye, &brush, state),
                None => {
                    o.fill_apply(state);
                    o.fill_hover(&hit, &brush, true);
                }
            }
            pm.erase = shift;
            pm.hover = Some((k, hit));
            let mut times = Timings {
                steps: 1,
                ..Timings::default()
            };
            add(&mut times.paint, ms(t));
            pm.stroke = Some(Stroke {
                state,
                last: Some((x, y)),
                touched: vec![k],
                started: t,
                times,
            });
        }
        self.paint_step_done(t);
        true
    }

    /// The mouse moved with the button down while painting.
    pub(super) fn paint_drag(self: &Rc<Self>, x: f32, y: f32) {
        let eye = self.camera.borrow().eye();
        let t = Instant::now();
        let samples = {
            let st = self.st.borrow();
            let Some(last) = st.paint.as_ref().and_then(|pm| pm.stroke.as_ref()).map(|s| s.last) else { return };
            paint::stroke_samples((x, y), last)
        };
        let rays: Vec<crate::pick::Ray> = samples.iter().map(|s| self.view_ray(s.0, s.1)).collect();
        {
            let mut st = self.st.borrow_mut();
            let brush = st.brush;
            let Some(pm) = st.paint.as_mut() else { return };
            // Bambu stops at the first sample off the model.
            let mut hits: Vec<(usize, MeshHit)> = Vec::with_capacity(rays.len());
            for r in rays {
                match paint::pick(&pm.objects, r) {
                    Some(h) => hits.push(h),
                    None => break,
                }
            }
            let Some(stroke) = pm.stroke.as_mut() else { return };
            if hits.is_empty() {
                stroke.last = None;
                pm.hover = None;
                drop(st);
                self.paint_ring();
                self.request_render();
                return;
            }
            let state = stroke.state;
            stroke.last = Some((x, y));
            let first = hits[0];
            match brush.tool.cursor() {
                None => {
                    let o = &mut pm.objects[first.0];
                    o.fill_apply(state);
                    o.fill_hover(&first.1, &brush, true);
                    if !stroke.touched.contains(&first.0) {
                        stroke.touched.push(first.0);
                    }
                }
                Some(kind) => {
                    // Runs of hits on one object, painted on it.
                    let mut i = 0;
                    while i < hits.len() {
                        let k = hits[i].0;
                        let mut j = i;
                        while j < hits.len() && hits[j].0 == k {
                            j += 1;
                        }
                        let run = paint::simplify_hits(hits[i..j].iter().map(|h| h.1).collect(), brush.radius);
                        pm.objects[k].brush(kind, &run, eye, &brush, state);
                        if !stroke.touched.contains(&k) {
                            stroke.touched.push(k);
                        }
                        i = j;
                    }
                }
            }
            pm.hover = Some(first);
            stroke.times.steps += 1;
            add(&mut stroke.times.paint, ms(t));
        }
        self.paint_step_done(t);
    }

    /// After a paint step: the overlay's upload, the ring, a frame.
    fn paint_step_done(&self, event: Instant) {
        let up = self.paint_upload();
        if let Some(s) = self.st.borrow_mut().paint.as_mut().and_then(|pm| pm.stroke.as_mut()) {
            add(&mut s.times.upload, up);
            s.times.pending = Some(event);
        }
        self.paint_ring();
        self.request_render();
    }

    /// A frame was submitted (from `render_now`): times the step before it,
    /// from the mouse event to the frame.
    pub(super) fn paint_frame_done(&self) {
        if let Some(s) = self.st.borrow_mut().paint.as_mut().and_then(|pm| pm.stroke.as_mut())
            && let Some(t) = s.times.pending.take()
        {
            add(&mut s.times.frame, ms(t));
            s.times.frames += 1;
        }
    }

    /// The mouse moved with no button: the ring, and the smart fill's mark.
    pub(super) fn paint_hover(&self, x: f32, y: f32, shift: bool) {
        let ray = self.view_ray(x, y);
        {
            let mut st = self.st.borrow_mut();
            let brush = st.brush;
            let Some(pm) = st.paint.as_mut() else { return };
            if pm.stroke.is_some() {
                return;
            }
            let hit = paint::pick(&pm.objects, ray);
            pm.erase = shift;
            pm.hover = hit;
            if brush.tool == Tool::Fill {
                for (k, o) in pm.objects.iter_mut().enumerate() {
                    match hit {
                        Some((h, ref m)) if h == k => o.fill_hover(m, &brush, false),
                        _ => o.fill_unhover(),
                    }
                }
            }
        }
        self.paint_upload();
        self.paint_ring();
        self.request_render();
    }

    /// The button came up: the painting goes to the objects (one undo
    /// step) and the plate slices again.
    pub(super) fn paint_up(self: &Rc<Self>) -> bool {
        let t = Instant::now();
        // The session's first stroke: the plate before it is one scene
        // undo step (the strokes themselves undo in `paint_history`).
        let before = (!self.st.borrow().paint_logged).then(|| self.snapshot());
        let (changed, stroke) = {
            let mut guard = self.st.borrow_mut();
            let st = &mut *guard;
            let target = st.paint_target;
            let Some(pm) = st.paint.as_mut() else { return false };
            let Some(stroke) = pm.stroke.take() else { return false };
            let mut changed = false;
            let mut undo = Vec::new();
            for &k in &stroke.touched {
                let o = &pm.objects[k];
                let data = Arc::new(o.selector.serialize());
                let Some(obj) = st.objects.get_mut(o.object) else { continue };
                let painted = target.of_mut(obj);
                if *data != **painted {
                    undo.push((o.object, std::mem::replace(painted, data)));
                    changed = true;
                }
            }
            for (i, before) in undo {
                history(st, target).push(i, before);
            }
            (changed, stroke)
        };
        let commit_ms = ms(t);
        let tm = &stroke.times;
        let n = f64::from(tm.steps.max(1));
        eprintln!(
            "[nudl-gui] paint stroke: {} steps in {:.0} ms; paint {:.1} ms avg / {:.1} max, overlay {:.1} / {:.1}, event → frame {:.1} / {:.1} ({} frames), commit {commit_ms:.0} ms{}",
            tm.steps,
            ms(stroke.started),
            tm.paint.0 / n,
            tm.paint.1,
            tm.upload.0 / n,
            tm.upload.1,
            tm.frame.0 / f64::from(tm.frames.max(1)),
            tm.frame.1,
            tm.frames,
            if changed { "" } else { " (nothing changed)" },
        );
        if changed {
            if let Some(before) = before {
                self.st.borrow_mut().paint_logged = true;
                self.record_step(before);
            } else {
                // The session's step is taken: the project changed all the same.
                self.touch_scene();
            }
            self.st.borrow_mut().paint_changed_at = Some(Instant::now());
            self.refresh_brush();
            self.schedule_slice();
        }
        true
    }

    /// Undo (or redo) one painting step, in paint mode or not.
    pub(super) fn paint_undo(self: &Rc<Self>, redo: bool) {
        {
            let mut guard = self.st.borrow_mut();
            let st = &mut *guard;
            let target = st.paint_target;
            let objects = &st.objects;
            let current = |i: usize| objects.get(i).map(|o| target.of(o).clone()).unwrap_or_default();
            let h = match target {
                PaintTarget::Supports => &mut st.paint_history,
                PaintTarget::FuzzySkin => &mut st.fuzzy_history,
            };
            let step = if redo { h.redo(current) } else { h.undo(current) };
            let Some((i, data)) = step else { return };
            let Some(obj) = st.objects.get_mut(i) else { return };
            *target.of_mut(obj) = data.clone();
            if let Some(pm) = st.paint.as_mut()
                && let Some(o) = pm.objects.iter_mut().find(|o| o.object == i)
            {
                o.load(&data);
            }
            st.paint_changed_at = Some(Instant::now());
        }
        self.touch_scene();
        self.paint_upload();
        self.refresh_brush();
        self.schedule_slice();
        self.request_render();
    }

    /// Erases the painting of the objects being painted (one undo step each).
    pub(super) fn paint_clear(self: &Rc<Self>) {
        let before = (!self.st.borrow().paint_logged).then(|| self.snapshot());
        let changed = {
            let mut guard = self.st.borrow_mut();
            let st = &mut *guard;
            let target = st.paint_target;
            let Some(pm) = st.paint.as_mut() else { return };
            let mut changed = false;
            let mut undo = Vec::new();
            for o in &mut pm.objects {
                let Some(obj) = st.objects.get_mut(o.object) else { continue };
                let painted = target.of_mut(obj);
                if !painted.is_empty() {
                    undo.push((o.object, std::mem::take(painted)));
                    changed = true;
                }
                o.clear();
            }
            for (i, before) in undo {
                history(st, target).push(i, before);
            }
            if changed {
                st.paint_changed_at = Some(Instant::now());
            }
            changed
        };
        self.paint_upload();
        self.refresh_brush();
        if changed {
            if let Some(before) = before {
                self.st.borrow_mut().paint_logged = true;
                self.record_step(before);
            } else {
                self.touch_scene();
            }
            self.schedule_slice();
        }
        self.request_render();
    }

    /// The plate changed: the overlay follows objects that moved or
    /// turned; when objects came or went painting stops.
    pub(super) fn paint_plate_changed(&self) {
        let leave = {
            let st = self.st.borrow();
            let Some(pm) = st.paint.as_ref() else { return };
            pm.objects
                .iter()
                .zip(&pm.meshes)
                .any(|(o, m)| st.objects.get(o.object).is_none_or(|obj| !Arc::ptr_eq(&obj.mesh, m)))
        };
        if leave {
            self.paint_leave();
            return;
        }
        {
            let mut guard = self.st.borrow_mut();
            let st = &mut *guard;
            if let Some(pm) = st.paint.as_mut() {
                for o in &mut pm.objects {
                    o.set_affine(st.objects[o.object].world_affine());
                }
                pm.hover = None;
            }
        }
        self.paint_upload();
        self.paint_ring();
    }

    /// Objects came or went: undo steps refer to objects by position.
    pub(super) fn paint_forget_history(&self) {
        let mut st = self.st.borrow_mut();
        st.paint_history.clear();
        st.fuzzy_history.clear();
        drop(st);
        self.ui.set_can_undo(false);
        self.ui.set_can_redo(false);
    }

    /// Saves the plate as a project, asking where: a 3MF (geometry, painted
    /// supports, volumes, plates) or a `.bread` file, as the save panel
    /// says (the dialog offers both; the name's extension decides).
    pub(super) fn save_project(&self) {
        if let Some((objects, path)) = self.pick_project_path() {
            self.write_picked(objects, path);
        }
    }

    /// Where to save the project, asked (the file dialog: 3MF or `.bread`,
    /// the save panel's choice first), with its objects as they are.
    pub(super) fn pick_project_path(&self) -> Option<(Vec<nudl_model::Object>, std::path::PathBuf)> {
        let (objects, stem) = {
            let st = self.st.borrow();
            if st.objects.is_empty() {
                return None;
            }
            let name = st.project.clone().unwrap_or_else(|| plate_name(&st.objects));
            let stem = std::path::Path::new(&name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("proyecto")
                .to_owned();
            (st.objects.clone(), stem)
        };
        let strings = self.ui.global::<crate::Strings>();
        let (mf, bread) = (strings.get_project_filter().to_string(), strings.get_bread_filter().to_string());
        let kinds: [(&str, &str); 2] = if self.ui.global::<crate::ui::Project>().get_as_bread() {
            [(&bread, "bread"), (&mf, "3mf")]
        } else {
            [(&mf, "3mf"), (&bread, "bread")]
        };
        let path = crate::platform::project_path(&format!("{stem}.{}", kinds[0].1), &kinds)?;
        Some((objects, path))
    }

    /// Saves the project at `path` (picked): a `.bread` file or a 3MF, by
    /// its name. The save's token ([`App::save_begin`]).
    pub(super) fn write_picked(&self, objects: Vec<nudl_model::Object>, path: std::path::PathBuf) -> u64 {
        if nudl_model::bread::is_bread_file(&path) {
            self.write_bread(objects, path)
        } else {
            self.write_project(objects, path)
        }
    }

    /// Writes the project with its plates in the background ("Bambu Studio
    /// compatible": see [`project_meta`]) and says how it went.
    pub(super) fn write_project(&self, objects: Vec<nudl_model::Object>, path: std::path::PathBuf) -> u64 {
        // A screenshot run also reads it back, to check the round trip.
        let check = self.shots.borrow().is_some();
        let (plates, plate_of, layout, bambu, bed) = {
            let st = self.st.borrow();
            (
                st.plates.list.clone(),
                (0..objects.len()).map(|i| st.plate_of(i)).collect::<Vec<_>>(),
                st.layout(),
                st.saved.bambu_compatible,
                st.bed,
            )
        };
        // For Bambu Studio to open it as its own project: its settings,
        // from the profiles in use.
        let settings = bambu.then(|| nudl_gcode::export::project_settings_config(&self.effective(), bed.bambu_name()));
        // Bambu writes the machine's pause and template G-code beside its
        // marks (`custom_gcode_per_layer.xml`).
        let machine_gcodes = {
            let st = self.st.borrow();
            let text = |k: &str| st.profiles[0].str(k).unwrap_or("").to_owned();
            (text("machine_pause_gcode"), text("template_custom_gcode"))
        };
        // What the save holds, for the project to be unchanged after it.
        let at = self.st.borrow().history.mark();
        let token = self.save_begin();
        std::thread::spawn(move || {
            let t = Instant::now();
            let save = nudl_model::plates::SavePlates {
                layout,
                plates: &plates,
                plate_of: &plate_of,
                machine_gcodes: (machine_gcodes.0.as_str(), machine_gcodes.1.as_str()),
            };
            let res = save_project_file(&objects, &save, settings.as_deref(), &path);
            let took = ms(t);
            if check && res.is_ok() {
                let same = nudl_model::load_objects(&path, [128.0, 128.0]).is_ok_and(|back| {
                    back.len() == objects.len()
                        && back.iter().zip(&objects).all(|(b, o)| {
                            b.mesh.faces().len() == o.mesh.faces().len()
                                && b.support_paint.strings() == o.support_paint.strings()
                                && b.fuzzy_paint.strings() == o.fuzzy_paint.strings()
                                && b.volumes.len() == o.volumes.len()
                                && b.volumes.iter().zip(o.volumes.iter()).all(|(x, y)| x.kind == y.kind && x.settings == y.settings)
                        })
                });
                eprintln!(
                    "[nudl-gui] project read back: {}",
                    if same { "same faces, painting and volumes" } else { "DIFFERS" }
                );
            }
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| {
                    if res.is_ok() {
                        app.project_saved(at, token);
                        app.note_recent(&path);
                    } else {
                        app.save_failed(token);
                    }
                    let text = match res {
                        Ok(()) => {
                            eprintln!("[nudl-gui] project saved: {} in {took:.0} ms", path.display());
                            // No file dialog on Android: the project is shared from
                            // the app's folder.
                            #[cfg(target_os = "android")]
                            if let Some(note) = std::fs::read(&path).ok().and_then(|bytes| {
                                crate::platform::share_package(&bytes, path.file_name().and_then(|n| n.to_str()).unwrap_or("project.3mf"))
                            }) {
                                app.tell_saved(note);
                                return;
                            }
                            Ok(format!("{}{}", app.ui.global::<crate::Strings>().get_project_saved(), path.display()))
                        }
                        Err(e) => Err(format!("{}{e}", app.ui.global::<crate::Strings>().get_project_not_saved())),
                    };
                    app.tell_saved(text);
                });
            });
        });
        token
    }

    // ---------- Screenshots (--screenshot) ----------

    /// Starts painting the middle object of the plate (the only one, on a
    /// plate of one), framed; `whole`: every object (nothing selected).
    pub(super) fn paint_shots_begin(self: &Rc<Self>, whole: bool) {
        self.ui.set_show_paths(false);
        self.ui.set_colour_by_filament(false);
        let n = self.st.borrow().objects.len();
        let i = usize::from(n > 1);
        self.select(if whole { None } else { Some(i) });
        self.paint_enter();
        let (lo, hi) = {
            let st = self.st.borrow();
            let w = &st.world[i];
            (w.min, w.max)
        };
        let v = |a: [f64; 3]| glam::Vec3::new(a[0] as f32, a[1] as f32, a[2] as f32);
        *self.camera.borrow_mut() = crate::camera::OrbitCamera::framing(v(lo), v(hi));
        self.paint_ring();
        self.request_render();
    }

    /// Where a world point shows in the view (logical pixels).
    fn screen_of(&self, p: glam::Vec3) -> Option<(f32, f32)> {
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let clip = self.camera.borrow().view_proj(w / h.max(1.0)) * p.extend(1.0);
        (clip.w > 0.0).then(|| ((clip.x / clip.w + 1.0) * 0.5 * w, (1.0 - clip.y / clip.w) * 0.5 * h))
    }

    /// Paints as a user would, through the mouse path: an enforcer stroke
    /// across the object, a blocker stroke (right button) lower down and a
    /// short erase (Shift) through the first one, then leaves the ring on
    /// the model.
    pub(super) fn paint_script(self: &Rc<Self>) {
        let Some(i) = self.script_object() else { return };
        let enforce = self.script_line(i, 0.55);
        self.script_stroke(0, false, &enforce);
        self.script_stroke(2, false, &self.script_line(i, 0.3));
        let mid = enforce.len() / 2;
        if enforce.len() > 8 {
            self.script_stroke(0, true, &enforce[mid - 2..mid + 2]);
        }
        self.script_hover(i, 0.75);
    }

    /// The object a painting script paints: the middle one (the only one on
    /// a plate of one).
    pub(super) fn script_object(&self) -> Option<usize> {
        self.st.borrow().paint.as_ref().and_then(|pm| {
            let k = usize::from(pm.objects.len() > 1);
            pm.objects.get(k).map(|o| o.object)
        })
    }

    /// Object `i`'s point at `fx` of its width, `fz` of its height, in the
    /// middle of its depth.
    fn script_at(&self, i: usize, fx: f64, fz: f64) -> glam::Vec3 {
        let st = self.st.borrow();
        let (lo, hi) = (st.world[i].min, st.world[i].max);
        glam::Vec3::new(
            (lo[0] + (hi[0] - lo[0]) * fx) as f32,
            ((lo[1] + hi[1]) * 0.5) as f32,
            (lo[2] + (hi[2] - lo[2]) * fz) as f32,
        )
    }

    /// The part on the model of a line across object `i` at `fz` of its
    /// height, in steps of 3 px.
    pub(super) fn script_line(&self, i: usize, fz: f64) -> Vec<(f32, f32)> {
        let (a, b) = (self.script_at(i, 0.05, fz), self.script_at(i, 0.95, fz));
        let (Some(pa), Some(pb)) = (self.screen_of(a), self.screen_of(b)) else { return Vec::new() };
        let n = (((pb.0 - pa.0).hypot(pb.1 - pa.1)) / 3.0).ceil().max(1.0) as usize;
        let pts: Vec<(f32, f32)> = (0..=n)
            .map(|k| (pa.0 + (pb.0 - pa.0) * k as f32 / n as f32, pa.1 + (pb.1 - pa.1) * k as f32 / n as f32))
            .collect();
        let hits = |p: &(f32, f32)| {
            let st = self.st.borrow();
            st.paint.as_ref().is_some_and(|pm| paint::pick(&pm.objects, self.view_ray(p.0, p.1)).is_some())
        };
        let (Some(first), Some(last)) = (pts.iter().position(hits), pts.iter().rposition(hits)) else { return Vec::new() };
        pts[first..=last].to_vec()
    }

    /// A drag along `pts` with `button` (0 left, 2 right), Shift held or not.
    pub(super) fn script_stroke(self: &Rc<Self>, button: i32, shift: bool, pts: &[(f32, f32)]) {
        let shift = super::gizmo_input::Keys { shift, ctrl: false };
        let Some(&(x0, y0)) = pts.first() else { return };
        self.pointer(0, button, x0, y0, shift);
        for &(x, y) in &pts[1..] {
            self.pointer(2, button, x, y, shift);
            self.render_now();
        }
        let &(x1, y1) = pts.last().unwrap_or(&(x0, y0));
        self.pointer(1, button, x1, y1, shift);
    }

    /// The mouse over object `i` at `fz` of its height (the brush's ring).
    pub(super) fn script_hover(self: &Rc<Self>, i: usize, fz: f64) {
        if let Some(p) = self.screen_of(self.script_at(i, 0.5, fz)) {
            self.pointer(3, 0, p.0, p.1, super::gizmo_input::Keys::default());
        }
    }
}

/// The namespace of nudl's own model metadata (`nudl:`).
const NUDL_NAMESPACE: &str = "https://nudl.synrgs.tech/3mf/2026";

/// Saves the project with what it says beside its objects (no private
/// data): nudl's version always (`nudl:Version`, so nudl knows the file is
/// its own); "Bambu Studio compatible" (`settings`, its
/// `project_settings.config`) Bambu Studio's `Application` and 3MF version
/// too, so Bambu Studio opens it as its own project, plates included;
/// otherwise `Application` says nudl.
pub(super) fn save_project_file(
    objects: &[nudl_model::Object],
    plates: &nudl_model::plates::SavePlates<'_>,
    settings: Option<&[u8]>,
    path: &std::path::Path,
) -> Result<(), nudl_model::SaveError> {
    use nudl_gcode::export::{BAMBU_3MF_VERSION, BAMBU_APPLICATION, BAMBU_NAMESPACE};
    let version = env!("CARGO_PKG_VERSION");
    let nudl_app = format!("nudl-{version}");
    let mut metadata = vec![("Application", if settings.is_some() { BAMBU_APPLICATION } else { nudl_app.as_str() })];
    let mut namespaces = vec![("nudl", NUDL_NAMESPACE)];
    if settings.is_some() {
        metadata.push(("BambuStudio:3mfVersion", BAMBU_3MF_VERSION));
        namespaces.push(("BambuStudio", BAMBU_NAMESPACE));
    }
    metadata.push(("nudl:Version", version));
    let files: Vec<(&str, &[u8])> = settings.map(|s| ("Metadata/project_settings.config", s)).into_iter().collect();
    let meta = nudl_model::ProjectMeta { metadata: &metadata, namespaces: &namespaces, files: &files };
    nudl_model::save_project_meta(objects, Some(plates), &meta, path)
}
