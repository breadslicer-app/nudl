//! Support painting, the data side: Bambu Studio's "Support painting" gizmo
//! (`GLGizmoFdmSupports`, `GLGizmoPainterBase`, `TriangleSelectorGUI`,
//! 02.07.01.62) on nudl's plate. The window side (mouse, keys, the panel) is
//! `app/paint_mode.rs`.
//!
//! - [`Geometry`]: an object's mesh welded (as Bambu's `TriangleMesh` is) and
//!   a BVH to pick on it, built once per mesh and shared by its copies.
//! - [`ObjectPaint`]: one object's `TriangleSelector`, its mesh-to-bed
//!   transform and the paint overlay in chunks of [`CHUNK`] faces: a brush
//!   rebuilds only the chunks whose faces it touched.
//! - [`stroke_samples`] / [`simplify_hits`]: Bambu's
//!   `get_projected_mouse_positions` (a sample every pixel between two mouse
//!   events, so a fast stroke leaves no gaps).
//! - [`History`]: undo and redo, one entry per stroke, fill or clear.

use std::collections::HashMap;
use std::sync::Arc;

use glam::Vec3;
use nudl_model::nudl_paint::{Affine, ClippingPlane, Cursor, CursorKind, PaintData, State, TriangleSelector};
use rayon::prelude::*;
use sc_mesh_core::IndexedMesh;

use crate::pick::Ray;
use crate::render::Vertex;

/// Bambu's brush radius limits and wheel step (`GLGizmoPainterBase.hpp`), mm.
pub(crate) const RADIUS_MIN: f32 = 0.4;
pub(crate) const RADIUS_MAX: f32 = 8.0;
pub(crate) const RADIUS_STEP: f32 = 0.2;
/// Bambu's starting radius (`m_cursor_radius`), mm.
pub(crate) const RADIUS_DEFAULT: f32 = 1.0;
/// Smart fill: Bambu's starting angle (`DEFAULT_FILL_ANGLE`), wheel step and
/// limits, degrees.
pub(crate) const FILL_ANGLE_DEFAULT: f32 = 30.0;
pub(crate) const FILL_ANGLE_STEP: f32 = 1.0;
pub(crate) const FILL_ANGLE_MAX: f32 = 90.0;

/// Faces per overlay chunk: what one brush step re-uploads at least.
pub(crate) const CHUNK: usize = 2048;
/// Strokes, fills and clears kept for undo.
const HISTORY: usize = 100;

/// Bambu's `TriangleSelectorGUI::enforcers_color` (0.627, 0.627, 0.827).
const ENFORCER: [u8; 4] = [160, 160, 211, 255];
/// Bambu's `blockers_color` (0.823, 0.627, 0.627).
const BLOCKER: [u8; 4] = [210, 160, 160, 255];
/// `get_seed_fill_color`: the colour under a smart fill's hover, x 1.25.
const ENFORCER_HOVER: [u8; 4] = [200, 200, 255, 255];
const BLOCKER_HOVER: [u8; 4] = [255, 200, 200, 255];
const NONE_HOVER: [u8; 4] = [255, 255, 255, 255];

/// What the left button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    /// Bambu's circle brush: paints what faces the camera in a cylinder
    /// along the view.
    Circle,
    /// Bambu's sphere brush: everything within the ball, also round the back.
    Sphere,
    /// Bambu's smart fill: the region reached across edges under the angle.
    Fill,
}

impl Tool {
    pub(crate) fn from_index(i: i32) -> Self {
        match i {
            1 => Self::Sphere,
            2 => Self::Fill,
            _ => Self::Circle,
        }
    }

    pub(crate) fn index(self) -> i32 {
        match self {
            Self::Circle => 0,
            Self::Sphere => 1,
            Self::Fill => 2,
        }
    }

    pub(crate) fn cursor(self) -> Option<CursorKind> {
        match self {
            Self::Circle => Some(CursorKind::Circle),
            Self::Sphere => Some(CursorKind::Sphere),
            Self::Fill => None,
        }
    }
}

/// What the brush paints: Bambu's support painting gizmo or its fuzzy skin
/// one (`GLGizmoFuzzySkin`), each on its own painting of the object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PaintTarget {
    #[default]
    Supports,
    FuzzySkin,
}

