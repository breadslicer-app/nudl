//! Small vector helpers in `f32`, as libslic3r's `Vec3f` (Eigen).

pub type Vec3 = [f32; 3];

#[inline]
pub(crate) fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
#[inline]
pub(crate) fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
#[inline]
pub(crate) fn scale(a: Vec3, s: f32) -> Vec3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
#[inline]
pub(crate) fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline]
pub(crate) fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
#[inline]
pub(crate) fn squared_norm(a: Vec3) -> f32 {
    dot(a, a)
}
#[inline]
pub(crate) fn norm(a: Vec3) -> f32 {
    squared_norm(a).sqrt()
}
/// Eigen's `normalized()`: unchanged when the norm is zero.
#[inline]
pub(crate) fn normalized(a: Vec3) -> Vec3 {
    let n2 = squared_norm(a);
    if n2 > 0.0 { scale(a, 1.0 / n2.sqrt()) } else { a }
}
/// `0.5f * (a + b)`, libslic3r's midpoint.
#[inline]
pub(crate) fn midpoint(a: Vec3, b: Vec3) -> Vec3 {
    scale(add(a, b), 0.5)
}

/// An affine transform in `f64`, row-major `[linear | translation]`:
/// `p' = m[..][0..3] * p + m[..][3]` (Eigen's `Transform3d`).
pub type Affine = [[f64; 4]; 3];

/// The identity transform.
pub const IDENTITY: Affine = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];

/// A transform cast to `f32` (Eigen's `cast<float>()`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Affine3f(pub(crate) [[f32; 4]; 3]);

impl Affine3f {
    pub(crate) fn from(m: &Affine) -> Self {
        Self(m.map(|r| r.map(|v| v as f32)))
    }
    pub(crate) fn apply(&self, p: Vec3) -> Vec3 {
        let m = &self.0;
        [0, 1, 2].map(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2] + m[i][3])
    }
    pub(crate) fn linear(&self) -> M3f {
        M3f(self.0.map(|r| [r[0], r[1], r[2]]))
    }
}

/// A 3x3 matrix in `f32`, row-major.
#[derive(Clone, Copy, Debug)]
pub(crate) struct M3f(pub(crate) [[f32; 3]; 3]);

impl M3f {
    pub(crate) fn mul(&self, p: Vec3) -> Vec3 {
        let m = &self.0;
        [0, 1, 2].map(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2])
    }
    /// `inverse().transpose()` (the normal matrix).
    pub(crate) fn inverse_transpose(&self) -> Self {
        let m = self.0.map(|r| r.map(f64::from));
        let inv = inverse3(&m);
        Self([0, 1, 2].map(|i| [0, 1, 2].map(|j| inv[j][i] as f32)))
    }
}

/// The normal matrix of a transform's linear part, `inverse().transpose()`
/// in `f64` then cast to `f32` (as Bambu's painter computes it).
pub(crate) fn normal_matrix(m: &Affine) -> M3f {
    let l = m.map(|r| [r[0], r[1], r[2]]);
    let inv = inverse3(&l);
    M3f([0, 1, 2].map(|i| [0, 1, 2].map(|j| inv[j][i] as f32)))
}

/// The 3x3 inverse (zero matrix when singular).
pub(crate) fn inverse3(m: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let c = |r0: usize, c0: usize, r1: usize, c1: usize| m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0];
    let cof = [
        [c(1, 1, 2, 2), -c(1, 0, 2, 2), c(1, 0, 2, 1)],
        [-c(0, 1, 2, 2), c(0, 0, 2, 2), -c(0, 0, 2, 1)],
        [c(0, 1, 1, 2), -c(0, 0, 1, 2), c(0, 0, 1, 1)],
    ];
    let det = m[0][0] * cof[0][0] + m[0][1] * cof[0][1] + m[0][2] * cof[0][2];
    if det == 0.0 {
        return [[0.0; 3]; 3];
    }
    // inverse = adjugate / det, adjugate = cofactor transposed.
    [0, 1, 2].map(|i| [0, 1, 2].map(|j| cof[j][i] / det))
}

/// The scaling factors of a transform: the norms of its linear part's
/// columns (exact for rotation x scale, what nudl's placements are; Bambu
/// takes the polar decomposition, which differs only for skewed matrices).
pub(crate) fn scaling_factor(m: &Affine) -> [f64; 3] {
    [0, 1, 2].map(|j| (m[0][j] * m[0][j] + m[1][j] * m[1][j] + m[2][j] * m[2][j]).sqrt())
}
