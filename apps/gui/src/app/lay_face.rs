//! Lay on face (F, the tool bar's button, the phone's object sheet): Bambu's
//! flatten gizmo (`GLGizmoFlatten`, its default "Convex hull" mode,
//! `nudl_model::flatten`). With the mouse over an object its hull's flat
//! faces show in Bambu's colour, the one under the mouse orange; a click
//! lays that face on the bed. Hover and click go through [`App::lay_target`],
//! so the face shown is the face laid down. A touch screen has no hover: a
//! tap lays the face under the finger at once.

use std::rc::Rc;
use std::sync::{Arc, Weak};

use nudl_model::flatten::{FLATTEN_COLOR, FLATTEN_HOVER_COLOR, FlattenHull, FlattenPlane, pick_plane};
use sc_mesh_core::IndexedMesh;

use super::App;
use crate::render::Vertex;

/// The object whose faces show and the face under the mouse.
#[derive(Clone, Debug)]
pub(super) struct LayHover {
    object: usize,
    plane: Option<usize>,
    planes: Arc<Vec<FlattenPlane>>,
}

/// Hulls by mesh (copies share theirs) and the faces of the placements
/// last asked for.
#[derive(Debug, Default)]
pub(super) struct LayPlanes {
    hulls: Vec<(Weak<IndexedMesh>, Arc<FlattenHull>)>,
    planes: Vec<MadePlanes>,
}

/// An object's faces: its mesh, its rotation and scale (bits), the faces.
type MadePlanes = (Weak<IndexedMesh>, [[u64; 3]; 4], Arc<Vec<FlattenPlane>>);

/// How many objects' faces stay made.
const KEPT: usize = 8;

impl LayPlanes {
    fn planes(&mut self, mesh: &Arc<IndexedMesh>, placement: &nudl_model::Placement) -> Arc<Vec<FlattenPlane>> {
        let key = [
            placement.rotation[0].map(f64::to_bits),
            placement.rotation[1].map(f64::to_bits),
            placement.rotation[2].map(f64::to_bits),
            placement.scale.map(f64::to_bits),
        ];
        let same = |w: &Weak<IndexedMesh>| std::ptr::eq(w.as_ptr(), Arc::as_ptr(mesh));
        if let Some((_, _, p)) = self.planes.iter().find(|(w, k, _)| same(w) && *k == key) {
            return Arc::clone(p);
        }
        self.hulls.retain(|(w, _)| w.strong_count() > 0);
        let hull = match self.hulls.iter().find(|(w, _)| same(w)) {
            Some((_, h)) => Arc::clone(h),
            None => {
                let t = std::time::Instant::now();
                let h = Arc::new(FlattenHull::new(mesh));
                eprintln!(
                    "[nudl-gui] lay on face: hull of {} vertices in {:.1} ms",
                    mesh.vertices().len(),
                    t.elapsed().as_secs_f64() * 1000.0
                );
                self.hulls.push((Arc::downgrade(mesh), Arc::clone(&h)));
                if self.hulls.len() > KEPT {
                    self.hulls.remove(0);
                }
                h
            }
        };
        let planes = Arc::new(hull.planes(placement));
        self.planes.push((Arc::downgrade(mesh), key, Arc::clone(&planes)));
        if self.planes.len() > KEPT {
            self.planes.remove(0);
        }
        planes
    }
}

impl App {
    /// Object `i` from its mesh's frame to bed space, as the view draws it
    /// (no slide).
    fn lay_affine(&self, i: usize) -> Option<[[f64; 4]; 3]> {
        let st = self.st.borrow();
        let (o, w) = (st.objects.get(i)?, st.world.get(i)?);
        let a = crate::geometry::instance_affine(o, w, [0.0; 3]);
        Some(a.map(|r| r.map(f64::from)))
    }

    /// Object `i`'s faces to lie on.
    fn lay_planes_of(&self, i: usize) -> Option<Arc<Vec<FlattenPlane>>> {
        let mut st = self.st.borrow_mut();
        let st = &mut *st;
        let o = st.objects.get(i)?;
        Some(st.lay_planes.planes(&o.mesh, &o.placement))
    }

    /// What is under `(x, y)`: the object hit, else the object whose faces
    /// show while the ray still meets one of them (a hull reaches past its
    /// model), and the face the ray meets.
    fn lay_target(&self, x: f32, y: f32) -> Option<LayHover> {
        let ray = self.view_ray(x, y);
        let (o, d) = (ray.origin, ray.dir);
        let (origin, dir) = ([o.x, o.y, o.z].map(f64::from), [d.x, d.y, d.z].map(f64::from));
        let face = |i: usize| -> Option<(Arc<Vec<FlattenPlane>>, Option<usize>)> {
            let planes = self.lay_planes_of(i)?;
            let affine = self.lay_affine(i)?;
            let plane = pick_plane(&planes, &affine, origin, dir);
            Some((planes, plane))
        };
        if let Some((i, _, _)) = self.pick(x, y) {
            let (planes, plane) = face(i)?;
            return Some(LayHover { object: i, plane, planes });
        }
        let shown = self.st.borrow().lay_hover.as_ref().map(|h| h.object)?;
        let (planes, plane) = face(shown)?;
        plane.map(|p| LayHover { object: shown, plane: Some(p), planes })
    }