impl PaintTarget {
    /// The object's painting this target edits.
    pub(crate) fn of(self, o: &nudl_model::Object) -> &Arc<PaintData> {
        match self {
            Self::Supports => &o.support_paint,
            Self::FuzzySkin => &o.fuzzy_paint,
        }
    }

    pub(crate) fn of_mut(self, o: &mut nudl_model::Object) -> &mut Arc<PaintData> {
        match self {
            Self::Supports => &mut o.support_paint,
            Self::FuzzySkin => &mut o.fuzzy_paint,
        }
    }

    /// The state a press paints: support painting as the brush says
    /// ([`Brush::state_for`]); fuzzy skin is added with the left button and
    /// removed with the right one (`get_right_button_state_type`: none) or
    /// Shift.
    pub(crate) fn state_for(self, brush: &Brush, button: i32, erase: bool) -> State {
        match self {
            Self::Supports => brush.state_for(button, erase),
            Self::FuzzySkin if erase || button != 0 => State::NONE,
            Self::FuzzySkin => State::ENFORCER,
        }
    }
}

/// The brush's settings, kept while the app runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Brush {
    pub(crate) tool: Tool,
    pub(crate) radius: f32,
    pub(crate) fill_angle: f32,
    /// Bambu's `m_highlight_by_angle_threshold_deg`: faces turned down
    /// within this angle of straight down are highlighted (0: none).
    pub(crate) overhang_deg: f32,
    /// Bambu's "On overhangs only": paint only the highlighted faces.
    pub(crate) overhangs_only: bool,
    /// The left button blocks (and the right one enforces).
    pub(crate) left_blocks: bool,
}

impl Default for Brush {
    fn default() -> Self {
        Self {
            tool: Tool::Circle,
            radius: RADIUS_DEFAULT,
            fill_angle: FILL_ANGLE_DEFAULT,
            overhang_deg: 0.0,
            overhangs_only: false,
            left_blocks: false,
        }
    }
}

impl Brush {
    /// The angle `select_patch` and the smart fill limit painting to.
    pub(crate) fn paint_limit_deg(&self) -> f32 {
        if self.overhangs_only { self.overhang_deg } else { 0.0 }
    }

    /// The state a press paints: `button` 0 left, else right; `erase` with
    /// Shift.
    pub(crate) fn state_for(&self, button: i32, erase: bool) -> State {
        if erase {
            return State::NONE;
        }
        if (button == 0) != self.left_blocks { State::ENFORCER } else { State::BLOCKER }
    }

    /// The highlight's world normal Z threshold (`mm_gouraud`'s
    /// `slope.normal_z`), `None` when off.
    pub(crate) fn slope_normal_z(&self) -> Option<f32> {
        (self.overhang_deg > 0.0).then(|| -self.overhang_deg.to_radians().cos())
    }
}

// ---------- Geometry and picking ----------

#[derive(Clone, Copy, Debug)]
struct Node {
    lo: [f32; 3],
    hi: [f32; 3],
    /// Leaf: first entry of `order`; inner: the right child's offset from
    /// this node (the left child is the next node).
    a: u32,
    /// Faces in a leaf, 0 for an inner node.
    n: u32,
}

/// A bounding volume hierarchy over a mesh's faces (median split on the
/// longest axis of the centroids).
#[derive(Debug, Default)]
struct Bvh {
    nodes: Vec<Node>,
    order: Vec<u32>,
}

const LEAF: usize = 4;

type Bounds = ([f32; 3], [f32; 3]);

impl Bvh {
    fn build(v: &[[f32; 3]], f: &[[u32; 3]]) -> Self {
        let boxes: Vec<Bounds> = f
            .par_iter()
            .with_min_len(4096)
            .map(|t| {
                let [a, b, c] = t.map(|i| v[i as usize]);
                (
                    [0, 1, 2].map(|k| a[k].min(b[k]).min(c[k])),
                    [0, 1, 2].map(|k| a[k].max(b[k]).max(c[k])),
                )
            })
            .collect();
        let mut order: Vec<u32> = (0..u32::try_from(f.len()).unwrap_or(u32::MAX)).collect();
        let nodes = if order.is_empty() { Vec::new() } else { build_rec(&mut order, 0, &boxes) };
        Self { nodes, order }
    }

