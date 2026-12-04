//! Lay on face (F, the tool bar's button, the phone's object sheet): Bambu's
//! flatten gizmo (`GLGizmoFlatten`, its default "Convex hull" mode,
//! `nudl_model::flatten`). As soon as lay mode starts the faces of the
//! selected objects (none selected: every object on the active plate) show
//! in Bambu's colour, as Bambu shows every plane while its gizmo is open;
//! their hulls are made then, not at the first click. The mouse over
//! another object shows its faces too, and the face under the mouse is
//! orange. A click (a tap: a touch screen has no hover) lays the face under
//! it on the bed. Hover and click go through [`App::lay_target`], so the
//! face shown is the face laid down.

use std::rc::Rc;
use std::sync::{Arc, Weak};

use nudl_model::flatten::{FLATTEN_COLOR, FLATTEN_HOVER_COLOR, FlattenHull, FlattenPlane, pick_plane};
use sc_mesh_core::IndexedMesh;

use super::App;
use crate::render::Vertex;

/// The object under the mouse (or whose face is), its faces and the face
/// under the mouse.
#[derive(Clone, Debug)]
pub(super) struct LayHover {
    object: usize,
    plane: Option<usize>,
    planes: Arc<Vec<FlattenPlane>>,
}

/// Lay mode's objects and the faces made for them: hulls by mesh (copies
/// share theirs) and faces by mesh and placement. Started afresh with each
/// lay mode.
#[derive(Debug, Default)]
pub(super) struct LayPlanes {
    /// The objects whose faces show from the start, with their meshes (an
    /// index whose object changed since shows nothing).
    shown: Vec<(usize, Weak<IndexedMesh>)>,
    hulls: Vec<(Weak<IndexedMesh>, Arc<FlattenHull>)>,
    planes: Vec<MadePlanes>,
}

/// An object's faces: its mesh, its rotation and scale (bits), the faces.
type MadePlanes = (Weak<IndexedMesh>, [[u64; 3]; 4], Arc<Vec<FlattenPlane>>);

fn same_mesh(w: &Weak<IndexedMesh>, mesh: &Arc<IndexedMesh>) -> bool {
    std::ptr::eq(w.as_ptr(), Arc::as_ptr(mesh))
}

impl LayPlanes {
    fn planes(&mut self, mesh: &Arc<IndexedMesh>, placement: &nudl_model::Placement) -> Arc<Vec<FlattenPlane>> {
        let key = [
            placement.rotation[0].map(f64::to_bits),
            placement.rotation[1].map(f64::to_bits),
            placement.rotation[2].map(f64::to_bits),
            placement.scale.map(f64::to_bits),
        ];
        if let Some((_, _, p)) = self.planes.iter().find(|(w, k, _)| same_mesh(w, mesh) && *k == key) {
            return Arc::clone(p);
        }
        let hull = match self.hulls.iter().find(|(w, _)| same_mesh(w, mesh)) {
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
                h
            }
        };
        let planes = Arc::new(hull.planes(placement));
        // Faces of a placement no longer anyone's (an undo) go.
        self.planes.retain(|(w, _, _)| w.strong_count() > 0);
        self.planes.push((Arc::downgrade(mesh), key, Arc::clone(&planes)));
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

    /// The objects whose faces show: those shown from the start (still the
    /// same objects) and the one under the mouse.
    fn lay_shown(&self) -> Vec<usize> {
        let st = self.st.borrow();
        let mut out: Vec<usize> = st
            .lay_planes
            .shown
            .iter()
            .filter(|(i, w)| st.objects.get(*i).is_some_and(|o| same_mesh(w, &o.mesh)))
            .map(|(i, _)| *i)
            .collect();
        if let Some(h) = &st.lay_hover
            && !out.contains(&h.object)
            && h.object < st.objects.len()
        {
            out.push(h.object);
        }
        out
    }

    /// Lay mode started: the selected objects' faces (none selected: the
    /// active plate's objects) show now, their hulls made now.
    pub(super) fn lay_start(&self) {
        {
            let mut st = self.st.borrow_mut();
            let shown = if st.selection.is_empty() { st.objects_on(st.plates.active) } else { st.selection.clone() };
            let shown = shown
                .into_iter()
                .filter_map(|i| st.objects.get(i).map(|o| (i, Arc::downgrade(&o.mesh))))
                .collect();
            st.lay_hover = None;
            st.lay_planes = LayPlanes { shown, ..LayPlanes::default() };
        }
        for i in self.lay_shown() {
            let _ = self.lay_planes_of(i);
        }
        self.request_render();
    }

