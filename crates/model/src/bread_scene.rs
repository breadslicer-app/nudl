//! The scene of a `.bread` file as nudl walks it (SPEC §5.4): affine
//! transforms in `f64`, the leaves the walk reaches with the path to each,
//! and which nodes stand for one shown leaf alone (where a move or a
//! deletion of that one copy can be written).

use std::collections::HashMap;

use bread_format::{NodeKind, Scene, Transform};

/// An affine transform, row-major `[M | t]`.
pub type Affine = [[f64; 4]; 3];

pub const IDENTITY: Affine = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];

pub fn affine(t: Option<&Transform>) -> Affine {
    let Some(t) = t else { return IDENTITY };
    let mut a = IDENTITY;
    for (r, row) in a.iter_mut().enumerate() {
        row[..3].copy_from_slice(&t.linear[r]);
        row[3] = t.translation[r];
    }
    a
}

/// The transform a node stores for `a`: none for the identity.
pub fn transform(a: &Affine) -> Option<Transform> {
    (*a != IDENTITY).then(|| Transform {
        linear: [0, 1, 2].map(|r| [a[r][0], a[r][1], a[r][2]]),
        translation: [a[0][3], a[1][3], a[2][3]],
    })
}

/// `a ∘ b`: `b` first.
pub fn compose(a: &Affine, b: &Affine) -> Affine {
    let mut out = [[0.0; 4]; 3];
    for r in 0..3 {
        for c in 0..4 {
            out[r][c] = (0..3).map(|k| a[r][k] * b[k][c]).sum::<f64>() + if c == 3 { a[r][3] } else { 0.0 };
        }
    }
    out
}

pub fn determinant(a: &Affine) -> f64 {
    a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0])
}

/// The inverse of `a`, `None` when its linear part is singular.
pub fn invert(a: &Affine) -> Option<Affine> {
    let det = determinant(a);
    if !det.is_finite() || det.abs() < 1e-300 {
        return None;
    }
    let m = |r: usize, c: usize| a[r][c];
    // The adjugate over the determinant.
    let mut inv = [[0.0; 4]; 3];
    for (r, row) in inv.iter_mut().enumerate() {
        for (c, x) in row.iter_mut().take(3).enumerate() {
            let (r1, r2) = ((c + 1) % 3, (c + 2) % 3);
            let (c1, c2) = ((r + 1) % 3, (r + 2) % 3);
            *x = (m(r1, c1) * m(r2, c2) - m(r1, c2) * m(r2, c1)) / det;
        }
        row[3] = -(0..3).map(|k| row[k] * a[k][3]).sum::<f64>();
    }
    Some(inv)
}

pub fn apply(a: &Affine, p: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|r| a[r][0] * p[0] + a[r][1] * p[1] + a[r][2] * p[2] + a[r][3])
}

pub fn translation(t: [f64; 3]) -> Affine {
    let mut a = IDENTITY;
    for r in 0..3 {
        a[r][3] = t[r];
    }
    a
}

/// Whether `a` and `b` are the same transform within `tol` (relative to
/// the larger of 1 and each entry's size).
pub fn close(a: &Affine, b: &Affine, tol: f64) -> bool {
    a.iter().flatten().zip(b.iter().flatten()).all(|(x, y)| (x - y).abs() <= tol * x.abs().max(y.abs()).max(1.0))
}

/// One leaf as the scene shows it: the walk's path to it (from a root,
/// references and subtree roots included), its world transform and the
/// name it goes by.
#[derive(Clone, Debug)]
pub struct Instance {
    pub leaf: usize,
    pub path: Vec<usize>,
    pub world: Affine,
    pub name: Option<String>,
}

/// The most references the walk follows one inside another (each can
/// double what it shows: a file of a few hundred bytes could otherwise ask
/// for millions of copies). Real scenes nest a reference or two.
pub const MAX_REFERENCE_DEPTH: usize = 32;
/// The most nodes on one path from a root to a leaf (real scenes: a few).
pub const MAX_PATH: usize = 256;
/// The most leaves the walk shows in all, copies included (real files: a
/// few hundred parts).
pub const MAX_SHOWN: usize = 20_000;
/// The most nodes the walk visits in all: references to groups that show
/// nothing can double the work without a leaf to count.
pub const MAX_VISITS: usize = 1_000_000;

/// Why a scene was not walked: it asks for more than nudl opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalkError {
    /// References nested past [`MAX_REFERENCE_DEPTH`], or a path past
    /// [`MAX_PATH`].
    TooDeep,
    /// More than [`MAX_SHOWN`] leaves shown, or [`MAX_VISITS`] nodes
    /// visited.
    TooMany,
}

impl std::fmt::Display for WalkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooDeep => write!(
                f,
                "its scene nests deeper than nudl opens (more than {MAX_REFERENCE_DEPTH} references inside one another, or {MAX_PATH} levels)"
            ),
            Self::TooMany => write!(f, "its scene shows more than {MAX_SHOWN} parts, more than nudl opens"),
        }
    }
}

impl std::error::Error for WalkError {}