    /// The nearest face `ray` (origin `o`, direction `d`) crosses, and the
    /// ray parameter there.
    fn raycast(&self, v: &[[f32; 3]], f: &[[u32; 3]], o: [f32; 3], d: [f32; 3]) -> Option<(usize, f32)> {
        if self.nodes.is_empty() {
            return None;
        }
        let inv = d.map(|x| 1.0 / x);
        let mut best = None;
        let mut tmax = f32::INFINITY;
        let mut stack: Vec<usize> = Vec::with_capacity(64);
        stack.push(0);
        while let Some(ni) = stack.pop() {
            let node = self.nodes[ni];
            if !slab(&node, o, inv, tmax) {
                continue;
            }
            if node.n > 0 {
                let (a, n) = (node.a as usize, node.n as usize);
                for &fi in &self.order[a..a + n] {
                    let [p, q, r] = f[fi as usize].map(|i| v[i as usize]);
                    if let Some(t) = tri_hit(o, d, p, q, r)
                        && t < tmax
                    {
                        tmax = t;
                        best = Some((fi as usize, t));
                    }
                }
            } else {
                stack.push(ni + node.a as usize);
                stack.push(ni + 1);
            }
        }
        best
    }
}

fn build_rec(order: &mut [u32], first: usize, boxes: &[Bounds]) -> Vec<Node> {
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    let (mut clo, mut chi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for &i in order.iter() {
        let (a, b) = boxes[i as usize];
        for k in 0..3 {
            lo[k] = lo[k].min(a[k]);
            hi[k] = hi[k].max(b[k]);
            let c = (a[k] + b[k]) * 0.5;
            clo[k] = clo[k].min(c);
            chi[k] = chi[k].max(c);
        }
    }
    let leaf = Node {
        lo,
        hi,
        a: u32::try_from(first).unwrap_or(u32::MAX),
        n: u32::try_from(order.len()).unwrap_or(u32::MAX),
    };
    let ext = [0, 1, 2].map(|k| chi[k] - clo[k]);
    let axis = if ext[0] >= ext[1] && ext[0] >= ext[2] {
        0
    } else if ext[1] >= ext[2] {
        1
    } else {
        2
    };
    if order.len() <= LEAF || ext[axis] <= 0.0 {
        return vec![leaf];
    }
    let mid = order.len() / 2;
    let key = |i: &u32| {
        let (a, b) = boxes[*i as usize];
        a[axis] + b[axis]
    };
    order.select_nth_unstable_by(mid, |x, y| key(x).total_cmp(&key(y)));
    let (l, r) = order.split_at_mut(mid);
    let (left, right) = if mid > 16_384 {
        rayon::join(|| build_rec(l, first, boxes), || build_rec(r, first + mid, boxes))
    } else {
        (build_rec(l, first, boxes), build_rec(r, first + mid, boxes))
    };
    let mut out = Vec::with_capacity(1 + left.len() + right.len());
    out.push(Node {
        lo,
        hi,
        a: u32::try_from(1 + left.len()).unwrap_or(u32::MAX),
        n: 0,
    });
    out.extend(left);
    out.extend(right);
    out
}

fn slab(n: &Node, o: [f32; 3], inv: [f32; 3], tmax: f32) -> bool {
    let (mut t0, mut t1) = (0.0_f32, tmax);
    for k in 0..3 {
        let a = (n.lo[k] - o[k]) * inv[k];
        let b = (n.hi[k] - o[k]) * inv[k];
        // `min`/`max` skip a NaN (a ray along the box's face).
        t0 = t0.max(a.min(b));
        t1 = t1.min(a.max(b));
    }
    t0 <= t1
}

/// Möller-Trumbore, both sides.
fn tri_hit(o: [f32; 3], d: [f32; 3], a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> Option<f32> {
    let (o, d) = (Vec3::from(o), Vec3::from(d));
    let (a, b, c) = (Vec3::from(a), Vec3::from(b), Vec3::from(c));
    let (e1, e2) = (b - a, c - a);
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let w = d.dot(q) * inv;
    if w < 0.0 || u + w > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t > 1e-6).then_some(t)
}

/// An object's mesh as the painting sees it: vertices welded by position
/// (Bambu's `TriangleMesh` shares them, which is how a brush spreads from
/// face to face), faces in the mesh's order, and a BVH to pick on it.
#[derive(Debug)]
pub(crate) struct Geometry {
    pub(crate) vertices: Vec<[f32; 3]>,
    pub(crate) faces: Vec<[u32; 3]>,
    bvh: Bvh,
}

impl Geometry {
    pub(crate) fn new(mesh: &IndexedMesh) -> Self {
        let key = |p: [f32; 3]| p.map(|x| if x == 0.0 { 0 } else { x.to_bits() });
        let mut map: HashMap<[u32; 3], u32> = HashMap::with_capacity(mesh.vertices().len());
        let mut vertices: Vec<[f32; 3]> = Vec::with_capacity(mesh.vertices().len());
        let remap: Vec<u32> = mesh
            .vertices()
            .iter()
            .map(|v| {
                let p = [v[0], v[1], v[2]];
                *map.entry(key(p)).or_insert_with(|| {
                    vertices.push(p);
                    u32::try_from(vertices.len() - 1).unwrap_or(u32::MAX)
                })
            })
            .collect();
        let faces: Vec<[u32; 3]> = mesh.faces().iter().map(|t| t.vertices.map(|i| remap[usize::from(i)])).collect();
        let bvh = Bvh::build(&vertices, &faces);
        Self { vertices, faces, bvh }
    }

    /// The nearest face along a mesh-space ray and the ray parameter.
    pub(crate) fn raycast(&self, o: [f32; 3], d: [f32; 3]) -> Option<(usize, f32)> {
        self.bvh.raycast(&self.vertices, &self.faces, o, d)
    }
}

/// Inverse of a 3 x 4 affine (`None` when singular).
fn invert(a: &Affine) -> Option<Affine> {
    let m = |r: usize, c: usize| a[r][c];
    let det = m(0, 0) * (m(1, 1) * m(2, 2) - m(1, 2) * m(2, 1)) - m(0, 1) * (m(1, 0) * m(2, 2) - m(1, 2) * m(2, 0))
        + m(0, 2) * (m(1, 0) * m(2, 1) - m(1, 1) * m(2, 0));
    if det.abs() < 1e-12 {
        return None;
    }
    let id = 1.0 / det;
    let inv = [
        [
            (m(1, 1) * m(2, 2) - m(1, 2) * m(2, 1)) * id,
            (m(0, 2) * m(2, 1) - m(0, 1) * m(2, 2)) * id,
            (m(0, 1) * m(1, 2) - m(0, 2) * m(1, 1)) * id,
        ],
        [
            (m(1, 2) * m(2, 0) - m(1, 0) * m(2, 2)) * id,
            (m(0, 0) * m(2, 2) - m(0, 2) * m(2, 0)) * id,
            (m(0, 2) * m(1, 0) - m(0, 0) * m(1, 2)) * id,
        ],
        [
            (m(1, 0) * m(2, 1) - m(1, 1) * m(2, 0)) * id,
            (m(0, 1) * m(2, 0) - m(0, 0) * m(2, 1)) * id,
            (m(0, 0) * m(1, 1) - m(0, 1) * m(1, 0)) * id,
        ],
    ];
    let t = [a[0][3], a[1][3], a[2][3]];
    Some([0, 1, 2].map(|r| {
        let tr = -(inv[r][0] * t[0] + inv[r][1] * t[1] + inv[r][2] * t[2]);
        [inv[r][0], inv[r][1], inv[r][2], tr]
    }))
}

fn apply(a: &Affine, p: [f64; 3], w: f64) -> [f64; 3] {
    [0, 1, 2].map(|r| a[r][0] * p[0] + a[r][1] * p[1] + a[r][2] * p[2] + a[r][3] * w)
}

/// Where a ray met an object, in its mesh's frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MeshHit {
    pub(crate) face: usize,
    pub(crate) point: [f32; 3],
    /// Distance from the ray's origin, mm (world).
    pub(crate) t: f32,
}