    /// The mouse moved in lay mode: the faces of what is under it show.
    pub(super) fn lay_hover(&self, x: f32, y: f32) {
        let hover = self.lay_target(x, y);
        let changed = {
            let mut st = self.st.borrow_mut();
            let key = |h: &Option<LayHover>| h.as_ref().map(|h| (h.object, h.plane, Arc::as_ptr(&h.planes)));
            let changed = key(&st.lay_hover) != key(&hover);
            st.lay_hover = hover;
            changed
        };
        if changed {
            self.request_render();
        }
    }

    /// Nothing shows any more (lay mode left or entered).
    pub(super) fn lay_leave_hover(&self) {
        if self.st.borrow_mut().lay_hover.take().is_some() {
            self.request_render();
        }
    }

    /// A click (a tap) in lay mode: the face under it goes down, its object
    /// selected, and lay mode ends. On an object but off its faces nothing
    /// happens (Bambu's picking finds no face there either).
    pub(super) fn lay_click(self: &Rc<Self>, x: f32, y: f32) {
        let Some(LayHover { object, plane: Some(p), planes }) = self.lay_target(x, y) else { return };
        {
            let mut st = self.st.borrow_mut();
            st.lay_mode = false;
            st.lay_hover = None;
            st.multi = false;
            st.selection = vec![object];
        }
        self.ui.set_lay_mode(false);
        let plane = planes[p].clone();
        self.edit_main(|o| {
            let n = plane.lay_normal(&o.placement);
            o.lay_on_face(n);
        });
    }

    /// Before a frame: the faces to fill, when lay mode shows some.
    pub(super) fn lay_frame(&self) {
        let shown = {
            let st = self.st.borrow();
            st.lay_mode.then(|| st.lay_hover.clone()).flatten()
        };
        let Some(h) = shown.filter(|_| !self.ui.get_show_paths()) else {
            self.renderer.borrow_mut().set_flatten(None);
            return;
        };
        let (Some(affine), Some(planes)) = (self.lay_affine(h.object), self.lay_planes_of(h.object)) else {
            self.renderer.borrow_mut().set_flatten(None);
            return;
        };
        // The object turned since (an undo): its faces now, none hovered
        // until the mouse moves.
        let plane = h.plane.filter(|_| Arc::ptr_eq(&planes, &h.planes));
        let key = {
            use std::hash::{Hash, Hasher};
            let mut s = std::collections::hash_map::DefaultHasher::new();
            (h.object, plane, Arc::as_ptr(&planes) as usize).hash(&mut s);
            for r in affine {
                r.map(f64::to_bits).hash(&mut s);
            }
            s.finish()
        };
        self.renderer.borrow_mut().set_flatten(Some((key, &|| lay_mesh(&planes, plane, &affine))));
    }
}

/// The faces as triangle fans in bed space (Bambu's `push_triangle(0, i,
/// i + 1)`), each in Bambu's colour, the hovered one orange.
fn lay_mesh(planes: &[FlattenPlane], hovered: Option<usize>, affine: &[[f64; 4]; 3]) -> (Vec<Vertex>, Vec<u32>) {
    let rgba = |c: [f32; 4]| c.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8);
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (i, p) in planes.iter().enumerate() {
        let color = rgba(if hovered == Some(i) { FLATTEN_HOVER_COLOR } else { FLATTEN_COLOR });
        let base = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
        for v in &p.outline {
            let w = [0, 1, 2].map(|r| (affine[r][0] * v[0] + affine[r][1] * v[1] + affine[r][2] * v[2] + affine[r][3]) as f32);
            vertices.push(Vertex { pos: w, color });
        }
        let n = u32::try_from(p.outline.len()).unwrap_or(0);
        for k in 1..n.saturating_sub(1) {
            indices.extend_from_slice(&[base, base + k, base + k + 1]);
        }
    }
    (vertices, indices)
}

impl App {
    /// The spot on screen over the middle of object `i`'s face `p`
    /// (screenshot runs), or `None` when it is off the view.
    pub(super) fn lay_face_spot(&self, i: usize, p: usize) -> Option<(f32, f32)> {
        let planes = self.lay_planes_of(i)?;
        let affine = self.lay_affine(i)?;
        let plane = planes.get(p)?;
        let n = plane.outline.len() as f64;
        let c = plane.outline.iter().fold([0.0; 3], |a, v| [a[0] + v[0], a[1] + v[1], a[2] + v[2]]).map(|v| v / n);
        let w = [0, 1, 2].map(|r| (affine[r][0] * c[0] + affine[r][1] * c[1] + affine[r][2] * c[2] + affine[r][3]) as f32);
        crate::pick::project(
            &self.camera.borrow(),
            glam::Vec3::from(w),
            self.ui.get_vp_width(),
            self.ui.get_vp_height(),
        )
    }

    /// Object `i`'s faces, largest first (screenshot runs).
    pub(super) fn lay_faces(&self, i: usize) -> Vec<FlattenPlane> {
        self.lay_planes_of(i).map(|p| p.as_ref().clone()).unwrap_or_default()
    }

    /// The face under the mouse now, if any (screenshot runs).
    pub(super) fn lay_hovered(&self) -> Option<(usize, usize)> {
        let st = self.st.borrow();
        st.lay_hover.as_ref().and_then(|h| h.plane.map(|p| (h.object, p)))
    }
}