    /// Lay mode ended: nothing shows, the hulls go.
    pub(super) fn lay_stop(&self) {
        {
            let mut st = self.st.borrow_mut();
            st.lay_hover = None;
            st.lay_planes = LayPlanes::default();
        }
        self.request_render();
    }

    /// What is under `(x, y)`: the nearest face the ray crosses among the
    /// faces shown and those of the object hit (a hull reaches past its
    /// model); else the object hit, with no face.
    fn lay_target(&self, x: f32, y: f32) -> Option<LayHover> {
        let ray = self.view_ray(x, y);
        let (o, d) = (ray.origin, ray.dir);
        let (origin, dir) = ([o.x, o.y, o.z].map(f64::from), [d.x, d.y, d.z].map(f64::from));
        let hit = self.pick(x, y).map(|(i, _, _)| i);
        let mut candidates = self.lay_shown();
        if let Some(i) = hit.filter(|i| !candidates.contains(i)) {
            candidates.push(i);
        }
        let mut best: Option<(f64, LayHover)> = None;
        for i in candidates {
            let (Some(planes), Some(affine)) = (self.lay_planes_of(i), self.lay_affine(i)) else { continue };
            if let Some((p, t)) = pick_plane(&planes, &affine, origin, dir)
                && best.as_ref().is_none_or(|(bt, _)| t < *bt)
            {
                best = Some((t, LayHover { object: i, plane: Some(p), planes }));
            }
        }
        if let Some((_, h)) = best {
            return Some(h);
        }
        let i = hit?;
        Some(LayHover { object: i, plane: None, planes: self.lay_planes_of(i)? })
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

    /// The face under the mouse no longer is (screenshot runs on the phone).
    pub(super) fn lay_leave_hover(&self) {
        if self.st.borrow_mut().lay_hover.take().is_some() {
            self.request_render();
        }
    }

    /// A click (a tap) in lay mode: the face under it goes down, its object
    /// selected, and lay mode ends. Off every face nothing happens (Bambu's
    /// picking finds no face there either).
    pub(super) fn lay_click(self: &Rc<Self>, x: f32, y: f32) {
        let Some(LayHover { object, plane: Some(p), planes }) = self.lay_target(x, y) else { return };
        {
            let mut st = self.st.borrow_mut();
            st.lay_mode = false;
            st.multi = false;
            st.selection = vec![object];
        }
        self.ui.set_lay_mode(false);
        self.lay_stop();
        let plane = planes[p].clone();
        self.edit_main(|o| {
            let n = plane.lay_normal(&o.placement);
            o.lay_on_face(n);
        });
    }

    /// Before a frame: the faces to fill, while lay mode is on.
    pub(super) fn lay_frame(&self) {
        let on = self.st.borrow().lay_mode && !self.ui.get_show_paths();
        if !on {
            self.renderer.borrow_mut().set_flatten(None);
            return;
        }
        let hover = self.st.borrow().lay_hover.clone();
        let mut drawn: Vec<DrawnFaces> = Vec::new();
        let mut key = std::collections::hash_map::DefaultHasher::new();
        for i in self.lay_shown() {
            let (Some(planes), Some(affine)) = (self.lay_planes_of(i), self.lay_affine(i)) else { continue };
            // The object turned since (an undo): its faces now, none hovered
            // until the mouse moves.
            let plane = hover
                .as_ref()
                .filter(|h| h.object == i && Arc::ptr_eq(&planes, &h.planes))
                .and_then(|h| h.plane);
            {
                use std::hash::Hash;
                (i, plane, Arc::as_ptr(&planes) as usize).hash(&mut key);
                for r in affine {
                    r.map(f64::to_bits).hash(&mut key);
                }
            }
            drawn.push((planes, plane, affine));
        }
        if drawn.is_empty() {
            self.renderer.borrow_mut().set_flatten(None);
            return;
        }
        let key = std::hash::Hasher::finish(&key);
        self.renderer.borrow_mut().set_flatten(Some((key, &|| lay_mesh(&drawn))));
    }
}

/// An object's faces drawn: the faces, the one hovered, mesh to bed space.
type DrawnFaces = (Arc<Vec<FlattenPlane>>, Option<usize>, [[f64; 4]; 3]);

/// The faces as triangle fans in bed space (Bambu's `push_triangle(0, i,
/// i + 1)`), each in Bambu's colour, the hovered one orange.
fn lay_mesh(objects: &[DrawnFaces]) -> (Vec<Vertex>, Vec<u32>) {
    let rgba = |c: [f32; 4]| c.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8);
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (planes, hovered, affine) in objects {
        for (i, p) in planes.iter().enumerate() {
            let color = rgba(if *hovered == Some(i) { FLATTEN_HOVER_COLOR } else { FLATTEN_COLOR });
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