// ---------- One object's painting ----------

/// One object being painted.
#[derive(Debug)]
pub(crate) struct ObjectPaint {
    /// The object's index on the plate.
    pub(crate) object: usize,
    pub(crate) geometry: Arc<Geometry>,
    pub(crate) selector: TriangleSelector,
    affine: Affine,
    inverse: Affine,
    /// Chunks whose overlay is out of date.
    dirty: Vec<bool>,
}

impl ObjectPaint {
    /// The object's painting `paint` on `geometry`, placed by `affine`
    /// (mesh to bed).
    pub(crate) fn new(object: usize, geometry: Arc<Geometry>, paint: &PaintData, affine: Affine) -> Self {
        let mut selector = TriangleSelector::new(&geometry.vertices, &geometry.faces);
        selector.deserialize(paint);
        let chunks = geometry.faces.len().div_ceil(CHUNK);
        Self {
            object,
            geometry,
            selector,
            affine,
            inverse: invert(&affine).unwrap_or(affine),
            dirty: vec![true; chunks],
        }
    }

    pub(crate) fn chunk_count(&self) -> usize {
        self.dirty.len()
    }

    /// The object moved or turned: the overlay is rebuilt.
    pub(crate) fn set_affine(&mut self, affine: Affine) {
        if affine != self.affine {
            self.affine = affine;
            self.inverse = invert(&affine).unwrap_or(affine);
            self.mark_all();
        }
    }

