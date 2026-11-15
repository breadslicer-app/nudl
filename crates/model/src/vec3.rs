//! The few vector and matrix operations the scene needs, on plain arrays.

pub(crate) type V3 = [f64; 3];
/// A 3 x 3 matrix, row-major.
pub type M3 = [[f64; 3]; 3];

pub(crate) const IDENTITY: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

#[inline]
pub(crate) fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
pub(crate) fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
pub(crate) fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
pub(crate) fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
pub(crate) fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}

/// `a` scaled to length 1, or `None` for a zero or non-finite vector.
#[inline]
pub(crate) fn unit(a: V3) -> Option<V3> {
    let n = norm(a);
    (n > 0.0 && n.is_finite()).then(|| scale(a, 1.0 / n))
}

#[inline]
pub(crate) fn mul(m: &M3, v: V3) -> V3 {
    [dot(m[0], v), dot(m[1], v), dot(m[2], v)]
}

pub(crate) fn mat_mul(a: &M3, b: &M3) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for (i, row) in r.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j];
        }
    }
    r
}

/// The rotation about the unit `axis` by `angle` radians (Rodrigues).
pub(crate) fn axis_angle(axis: V3, angle: f64) -> M3 {
    let (s, c) = angle.sin_cos();
    let t = 1.0 - c;
    let [x, y, z] = axis;
    [
        [t * x * x + c, t * x * y - s * z, t * x * z + s * y],
        [t * x * y + s * z, t * y * y + c, t * y * z - s * x],
        [t * x * z - s * y, t * y * z + s * x, t * z * z + c],
    ]
}

/// The shortest rotation taking the unit vector `from` to the unit vector
/// `to` (Bambu's `Geometry::rotation_from_two_vectors`).
pub fn rotation_between(from: [f64; 3], to: [f64; 3]) -> M3 {
    let (Some(a), Some(b)) = (unit(from), unit(to)) else {
        return IDENTITY;
    };
    let c = dot(a, b).clamp(-1.0, 1.0);
    let axis = cross(a, b);
    if let Some(axis) = unit(axis)
        && norm(cross(a, b)) > 1e-9
    {
        return axis_angle(axis, c.acos());
    }
    if c > 0.0 {
        return IDENTITY;
    }
    // Opposite: half a turn about any axis square to `a`.
    let helper = if a[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let axis = unit(cross(a, helper)).unwrap_or([0.0, 0.0, 1.0]);
    axis_angle(axis, std::f64::consts::PI)
}

/// The rotation of Euler angles `deg` (about X, then Y, then Z, fixed axes:
/// `Rz · Ry · Rx`), as Bambu Studio's rotation fields.
pub fn rotation_from_euler_deg(deg: [f64; 3]) -> M3 {
    let [x, y, z] = deg.map(f64::to_radians);
    let rx = axis_angle([1.0, 0.0, 0.0], x);
    let ry = axis_angle([0.0, 1.0, 0.0], y);
    let rz = axis_angle([0.0, 0.0, 1.0], z);
    mat_mul(&rz, &mat_mul(&ry, &rx))
}

/// The Euler angles of `m` (inverse of [`rotation_from_euler_deg`]), degrees.
pub fn euler_deg(m: &M3) -> [f64; 3] {
    let sy = -m[2][0];
    let (x, y, z) = if sy.abs() < 0.999_999 {
        (m[2][1].atan2(m[2][2]), sy.asin(), m[1][0].atan2(m[0][0]))
    } else {
        // Gimbal lock: put the whole turn about Z.
        (0.0, sy.signum() * std::f64::consts::FRAC_PI_2, (-m[0][1]).atan2(m[1][1]))
    };
    [x, y, z].map(|a| {
        let d = a.to_degrees();
        if d.abs() < 1e-9 { 0.0 } else { d }
    })
}
