//! The brushes: Bambu's `TriangleSelector::Cursor` and its kinds (circle,
//! sphere, their two-point capsules for strokes, and the height range).

use crate::math::{Affine, Affine3f, M3f, Vec3, add, cross, dot, norm, normalized, scale, scaling_factor, squared_norm, sub};
use crate::selector::{Triangle, Vertex};

/// Bambu's `EPSILON`.
const EPSILON: f32 = 1e-4;

/// Painting only on the side of a plane (Bambu's clipping plane): a mesh
/// point `p` is clipped when `normal . p - offset > 0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClippingPlane {
    pub normal: Vec3,
    pub offset: f32,
}

impl Default for ClippingPlane {
    /// No clipping.
    fn default() -> Self {
        Self {
            normal: [0.0, 0.0, 1.0],
            offset: f32::MAX,
        }
    }
}

impl ClippingPlane {
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.offset != f32::MAX
    }
    #[must_use]
    pub fn is_mesh_point_clipped(&self, p: Vec3) -> bool {
        dot(self.normal, p) - self.offset > 0.0
    }
    fn not_clipped(&self, p: Vec3) -> bool {
        !self.is_active() || !self.is_mesh_point_clipped(p)
    }
}

/// The brush shape (Bambu's `CursorType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorKind {
    /// A cylinder along the view direction: paints what the circle on the
    /// screen covers, only faces turned to the camera.
    Circle,
    /// A ball: paints what is near the hit point, front or back.
    Sphere,
}

#[derive(Clone, Copy, Debug)]
enum Shape {
    Sphere { center: Vec3 },
    Circle { center: Vec3 },
    Capsule3D { first: Vec3, second: Vec3 },
    Capsule2D { first: Vec3, second: Vec3 },
    HeightRange { z_world: f32, height: f32 },
}

/// A brush placed on the mesh, for [`crate::TriangleSelector::select_patch`].
#[derive(Clone, Debug)]
pub struct Cursor {
    pub(crate) trafo: Affine3f,
    /// The mesh-to-world transform in `f64`, for the normal matrix.
    pub(crate) trafo_d: Affine,
    source: Vec3,
    pub(crate) uniform_scaling: bool,
    trafo_normal: M3f,
    pub(crate) radius: f32,
    pub(crate) radius_sqr: f32,
    dir: Vec3,
    clipping_plane: ClippingPlane,
    shape: Shape,
}