/// The leaves the scene shows, in the walk's order (SPEC §5.4). `titles`
/// are the nodes' META titles.
///
/// # Errors
///
/// When the scene nests or copies past the limits above: the walk stops as
/// soon as it goes past one, before it holds more.
pub fn walk(scene: &Scene, titles: &HashMap<usize, &str>) -> Result<Vec<Instance>, WalkError> {
    let mut out = Vec::new();
    // Records name only earlier ones, so the depth is bounded by the node
    // count; the stack keeps a deep scene off the call stack.
    // (node, parent's world, inherited name, path to it, references on it)
    type Step = (usize, Affine, Option<String>, Vec<usize>, usize);
    let mut stack: Vec<Step> =
        scene.roots.iter().rev().map(|&r| (r, IDENTITY, None, Vec::new(), 0)).collect();
    let mut visits = 0usize;
    while let Some((index, parent, inherited, mut path, refs)) = stack.pop() {
        visits += 1;
        if visits > MAX_VISITS {
            return Err(WalkError::TooMany);
        }
        let Some(node) = scene.nodes.get(index) else { continue };
        let world = node.transform.as_ref().map_or(parent, |t| compose(&parent, &affine(Some(t))));
        let name = node_name(scene, titles, index).or(inherited);
        path.push(index);
        if path.len() > MAX_PATH {
            return Err(WalkError::TooDeep);
        }
        match &node.kind {
            NodeKind::Group { children } => {
                stack.extend(children.iter().rev().map(|&c| (c, world, name.clone(), path.clone(), refs)));
            }
            NodeKind::Reference { subtree } => {
                if refs >= MAX_REFERENCE_DEPTH {
                    return Err(WalkError::TooDeep);
                }
                if let Some(&root) = scene.subtrees.get(*subtree) {
                    stack.push((root, world, name, path, refs + 1));
                }
            }
            NodeKind::Leaf { .. } | NodeKind::SharedLeaf { .. } => {
                if out.len() >= MAX_SHOWN {
                    return Err(WalkError::TooMany);
                }
                out.push(Instance { leaf: index, path, world, name });
            }
        }
    }
    Ok(out)
}

/// How many shown leaves each node's walk reaches (a node a reference
/// copies counts every copy).
pub fn reach_counts(nodes: usize, instances: &[Instance]) -> Vec<usize> {
    let mut count = vec![0usize; nodes];
    for inst in instances {
        for &n in &inst.path {
            count[n] += 1;
        }
    }
    count
}

/// The deepest node of `path` that reaches this one shown leaf alone: where
/// what is about this copy only (its place, nudl's own data about it) is
/// written. `None` when the copy shares every node with another one.
pub fn own_node(path: &[usize], counts: &[usize]) -> Option<usize> {
    path.iter().rev().copied().find(|&n| counts[n] == 1)
}

/// A node's own name: its META title, else its name in the scene.
fn node_name(scene: &Scene, titles: &HashMap<usize, &str>, index: usize) -> Option<String> {
    if let Some(t) = titles.get(&index) {
        return Some((*t).to_owned());
    }
    scene
        .nodes
        .get(index)?
        .meta
        .as_ref()?
        .name
        .as_ref()
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
}

pub fn leaf_mesh_index(scene: &Scene, leaf: usize) -> Option<usize> {
    match scene.nodes.get(leaf)?.kind {
        NodeKind::Leaf { mesh } => Some(mesh),
        NodeKind::SharedLeaf { resource } => scene.mesh_resources.get(resource).copied(),
        NodeKind::Group { .. } | NodeKind::Reference { .. } => None,
    }
}

/// The world transform of the parent of `path`'s last node, as the walk
/// composes it.
pub fn parent_world(scene: &Scene, path: &[usize]) -> Affine {
    let mut world = IDENTITY;
    for &n in &path[..path.len().saturating_sub(1)] {
        if let Some(node) = scene.nodes.get(n) {
            world = compose(&world, &affine(node.transform.as_ref()));
        }
    }
    world
}

/// The best affine map from `from` to `to` (pairs of points), and the
/// largest distance it leaves: least squares over every pair.
pub fn fit(pairs: impl Iterator<Item = ([f64; 3], [f64; 3])> + Clone) -> Option<(Affine, f64)> {
    // Normal equations for each output row: (Σ x xᵀ) w = Σ x y, x = [p, 1].
    let mut xx = [[0.0f64; 4]; 4];
    let mut xy = [[0.0f64; 3]; 4];
    let mut n = 0usize;
    for (p, q) in pairs.clone() {
        let x = [p[0], p[1], p[2], 1.0];
        for i in 0..4 {
            for j in 0..4 {
                xx[i][j] += x[i] * x[j];
            }
            for r in 0..3 {
                xy[i][r] += x[i] * q[r];
            }
        }
        n += 1;
    }
    if n < 4 {
        return None;
    }
    let w = solve4(xx, xy)?;
    let a: Affine = [0, 1, 2].map(|r| [w[0][r], w[1][r], w[2][r], w[3][r]]);
    let worst = pairs
        .map(|(p, q)| {
            let m = apply(&a, p);
            ((m[0] - q[0]).powi(2) + (m[1] - q[1]).powi(2) + (m[2] - q[2]).powi(2)).sqrt()
        })
        .fold(0.0, f64::max);
    Some((a, worst))
}

/// Solves `a w = b` (4 x 4, three right-hand sides) by Gaussian
/// elimination with partial pivoting.
fn solve4(mut a: [[f64; 4]; 4], mut b: [[f64; 3]; 4]) -> Option<[[f64; 3]; 4]> {
    for col in 0..4 {
        let pivot = (col..4).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[pivot][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        for row in 0..4 {
            if row != col {
                let f = a[row][col] / a[col][col];
                let (pivot_a, pivot_b) = (a[col], b[col]);
                for (x, p) in a[row].iter_mut().zip(pivot_a) {
                    *x -= f * p;
                }
                for (x, p) in b[row].iter_mut().zip(pivot_b) {
                    *x -= f * p;
                }
            }
        }
    }
    Some([0, 1, 2, 3].map(|i| [0, 1, 2].map(|k| b[i][k] / a[i][i])))
}