    pub(crate) fn mark_all(&mut self) {
        self.dirty.fill(true);
    }

    pub(crate) fn mark_faces(&mut self, faces: &[u32]) {
        for &f in faces {
            if let Some(d) = self.dirty.get_mut(f as usize / CHUNK) {
                *d = true;
            }
        }
    }

    /// The chunks to rebuild, now marked clean.
    pub(crate) fn take_dirty(&mut self) -> Vec<usize> {
        let out: Vec<usize> = self.dirty.iter().enumerate().filter(|(_, d)| **d).map(|(i, _)| i).collect();
        self.dirty.fill(false);
        out
    }

    /// A world point in the mesh's frame.
    pub(crate) fn to_mesh(&self, p: Vec3) -> [f32; 3] {
        apply(&self.inverse, [f64::from(p.x), f64::from(p.y), f64::from(p.z)], 1.0).map(|x| x as f32)
    }

    /// A mesh point in the world.
    pub(crate) fn to_world(&self, p: [f32; 3]) -> Vec3 {
        let w = apply(&self.affine, p.map(f64::from), 1.0);
        Vec3::new(w[0] as f32, w[1] as f32, w[2] as f32)
    }

    /// Where `ray` (world, unit direction) first meets the object.
    pub(crate) fn hit(&self, ray: Ray) -> Option<MeshHit> {
        let o = self.to_mesh(ray.origin);
        let d = apply(&self.inverse, [f64::from(ray.dir.x), f64::from(ray.dir.y), f64::from(ray.dir.z)], 0.0).map(|x| x as f32);
        // The mesh-space direction is not unit: the parameter stays the
        // world distance.
        let (face, t) = self.geometry.raycast(o, d)?;
        Some(MeshHit {
            face,
            point: [0, 1, 2].map(|k| o[k] + d[k] * t),
            t,
        })
    }

    /// One step of a brush stroke (`GLGizmoPainterBase::gizmo_event`'s
    /// brush branch): a single cursor on one hit, else a capsule between
    /// each pair of consecutive hits, painted from the first one's face.
    pub(crate) fn brush(&mut self, kind: CursorKind, hits: &[MeshHit], eye: Vec3, brush: &Brush, state: State) {
        let camera = self.to_mesh(eye);
        let clp = ClippingPlane::default();
        let limit = brush.paint_limit_deg();
        match hits {
            [] => {}
            [h] => {
                let c = Cursor::single(kind, h.point, camera, brush.radius, &self.affine, clp);
                self.selector.select_patch(h.face, c, state, true, limit);
            }
            _ => {
                for w in hits.windows(2) {
                    let c = Cursor::double(kind, w[0].point, w[1].point, camera, brush.radius, &self.affine, clp);
                    self.selector.select_patch(w[0].face, c, state, true, limit);
                }
            }
        }
        let touched = self.selector.take_touched();
        self.mark_faces(&touched);
    }