impl Cursor {
    /// Bambu's `Cursor` constructor: the radius is given in world units and
    /// kept in mesh units when `trafo` scales uniformly; otherwise every
    /// test happens in world coordinates.
    fn base(source: Vec3, radius_world: f32, trafo: &Affine, clipping_plane: ClippingPlane, shape: Shape) -> Self {
        let t = Affine3f::from(trafo);
        let sf = scaling_factor(trafo);
        let approx = |a: f64, b: f64| (a - b).abs() < 1e-4;
        let mut c = Self {
            trafo: t,
            trafo_d: *trafo,
            source,
            uniform_scaling: true,
            trafo_normal: M3f([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
            radius: 0.0,
            radius_sqr: 0.0,
            dir: [0.0; 3],
            clipping_plane,
            shape,
        };
        if approx(sf[0], sf[1]) && approx(sf[1], sf[2]) {
            let r = f64::from(radius_world) / sf[0];
            c.radius = r as f32;
            c.radius_sqr = (r * r) as f32;
            c.uniform_scaling = true;
        } else {
            c.source = t.apply(source);
            c.uniform_scaling = false;
            c.radius = radius_world;
            c.radius_sqr = radius_world * radius_world;
            c.trafo_normal = t.linear().inverse_transpose();
        }
        c
    }

    /// A one-point brush (Bambu's `SinglePointCursor::cursor_factory`):
    /// `center` is the hit point and `camera` the camera position, both in
    /// mesh coordinates; `radius_world` in mm; `trafo` the mesh-to-world
    /// transform.
    #[must_use]
    pub fn single(kind: CursorKind, center: Vec3, camera: Vec3, radius_world: f32, trafo: &Affine, clipping_plane: ClippingPlane) -> Self {
        let shape = match kind {
            CursorKind::Sphere => Shape::Sphere { center },
            CursorKind::Circle => Shape::Circle { center },
        };
        let mut c = Self::base(camera, radius_world, trafo, clipping_plane, shape);
        let mut center = center;
        if !c.uniform_scaling {
            center = c.trafo.apply(center);
        }
        c.shape = match kind {
            CursorKind::Sphere => Shape::Sphere { center },
            CursorKind::Circle => Shape::Circle { center },
        };
        c.dir = normalized(sub(center, c.source));
        c
    }

    /// A two-point brush, the stroke between two hit points (Bambu's
    /// `DoublePointCursor::cursor_factory`: a capsule).
    #[must_use]
    pub fn double(
        kind: CursorKind,
        first: Vec3,
        second: Vec3,
        camera: Vec3,
        radius_world: f32,
        trafo: &Affine,
        clipping_plane: ClippingPlane,
    ) -> Self {
        let mut c = Self::base(camera, radius_world, trafo, clipping_plane, Shape::Sphere { center: first });
        let (mut a, mut b) = (first, second);
        if !c.uniform_scaling {
            a = c.trafo.apply(first);
            b = c.trafo.apply(second);
        }
        c.shape = match kind {
            CursorKind::Sphere => Shape::Capsule3D { first: a, second: b },
            CursorKind::Circle => Shape::Capsule2D { first: a, second: b },
        };
        c.dir = normalized(sub(a, c.source));
        c
    }

    /// Bambu's `HeightRange` brush: everything between `z_world` and
    /// `z_world + height` (world Z).
    #[must_use]
    pub fn height_range(z_world: f32, camera: Vec3, height: f32, trafo: &Affine, clipping_plane: ClippingPlane) -> Self {
        let mut c = Self::base(camera, 1.0, trafo, clipping_plane, Shape::HeightRange { z_world, height });
        // `SinglePointCursor` with centre 0: transformed when not uniform.
        let mut center = [0.0; 3];
        if !c.uniform_scaling {
            center = c.trafo.apply(center);
        }
        c.dir = normalized(sub(center, c.source));
        // HeightRange works in world coordinates.
        c.uniform_scaling = false;
        c.source = c.trafo.apply(c.source);
        c.radius = height;
        c.radius_sqr = height * height;
        c.trafo_normal = c.trafo.linear().inverse_transpose();
        c
    }

    pub(crate) fn is_height_range(&self) -> bool {
        matches!(self.shape, Shape::HeightRange { .. })
    }

    fn world(&self, p: Vec3) -> Vec3 {
        if self.uniform_scaling { p } else { self.trafo.apply(p) }
    }

    /// Is a point (mesh coordinates) inside the brush?
    pub(crate) fn is_mesh_point_inside(&self, point: Vec3) -> bool {
        let tp = self.world(point);
        let inside = match self.shape {
            Shape::Sphere { center } => squared_norm(sub(center, tp)) < self.radius_sqr,
            Shape::Circle { center } => {
                let diff = sub(center, tp);
                squared_norm(sub(diff, scale(self.dir, dot(diff, self.dir)))) < self.radius_sqr
            }
            Shape::Capsule3D { first, second } => {
                let fd = sub(first, tp);
                let sd = sub(second, tp);
                if squared_norm(fd) < self.radius_sqr || squared_norm(sd) < self.radius_sqr {
                    true
                } else {
                    let cd = sub(second, first);
                    dot(fd, cd) <= 0.0 && dot(sd, cd) >= 0.0 && norm(cross(fd, cd)) / norm(cd) <= self.radius
                }
            }
            Shape::Capsule2D { first, second } => {
                let fd = sub(first, tp);
                let fdp = sub(fd, scale(self.dir, dot(fd, self.dir)));
                if squared_norm(fdp) < self.radius_sqr {
                    true
                } else {
                    let sd = sub(second, tp);
                    let sdp = sub(sd, scale(self.dir, dot(sd, self.dir)));
                    if squared_norm(sdp) < self.radius_sqr {
                        true
                    } else {
                        let cd = sub(second, first);
                        let cdp = sub(cd, scale(self.dir, dot(cd, self.dir)));
                        if dot(fdp, cdp) <= 0.0 && dot(sdp, cdp) >= 0.0 {
                            let da = cross(cd, self.dir);
                            let fa = scale(normalized(da), self.radius);
                            let ra = sub(first, fa);
                            let rd = add(first, fa);
                            dot(sub(ra, tp), da) <= 0.0 && dot(sub(rd, tp), da) >= 0.0
                        } else {
                            false
                        }
                    }
                }
            }
            Shape::HeightRange { z_world, height } => {
                // Bambu: "just use 40% edge limit as tolerance".
                let tolerance = 0.02;
                let t = self.trafo.apply(point);
                return t[2] > z_world - tolerance && t[2] < z_world + height + tolerance;
            }
        };
        inside && self.clipping_plane.not_clipped(point)
    }

    pub(crate) fn vertices_inside(&self, tr: &Triangle, vertices: &[Vertex]) -> i32 {
        tr.verts.iter().filter(|&&i| self.is_mesh_point_inside(vertices[i as usize].v)).count() as i32
    }

    pub(crate) fn is_pointer_in_triangle(&self, tr: &Triangle, vertices: &[Vertex]) -> bool {
        let [p1, p2, p3] = tr.verts.map(|i| vertices[i as usize].v);
        match self.shape {
            Shape::Sphere { center } | Shape::Circle { center } => self.circle_pointer_inside(p1, p2, p3, center),
            Shape::Capsule3D { first, second } | Shape::Capsule2D { first, second } => {
                self.circle_pointer_inside(p1, p2, p3, first) || self.circle_pointer_inside(p1, p2, p3, second)
            }
            Shape::HeightRange { .. } => false,
        }
    }

    /// Bambu's `is_circle_pointer_inside_triangle`.
    fn circle_pointer_inside(&self, p1: Vec3, p2: Vec3, p3: Vec3, center: Vec3) -> bool {
        let q1 = add(center, self.dir);
        let q2 = sub(center, self.dir);
        let sign = |a: Vec3, b: Vec3, c: Vec3, d: Vec3| dot(cross(sub(b, a), sub(c, a)), sub(d, a)) > 0.0;
        let (p1, p2, p3) = (self.world(p1), self.world(p2), self.world(p3));
        if sign(q1, p1, p2, p3) == sign(q2, p1, p2, p3) {
            return false;
        }
        let pos = sign(q1, q2, p1, p2);
        sign(q1, q2, p2, p3) == pos && sign(q1, q2, p3, p1) == pos
    }

    pub(crate) fn is_edge_inside_cursor(&self, tr: &Triangle, vertices: &[Vertex]) -> bool {
        if let Shape::HeightRange { z_world, height } = self.shape {
            let top = z_world + height + EPSILON;
            let bot = z_world - EPSILON;
            let pts = tr.verts.map(|i| self.trafo.apply(vertices[i as usize].v));
            return !((pts[0][2] < bot && pts[1][2] < bot && pts[2][2] < bot) || (pts[0][2] > top && pts[1][2] > top && pts[2][2] > top));
        }
        let pts = tr.verts.map(|i| self.world(vertices[i as usize].v));
        match self.shape {
            Shape::Sphere { center } => {
                (0..3).any(|s| test_line_inside_sphere(pts[s], pts[(s + 1) % 3], center, self.radius))
            }
            Shape::Circle { center } => (0..3).any(|side| {
                let a = pts[side];
                let b = pts[(side + 1) % 3];
                let s = normalized(sub(b, a));
                let t = dot(sub(center, a), s);
                let v = sub(add(a, scale(s, t)), center);
                let dist_sqr = squared_norm(v) - dot(v, self.dir).powf(2.0);
                dist_sqr < self.radius_sqr && t >= 0.0 && t <= norm(sub(b, a))
            }),
            Shape::Capsule3D { first, second } => {
                (0..3).any(|s| test_line_inside_capsule(pts[s], pts[(s + 1) % 3], first, second, self.radius))
            }
            Shape::Capsule2D { first, second } => self.capsule2d_edge_inside(&pts, first, second),
            Shape::HeightRange { .. } => false,
        }
    }

    fn capsule2d_edge_inside(&self, pts: &[Vec3; 3], first: Vec3, second: Vec3) -> bool {
        let cd = sub(second, first);
        let da = cross(cd, self.dir);
        let fa = scale(normalized(da), self.radius);
        let ra = sub(first, fa);
        let rd = add(first, fa);
        let edge_inside_rectangle = |ea: Vec3, eb: Vec3, origin: Vec3, normal: Vec3| -> bool {
            if let Some(x) = line_plane_intersection(ea, eb, origin, normal) {
                dot(first, cd) <= dot(x, cd) && dot(x, cd) <= dot(second, cd)
            } else {
                false
            }
        };
        for side in 0..3 {
            let ea = pts[side];
            let eb = pts[(side + 1) % 3];
            let ed = sub(eb, ea);
            let edn = normalized(ed);
            let t1 = dot(sub(first, ea), edn);
            let t2 = dot(sub(second, ea), edn);
            let v1 = sub(add(ea, scale(edn, t1)), first);
            let v2 = sub(add(ea, scale(edn, t2)), second);
            let d1 = squared_norm(v1) - dot(v1, self.dir).powf(2.0);
            if d1 < self.radius_sqr && t1 >= 0.0 && t1 <= norm(ed) {
                return true;
            }
            let d2 = squared_norm(v2) - dot(v2, self.dir).powf(2.0);
            if d2 < self.radius_sqr && t2 >= 0.0 && t2 <= norm(ed) {
                return true;
            }
            if edge_inside_rectangle(ea, eb, ra, sub(rd, ra)) || edge_inside_rectangle(ea, eb, rd, sub(ra, rd)) {
                return true;
            }
        }
        false
    }

    /// Whether original face `facet_idx` may be seen from the camera (only
    /// the circle brushes care).
    pub(crate) fn is_facet_visible(&self, facet_idx: usize, face_normals: &[Vec3]) -> bool {
        match self.shape {
            Shape::Circle { .. } | Shape::Capsule2D { .. } => {
                let mut n = face_normals[facet_idx];
                if !self.uniform_scaling {
                    n = self.trafo_normal.mul(n);
                }
                dot(n, self.dir) < 0.0
            }
            _ => true,
        }
    }
}

fn test_line_inside_sphere(a: Vec3, b: Vec3, p: Vec3, radius: f32) -> bool {
    let r2 = radius * radius;
    let dir = sub(b, a);
    let od = sub(a, p);
    let m_dot_m = dot(od, od);
    if m_dot_m <= r2 || squared_norm(sub(b, p)) <= r2 {
        return true;
    }
    let n_dot_n = dot(dir, dir);
    let m_dot_n = dot(od, dir);
    let (ea, eb, ec) = (n_dot_n, m_dot_n, m_dot_m - r2);
    let discr = eb * eb - ea * ec;
    if discr < 0.0 {
        return false;
    }
    let ds = discr.sqrt();
    let t1 = (-eb - ds) / ea;
    if (0.0..=1.0).contains(&t1) {
        return true;
    }
    let t2 = (-eb + ds) / ea;
    (0.0..=1.0).contains(&t2) && ds > 0.0
}

fn test_line_inside_cylinder(a: Vec3, b: Vec3, cp: Vec3, cq: Vec3, radius: f32) -> bool {
    let cd = sub(cq, cp);
    let inside_finite = |pt: Vec3| {
        let fd = sub(cp, pt);
        let sd = sub(cq, pt);
        dot(fd, cd) <= 0.0 && dot(sd, cd) >= 0.0 && norm(cross(fd, cd)) / norm(cd) <= radius
    };
    if inside_finite(a) || inside_finite(b) {
        return true;
    }
    let od = sub(a, cp);
    let ld = sub(b, a);
    let m_dot_d = dot(od, cd);
    let n_dot_d = dot(ld, cd);
    let d_dot_d = dot(cd, cd);
    let n_dot_n = dot(ld, ld);
    let m_dot_n = dot(od, ld);
    let m_dot_m = dot(od, od);
    let ea = d_dot_d * n_dot_n - n_dot_d * n_dot_d;
    let eb = d_dot_d * m_dot_n - n_dot_d * m_dot_d;
    let ec = d_dot_d * (m_dot_m - radius * radius) - m_dot_d * m_dot_d;
    let discr = eb * eb - ea * ec;
    if discr < 0.0 {
        return false;
    }
    let ds = discr.sqrt();
    let t1 = (-eb - ds) / ea;
    if (0.0..=1.0).contains(&t1) {
        let cap = m_dot_d + t1 * n_dot_d;
        if 0.0 <= cap && cap <= d_dot_d {
            return true;
        }
    }
    let t2 = (-eb + ds) / ea;
    if (0.0..=1.0).contains(&t2) {
        let cap = m_dot_d + t2 * n_dot_d;
        if 0.0 <= cap && cap <= d_dot_d {
            return true;
        }
    }
    false
}

fn test_line_inside_capsule(a: Vec3, b: Vec3, p: Vec3, q: Vec3, radius: f32) -> bool {
    test_line_inside_sphere(a, b, p, radius) || test_line_inside_sphere(a, b, q, radius) || test_line_inside_cylinder(a, b, p, q, radius)
}

fn line_plane_intersection(a: Vec3, b: Vec3, origin: Vec3, normal: Vec3) -> Option<Vec3> {
    let dir = sub(b, a);
    let den = dot(normal, dir);
    if den == 0.0 {
        return None;
    }
    let d = dot(normal, origin);
    let t = (d - dot(normal, a)) / den;
    (0.0..=1.0).contains(&t).then(|| add(a, scale(dir, t)))
}
