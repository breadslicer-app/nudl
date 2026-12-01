//! Moving a painting to the same triangles listed the other way round.
//!
//! A triangle's split tree refers to its vertices by position (the special
//! side, the order of the children), so when a mesh's faces are re-listed
//! `[a, c, b]` (a mirrored part baked into the object, whose winding the
//! baker reverses), the strings must be rewritten for the new order. This
//! rebuilds each tree by geometry: every node's children are matched to the
//! same sub-triangles of the re-listed node (barycentric points, exact in
//! `f64` for any realistic depth).

use crate::State;
use crate::data::PaintData;

#[derive(Clone, Debug)]
enum Node {
    Leaf(State),
    /// Split sides, special side, children in natural order.
    Split(i32, i32, Vec<Node>),
}

type P = [f64; 3];

fn mid(a: P, b: P) -> P {
    [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1]), 0.5 * (a[2] + b[2])]
}

/// The children of a node with vertices `t`, as `perform_split` makes them.
fn children(t: [P; 3], splits: i32, special: i32) -> Vec<[P; 3]> {
    let s = special as usize;
    let mut v: Vec<P> = (0..3).map(|j| t[(s + j) % 3]).collect();
    match splits {
        1 => {
            let m = mid(v[2], v[1]);
            v.insert(2, m);
            vec![[v[0], v[1], v[2]], [v[2], v[3], v[0]]]
        }
        2 => {
            let m = mid(v[1], v[0]);
            v.insert(1, m);
            let m = mid(v[0], v[3]);
            v.insert(4, m);
            vec![[v[0], v[1], v[4]], [v[1], v[2], v[4]], [v[2], v[3], v[4]]]
        }
        _ => {
            let m = mid(v[1], v[0]);
            v.insert(1, m);
            let m = mid(v[3], v[2]);
            v.insert(3, m);
            let m = mid(v[0], v[4]);
            v.insert(5, m);
            vec![[v[0], v[1], v[5]], [v[1], v[2], v[3]], [v[3], v[4], v[5]], [v[1], v[3], v[5]]]
        }
    }
}

fn decode(bits: &[bool], ibit: &mut usize) -> Node {
    let mut nibble = || {
        let mut n = 0i32;
        for i in 0..4 {
            n |= i32::from(bits.get(*ibit).copied().unwrap_or(false)) << i;
            *ibit += 1;
        }
        n
    };
    let code = nibble();
    let splits = code & 0b11;
    if splits == 0 {
        let state = if code & 0b1100 == 0b1100 {
            let mut next = nibble();
            let mut num = 0;
            while next == 0b1111 {
                num += 1;
                next = nibble();
            }
            next + 15 * num + 3
        } else {
            code >> 2
        };
        return Node::Leaf(State(state.clamp(0, 255) as u8));
    }
    let special = code >> 2;
    // Stored last child first.
    let mut kids: Vec<Node> = (0..=splits).map(|_| decode(bits, ibit)).collect();
    kids.reverse();
    Node::Split(splits, special, kids)
}

fn encode(node: &Node, bits: &mut Vec<bool>) {
    match node {
        Node::Leaf(s) => {
            bits.extend([false, false]);
            let mut n = i32::from(s.0);
            if n >= 3 {
                bits.extend([true, true]);
                n -= 3;
                while n >= 15 {
                    bits.extend([true; 4]);
                    n -= 15;
                }
                for b in 0..4 {
                    bits.push(n & (1 << b) != 0);
                }
            } else {
                bits.push(n & 1 != 0);
                bits.push(n & 2 != 0);
            }
        }
        Node::Split(splits, special, kids) => {
            bits.push(splits & 1 != 0);
            bits.push(splits & 2 != 0);
            bits.push(special & 1 != 0);
            bits.push(special & 2 != 0);
            for k in kids.iter().rev() {
                encode(k, bits);
            }
        }
    }
}

fn same(a: &[P; 3], b: &[P; 3]) -> bool {
    a.iter().all(|p| b.contains(p))
}

/// `node` on triangle `old`, re-expressed on `new` (the same points in
/// another order).
fn transfer(node: &Node, old: [P; 3], new: [P; 3]) -> Node {
    match node {
        Node::Leaf(s) => Node::Leaf(*s),
        Node::Split(splits, special, kids) => {
            let new_special = if *splits == 3 {
                0
            } else {
                let p = old[*special as usize];
                new.iter().position(|q| *q == p).unwrap_or(0) as i32
            };
            let old_children = children(old, *splits, *special);
            let new_children = children(new, *splits, new_special);
            let new_kids = new_children
                .iter()
                .map(|nc| {
                    let k = old_children.iter().position(|oc| same(oc, nc)).unwrap_or(0);
                    transfer(&kids[k], old_children[k], *nc)
                })
                .collect();
            Node::Split(*splits, new_special, new_kids)
        }
    }
}

impl PaintData {
    /// The same painting for the faces re-listed `[v0, v2, v1]` (reversed
    /// winding): each triangle's tree is rebuilt for the new vertex order.
    #[must_use]
    pub fn with_reversed_winding(&self) -> Self {
        let old = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let new = [old[0], old[2], old[1]];
        let mut out = Self::default();
        for k in 0..self.triangles.len() {
            let mut ibit = self.range(k).0;
            let node = decode(&self.bits, &mut ibit);
            out.triangles.push((self.triangles[k].0, out.bits.len() as u32));
            encode(&transfer(&node, old, new), &mut out.bits);
        }
        out
    }

    /// The same painting with each triangle's corners listed in another
    /// order: triangle `t`'s new corner `j` is its old corner
    /// `order(t)[j]` (`[0, 1, 2]` keeps it; `[0, 2, 1]` is
    /// [`Self::with_reversed_winding`]). Each tree is rebuilt by geometry.
    #[must_use]
    pub fn relisted(&self, order: impl Fn(u32) -> [usize; 3]) -> Self {
        let old = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let mut out = Self::default();
        for k in 0..self.triangles.len() {
            let t = self.triangles[k].0;
            let o = order(t);
            let (start, end) = self.range(k);
            out.triangles.push((t, out.bits.len() as u32));
            if o == [0, 1, 2] {
                out.bits.extend_from_slice(&self.bits[start..end]);
                continue;
            }
            let mut ibit = start;
            let node = decode(&self.bits, &mut ibit);
            encode(&transfer(&node, old, o.map(|i| old[i % 3])), &mut out.bits);
        }
        out
    }
}