    /// The smart fill's hover (Bambu's `Moving` event): marks the region
    /// under `hit`. `force` re-marks it even when the hit is inside the
    /// current mark (after a click).
    pub(crate) fn fill_hover(&mut self, hit: &MeshHit, brush: &Brush, force: bool) {
        let before = self.selector.seed_fill_marked();
        self.selector.seed_fill_select_triangles(
            hit.point,
            hit.face,
            &self.affine,
            &ClippingPlane::default(),
            brush.fill_angle,
            brush.paint_limit_deg(),
            force,
        );
        let after = self.selector.seed_fill_marked();
        if before != after {
            self.mark_faces(&before);
            self.mark_faces(&after);
        }
    }

    /// Drops the smart fill's hover mark.
    pub(crate) fn fill_unhover(&mut self) {
        let before = self.selector.seed_fill_marked();
        if !before.is_empty() {
            self.selector.seed_fill_unselect_all_triangles();
            self.mark_faces(&before);
        }
    }

    /// Paints what the smart fill marked.
    pub(crate) fn fill_apply(&mut self, state: State) {
        self.selector.seed_fill_apply_on_triangles(state);
        let touched = self.selector.take_touched();
        self.mark_faces(&touched);
    }

    /// Erases everything.
    pub(crate) fn clear(&mut self) {
        self.selector.reset();
        self.mark_all();
    }

    /// Puts `data` back (undo, redo).
    pub(crate) fn load(&mut self, data: &PaintData) {
        self.selector.deserialize(data);
        self.mark_all();
    }

    /// Whether anything is painted with `state`.
    #[cfg(test)]
    pub(crate) fn has(&self, state: State) -> bool {
        self.selector.has_facets(state)
    }

    /// The overlay of chunk `chunk`: its painted leaves, and those the
    /// smart fill marks, as world triangles in Bambu's colours.
    pub(crate) fn chunk_vertices(&self, chunk: usize) -> Vec<Vertex> {
        let n = self.geometry.faces.len();
        let (lo, hi) = (chunk * CHUNK, ((chunk + 1) * CHUNK).min(n));
        let mut out = Vec::new();
        for face in lo..hi {
            self.selector.for_each_leaf(face, &mut |state, marked, tri| {
                let color = match (state, marked) {
                    (State::ENFORCER, false) => ENFORCER,
                    (State::BLOCKER, false) => BLOCKER,
                    (State::ENFORCER, true) => ENFORCER_HOVER,
                    (State::BLOCKER, true) => BLOCKER_HOVER,
                    (_, true) => NONE_HOVER,
                    _ => return,
                };
                for p in tri {
                    out.push(Vertex {
                        pos: self.to_world(p).to_array(),
                        color,
                    });
                }
            });
        }
        out
    }
}

/// The nearest object `ray` hits among `objects`: its position in the list
/// and the hit.
pub(crate) fn pick(objects: &[ObjectPaint], ray: Ray) -> Option<(usize, MeshHit)> {
    objects
        .iter()
        .enumerate()
        .filter_map(|(i, o)| o.hit(ray).map(|h| (i, h)))
        .min_by(|a, b| a.1.t.total_cmp(&b.1.t))
}

// ---------- Strokes ----------

/// Bambu's `get_projected_mouse_positions` sampling: the mouse position,
/// then one every pixel back towards the previous one, ending on it (only
/// the current one at a stroke's start).
pub(crate) fn stroke_samples(current: (f32, f32), last: Option<(f32, f32)>) -> Vec<(f32, f32)> {
    let mut out = vec![current];
    if let Some(last) = last {
        let (dx, dy) = (last.0 - current.0, last.1 - current.1);
        let between = (dx * dx + dy * dy).sqrt().floor() as usize;
        if between > 0 {
            let step = (dx / (between + 1) as f32, dy / (between + 1) as f32);
            for k in 1..=between {
                out.push((current.0 + step.0 * k as f32, current.1 + step.1 * k as f32));
            }
            out.push(last);
        }
    }
    out
}

/// The hits of a stroke step on one object, simplified as Bambu does
/// before painting: all on one face, the ends only; otherwise points closer
/// than a tenth of the radius to the last one kept are dropped (Bambu
/// simplifies the polyline with that tolerance in the hits' plane).
pub(crate) fn simplify_hits(hits: Vec<MeshHit>, radius: f32) -> Vec<MeshHit> {
    if hits.len() <= 2 {
        return hits;
    }
    if hits.iter().all(|h| h.face == hits[0].face) {
        return vec![hits[0], hits[hits.len() - 1]];
    }
    let tol = (radius / 10.0).powi(2);
    let last = hits[hits.len() - 1];
    let mut out = vec![hits[0]];
    for h in &hits[1..hits.len() - 1] {
        let p = out[out.len() - 1].point;
        let d = (0..3).map(|k| (h.point[k] - p[k]).powi(2)).sum::<f32>();
        if d >= tol {
            out.push(*h);
        }
    }
    out.push(last);
    out
}

