//! libslic3r's `MinimumSpanningTree` (Prim's algorithm, O(V²), ties
//! broken by distance, then x, then y).

use std::collections::HashMap;

use nudl_geom::Point;

use super::geo::{sub, vsize2_u};

pub(super) struct Mst {
    /// Neighbours of each vertex, in the order the edges were added.
    adjacency: HashMap<(i64, i64), Vec<Point>>,
}

impl Mst {
    pub(super) fn new(vertices: &[Point]) -> Self {
        let mut adjacency: HashMap<(i64, i64), Vec<Point>> = HashMap::with_capacity(vertices.len());
        if vertices.is_empty() {
            return Self { adjacency };
        }
        if vertices.len() == 1 {
            adjacency.insert((vertices[0].x, vertices[0].y), Vec::new());
            return Self { adjacency };
        }
        let n = vertices.len();
        // Candidates not in the tree: (distance², the tree vertex it is
        // nearest to).
        let mut dist: Vec<f64> = vec![f64::MAX; n];
        let mut to: Vec<usize> = vec![0; n];
        let mut in_tree = vec![false; n];
        for i in 1..n {
            dist[i] = vsize2_u(sub(vertices[i], vertices[0]));
        }
        let mut remaining = n - 1;
        // Bambu's loop runs while the graph has fewer vertices than the
        // input; vertex 0 joins with its first edge.
        while remaining > 0 {
            let mut best: Option<usize> = None;
            for i in 1..n {
                if in_tree[i] {
                    continue;
                }
                best = match best {
                    None => Some(i),
                    Some(b) => {
                        let (pi, pb) = (vertices[i], vertices[b]);
                        let better = if dist[i] != dist[b] {
                            dist[i] < dist[b]
                        } else if pi.x != pb.x {
                            pi.x < pb.x
                        } else {
                            pi.y < pb.y
                        };
                        if better { Some(i) } else { Some(b) }
                    }
                };
            }
            let Some(c) = best else { break };
            let (p, other) = (vertices[c], vertices[to[c]]);
            adjacency.entry((p.x, p.y)).or_default().push(other);
            adjacency.entry((other.x, other.y)).or_default().push(p);
            in_tree[c] = true;
            remaining -= 1;
            for i in 1..n {
                if in_tree[i] {
                    continue;
                }
                let d = vsize2_u(sub(p, vertices[i]));
                if d < dist[i] {
                    dist[i] = d;
                    to[i] = c;
                }
            }
        }
        Self { adjacency }
    }

    /// `adjacent_nodes`.
    pub(super) fn adjacent(&self, p: Point) -> &[Point] {
        self.adjacency.get(&(p.x, p.y)).map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chain_of_points() {
        let pts = [Point::new(0, 0), Point::new(10, 0), Point::new(25, 0), Point::new(11, 1)];
        let m = Mst::new(&pts);
        assert_eq!(m.adjacent(Point::new(0, 0)), &[Point::new(10, 0)]);
        assert_eq!(m.adjacent(Point::new(10, 0)).len(), 2);
        assert_eq!(m.adjacent(Point::new(25, 0)), &[Point::new(11, 1)]);
    }
}