// ---------- Undo ----------

/// Undo and redo of the painting: each entry is an object (its index on the
/// plate) and its painting before (undo) or after (redo) a change.
#[derive(Debug, Default)]
pub(crate) struct History {
    undo: Vec<(usize, Arc<PaintData>)>,
    redo: Vec<(usize, Arc<PaintData>)>,
}

impl History {
    /// Object `object` is about to change from `before`.
    pub(crate) fn push(&mut self, object: usize, before: Arc<PaintData>) {
        self.undo.push((object, before));
        if self.undo.len() > HISTORY {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// The painting to put back, with `current` giving an object's
    /// painting now (kept for redo).
    pub(crate) fn undo(&mut self, current: impl Fn(usize) -> Arc<PaintData>) -> Option<(usize, Arc<PaintData>)> {
        let (object, data) = self.undo.pop()?;
        self.redo.push((object, current(object)));
        Some((object, data))
    }

    /// The painting an undo took away.
    pub(crate) fn redo(&mut self, current: impl Fn(usize) -> Arc<PaintData>) -> Option<(usize, Arc<PaintData>)> {
        let (object, data) = self.redo.pop()?;
        self.undo.push((object, current(object)));
        Some((object, data))
    }

    pub(crate) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(crate) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_model::nudl_paint::IDENTITY;
    use sc_mesh_core::{IndexedTriangle, Vertex as MeshVertex};

    /// An `n` x `n` grid of 1 mm squares on Z = 0, two triangles each, with
    /// every vertex listed once per face (an STL's soup).
    fn grid(n: usize) -> IndexedMesh {
        let mut vertices = Vec::new();
        let mut faces = Vec::new();
        for y in 0..n {
            for x in 0..n {
                let p = |dx: usize, dy: usize| MeshVertex::new([(x + dx) as f32, (y + dy) as f32, 0.0]);
                for tri in [[p(0, 0), p(1, 0), p(1, 1)], [p(0, 0), p(1, 1), p(0, 1)]] {
                    let base = u32::try_from(vertices.len()).unwrap_or(0);
                    vertices.extend(tri);
                    faces.push(IndexedTriangle::from_raw_indices([base, base + 1, base + 2]));
                }
            }
        }
        IndexedMesh::new(None, vertices, faces)
    }

    fn down_ray(x: f32, y: f32) -> Ray {
        Ray {
            origin: Vec3::new(x, y, 50.0),
            dir: Vec3::new(0.0, 0.0, -1.0),
        }
    }

    #[test]
    fn picking_finds_the_face_under_the_ray() {
        let mesh = grid(64);
        let g = Geometry::new(&mesh);
        // Welded: (n + 1)^2 vertices, faces kept in order.
        assert_eq!(g.vertices.len(), 65 * 65);
        assert_eq!(g.faces.len(), 64 * 64 * 2);
        for &(x, y) in &[(0.3_f32, 0.1_f32), (10.7, 3.2), (63.9, 63.5), (31.25, 40.75)] {
            let (face, t) = g.raycast([x, y, 50.0], [0.0, 0.0, -1.0]).expect("hit");
            let (cx, cy) = (x.floor() as usize, y.floor() as usize);
            let upper = (y - cy as f32) > (x - cx as f32);
            assert_eq!(face, (cy * 64 + cx) * 2 + usize::from(upper), "at {x}, {y}");
            assert!((t - 50.0).abs() < 1e-4);
        }
        assert!(g.raycast([70.0, 10.0, 50.0], [0.0, 0.0, -1.0]).is_none());
        assert!(g.raycast([10.0, 10.0, 50.0], [0.0, 0.0, 1.0]).is_none(), "the grid is behind the ray");
    }

    #[test]
    fn picking_goes_through_the_placement() {
        let mesh = grid(8);
        let g = Arc::new(Geometry::new(&mesh));
        // Turned 90 degrees about Z, doubled and moved: mesh (x, y) lands at
        // (100 - 2y, 50 + 2x, 3).
        let affine: Affine = [[0.0, -2.0, 0.0, 100.0], [2.0, 0.0, 0.0, 50.0], [0.0, 0.0, 2.0, 3.0]];
        let o = ObjectPaint::new(0, g, &PaintData::default(), affine);
        let hit = o.hit(down_ray(100.0 - 2.0 * 2.5, 50.0 + 2.0 * 5.5)).expect("hit");
        assert!((hit.point[0] - 5.5).abs() < 1e-4 && (hit.point[1] - 2.5).abs() < 1e-4, "{:?}", hit.point);
        assert!((hit.t - 47.0).abs() < 1e-3, "world distance: {}", hit.t);
        let back = o.to_world(hit.point);
        assert!((back - Vec3::new(95.0, 61.0, 3.0)).length() < 1e-3);
        assert!(o.hit(down_ray(10.0, 10.0)).is_none());
    }

    #[test]
    fn a_brush_marks_only_its_chunks() {
        let mesh = grid(64); // 8192 faces: 4 chunks
        let g = Arc::new(Geometry::new(&mesh));
        let mut o = ObjectPaint::new(0, g, &PaintData::default(), IDENTITY);
        assert_eq!(o.chunk_count(), 4);
        assert_eq!(o.take_dirty(), vec![0, 1, 2, 3]);
        let brush = Brush::default();
        let hit = o.hit(down_ray(3.5, 3.5)).expect("hit");
        o.brush(CursorKind::Circle, &[hit], Vec3::new(3.5, 3.5, 50.0), &brush, State::ENFORCER);
        // Rows 0..16 are chunk 0 (128 faces a row).
        assert_eq!(o.take_dirty(), vec![0]);
        assert!(o.has(State::ENFORCER));
        let tris = o.chunk_vertices(0);
        assert!(!tris.is_empty() && tris.len().is_multiple_of(3));
        assert!(o.chunk_vertices(3).is_empty());
    }

    #[test]
    fn stroke_samples_fill_the_gap() {
        assert_eq!(stroke_samples((5.0, 5.0), None), vec![(5.0, 5.0)]);
        let s = stroke_samples((10.0, 0.0), Some((0.0, 0.0)));
        assert_eq!(s.len(), 12);
        assert_eq!(s[0], (10.0, 0.0));
        assert_eq!(s[11], (0.0, 0.0));
        assert!(s.windows(2).all(|w| (w[0].0 - w[1].0).abs() <= 1.0));
    }

    #[test]
    fn undo_and_redo_walk_the_history() {
        let data = |s: &str| Arc::new(PaintData::from_strings([(0, s)]));
        let mut now: Vec<Arc<PaintData>> = vec![Arc::default(), Arc::default()];
        let mut h = History::default();
        assert!(!h.can_undo() && !h.can_redo());
        // Two strokes on object 0, one on object 1.
        for (obj, after) in [(0, "4"), (0, "8"), (1, "4")] {
            h.push(obj, now[obj].clone());
            now[obj] = data(after);
        }
        let (o, d) = h.undo(|i| now[i].clone()).expect("undo");
        assert_eq!(o, 1);
        now[o] = d;
        assert!(now[1].is_empty());
        let (o, d) = h.undo(|i| now[i].clone()).expect("undo");
        now[o] = d;
        assert_eq!(now[0].triangle_string(0), "4");
        assert!(h.can_redo());
        let (o, d) = h.redo(|i| now[i].clone()).expect("redo");
        now[o] = d;
        assert_eq!(now[0].triangle_string(0), "8");
        // A new stroke drops what was left to redo.
        h.push(0, now[0].clone());
        now[0] = data("C");
        assert!(!h.can_redo());
        let (o, d) = h.undo(|i| now[i].clone()).expect("undo");
        now[o] = d;
        assert_eq!(now[0].triangle_string(0), "8");
        let (o, d) = h.undo(|i| now[i].clone()).expect("undo");
        now[o] = d;
        assert_eq!(now[0].triangle_string(0), "4");
        let (o, d) = h.undo(|i| now[i].clone()).expect("undo");
        now[o] = d;
        assert!(now[0].is_empty());
        assert!(h.undo(|i| now[i].clone()).is_none());
    }
}
