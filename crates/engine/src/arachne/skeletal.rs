//! Bambu's (Cura's) `SkeletalTrapezoidation`: the Voronoi diagram of the
//! outline turned into a half-edge graph of quads ("trapezoids") between the
//! outline and its medial axis, bead counts decided along the central
//! (significant) edges, transitions between bead counts smoothed over a
//! transition length, and the bead junctions connected into variable-width
//! lines.
//!
//! The graph lives in arenas (indices instead of pointers). libslic3r keeps
//! nodes and edges in `std::list`s and creates most with `emplace_front`,
//! a few with `emplace_back`; several passes depend on that iteration order,
//! so the arenas keep an order deque that mirrors the lists.

use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

use super::beading::{Beading, BeadingStrategy};
use super::geom::{P, dist_infinite_sq, dist_segment_sq, normal, shorter_then};
use super::lines::{ExtrusionLine, Junction};
use super::voronoi::{self, Diagram, NONE, Segments};

const SNAP_DIST: i64 = 20_000;
const BEAD_SEARCH_MAX: usize = 1000;
/// Depth guard for the recursive walks over equidistant edges (libslic3r
/// has none; pathological graphs would overflow the stack).
const MAX_DEPTH: u32 = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EdgeType {
    Normal,
    ExtraVd,
    TransitionEnd,
}

#[derive(Clone, Copy, Debug)]
struct Node {
    p: P,
    incident: u32,
    dist: i64,
    beads: i64,
    ratio: f32,
    beading: u32,
}

#[derive(Clone, Copy, Debug)]
struct Edge {
    from: u32,
    to: u32,
    twin: u32,
    next: u32,
    prev: u32,
    kind: EdgeType,
    /// -1 unknown, 0 no, 1 yes.
    central: i8,
    trans: u32,
    ends: u32,
    junctions: u32,
}

impl Edge {
    fn new(kind: EdgeType) -> Self {
        Self {
            from: NONE,
            to: NONE,
            twin: NONE,
            next: NONE,
            prev: NONE,
            kind,
            central: -1,
            trans: NONE,
            ends: NONE,
            junctions: NONE,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct TransitionMiddle {
    pos: i64,
    lower: i64,
    radius: i64,
    id: u32,
}

#[derive(Clone, Copy, Debug)]
struct TransitionEnd {
    pos: i64,
    lower: i64,
    is_lower_end: bool,
}

#[derive(Clone, Debug)]
struct BeadingPropagation {
    beading: Beading,
    dist_to_bottom_source: i64,
    dist_from_top_source: i64,
    is_upward_propagated_only: bool,
}

impl BeadingPropagation {
    fn new(beading: Beading) -> Self {
        Self {
            beading,
            dist_to_bottom_source: 0,
            dist_from_top_source: 0,
            is_upward_propagated_only: false,
        }
    }
}

/// Insertion-ordered set with swap-remove erasure: the iteration order of
/// `ankerl::unordered_dense::set`, which `connectJunctions` depends on.
struct DenseSet {
    items: Vec<u32>,
    pos: HashMap<u32, usize>,
}

impl DenseSet {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            pos: HashMap::new(),
        }
    }
    fn insert(&mut self, v: u32) {
        if let std::collections::hash_map::Entry::Vacant(e) = self.pos.entry(v) {
            e.insert(self.items.len());
            self.items.push(v);
        }
    }
    fn erase(&mut self, v: u32) {
        if let Some(i) = self.pos.remove(&v) {
            let last = self.items.len() - 1;
            if i != last {
                let moved = self.items[last];
                self.items[i] = moved;
                self.pos.insert(moved, i);
            }
            self.items.pop();
        }
    }
}

pub(super) struct Skeletal<'a> {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    node_alive: Vec<bool>,
    edge_alive: Vec<bool>,
    node_order: VecDeque<u32>,
    edge_order: VecDeque<u32>,
    strat: &'a BeadingStrategy,
    transitioning_angle: f64,
    discretization_step_size: i64,
    transition_filter_dist: i64,
    allowed_filter_deviation: i64,
    beading_propagation_transition_dist: i64,
    trans: Vec<Vec<TransitionMiddle>>,
    ends: Vec<VecDeque<TransitionEnd>>,
    junctions: Vec<Vec<Junction>>,
    beadings: Vec<BeadingPropagation>,
    toolpaths: Vec<Vec<ExtrusionLine>>,
    next_tm_id: u32,
}

impl<'a> Skeletal<'a> {
    /// Builds the graph of `polys` (closed rings: outer counter-clockwise,
    /// holes clockwise). `None` when the Voronoi diagram cannot be built.
    pub(super) fn new(
        polys: &[Vec<P>],
        strat: &'a BeadingStrategy,
        discretization_step_size: i64,
        transition_filter_dist: i64,
        allowed_filter_deviation: i64,
        beading_propagation_transition_dist: i64,
    ) -> Option<Self> {
        let mut st = Self {
            nodes: Vec::new(),
            edges: Vec::new(),
            node_alive: Vec::new(),
            edge_alive: Vec::new(),
            node_order: VecDeque::new(),
            edge_order: VecDeque::new(),
            strat,
            transitioning_angle: strat.transitioning_angle(),
            discretization_step_size,
            transition_filter_dist,
            allowed_filter_deviation,
            beading_propagation_transition_dist,
            trans: Vec::new(),
            ends: Vec::new(),
            junctions: Vec::new(),
            beadings: Vec::new(),
            toolpaths: Vec::new(),
            next_tm_id: 0,
        };
        st.construct(polys)?;
        Some(st)
    }

    // ---------------------------------------------------------------- graph

    fn new_node(&mut self, p: P, front: bool) -> u32 {
        let id = self.nodes.len() as u32;
        self.nodes.push(Node {
            p,
            incident: NONE,
            dist: -1,
            beads: -1,
            ratio: 0.0,
            beading: NONE,
        });
        self.node_alive.push(true);
        if front {
            self.node_order.push_front(id);
        } else {
            self.node_order.push_back(id);
        }
        id
    }

    fn new_edge(&mut self, kind: EdgeType, front: bool) -> u32 {
        let id = self.edges.len() as u32;
        self.edges.push(Edge::new(kind));
        self.edge_alive.push(true);
        if front {
            self.edge_order.push_front(id);
        } else {
            self.edge_order.push_back(id);
        }
        id
    }

    fn edge_list(&self) -> Vec<u32> {
        self.edge_order.iter().copied().filter(|e| self.edge_alive[*e as usize]).collect()
    }

    fn node_list(&self) -> Vec<u32> {
        self.node_order.iter().copied().filter(|n| self.node_alive[*n as usize]).collect()
    }

    #[inline]
    fn e(&self, e: u32) -> &Edge {
        &self.edges[e as usize]
    }
    #[inline]
    fn em(&mut self, e: u32) -> &mut Edge {
        &mut self.edges[e as usize]
    }
    #[inline]
    fn n(&self, n: u32) -> &Node {
        &self.nodes[n as usize]
    }
    #[inline]
    fn nm(&mut self, n: u32) -> &mut Node {
        &mut self.nodes[n as usize]
    }
    #[inline]
    fn from(&self, e: u32) -> &Node {
        self.n(self.e(e).from)
    }
    #[inline]
    fn to(&self, e: u32) -> &Node {
        self.n(self.e(e).to)
    }
    #[inline]
    fn twin(&self, e: u32) -> u32 {
        self.e(e).twin
    }
    #[inline]
    fn next(&self, e: u32) -> u32 {
        self.e(e).next
    }
    /// `edge->twin->next`, the next outgoing edge around a node.
    #[inline]
    fn rot(&self, e: u32) -> u32 {
        let t = self.twin(e);
        if t == NONE { NONE } else { self.next(t) }
    }
    fn len(&self, e: u32) -> i64 {
        (self.to(e).p - self.from(e).p).norm()
    }
    fn central(&self, e: u32) -> bool {
        self.e(e).central == 1
    }
    fn set_central(&mut self, e: u32, b: bool) {
        self.em(e).central = i8::from(b);
    }

    fn can_go_up(&self, e: u32, strict: bool, depth: u32) -> bool {
        let (fd, td) = (self.from(e).dist, self.to(e).dist);
        if td > fd {
            return true;
        }
        if td < fd || strict || depth > MAX_DEPTH {
            return false;
        }
        let twin = self.twin(e);
        let mut o = self.next(e);
        while o != NONE && o != twin {
            if self.can_go_up(o, false, depth + 1) {
                return true;
            }
            let ot = self.twin(o);
            if ot == NONE {
                return false;
            }
            if self.next(ot) == NONE {
                return true;
            }
            o = self.next(ot);
        }
        false
    }

    fn dist_to_go_up(&self, e: u32, depth: u32) -> Option<i64> {
        let (fd, td) = (self.from(e).dist, self.to(e).dist);
        if td > fd {
            return Some(0);
        }
        if td < fd || depth > MAX_DEPTH {
            return None;
        }
        let twin = self.twin(e);
        let mut ret: Option<i64> = None;
        let mut o = self.next(e);
        while o != NONE && o != twin {
            if let Some(d) = self.dist_to_go_up(o, depth + 1) {
                ret = Some(ret.map_or(d, |r| r.min(d)));
            }
            let ot = self.twin(o);
            if ot == NONE {
                return None;
            }
            if self.next(ot) == NONE {
                return Some(0);
            }
            o = self.next(ot);
        }
        ret.map(|r| r + self.len(e))
    }

    fn is_upward(&self, e: u32) -> bool {
        let (fd, td) = (self.from(e).dist, self.to(e).dist);
        if td > fd {
            return true;
        }
        if td < fd {
            return false;
        }
        let fwd = self.dist_to_go_up(e, 0);
        let bwd = self.dist_to_go_up(self.twin(e), 0);
        match (fwd, bwd) {
            (Some(f), Some(b)) => f < b,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => self.to(e).p < self.from(e).p,
        }
    }

    fn next_unconnected(&self, e: u32) -> u32 {
        let mut r = e;
        while self.next(r) != NONE {
            r = self.next(r);
            if r == e {
                return NONE;
            }
        }
        self.twin(r)
    }

    fn node_is_multi_intersection(&self, n: u32) -> bool {
        let first = self.n(n).incident;
        let mut count = 0;
        let mut o = first;
        let mut guard = 0;
        loop {
            if o == NONE {
                return false;
            }
            if self.central(o) {
                count += 1;
            }
            o = self.rot(o);
            guard += 1;
            if o == first || guard > 10_000 {
                break;
            }
        }
        count > 2
    }

    fn node_is_central(&self, n: u32) -> bool {
        let first = self.n(n).incident;
        let mut e = first;
        let mut guard = 0;
        loop {
            if e == NONE {
                return false;
            }
            if self.central(e) {
                return true;
            }
            if self.twin(e) == NONE {
                return false;
            }
            e = self.rot(e);
            guard += 1;
            if e == first || guard > 10_000 {
                return false;
            }
        }
    }

    fn node_is_local_max(&self, n: u32, strict: bool) -> bool {
        if self.n(n).dist == 0 {
            return false;
        }
        let first = self.n(n).incident;
        let mut e = first;
        let mut guard = 0;
        loop {
            if e == NONE {
                return false;
            }
            if self.can_go_up(e, strict, 0) {
                return false;
            }
            let t = self.twin(e);
            if t == NONE || self.next(t) == NONE {
                return false;
            }
            e = self.next(t);
            guard += 1;
            if e == first || guard > 10_000 {
                break;
            }
        }
        true
    }

    fn make_rib(&mut self, prev_edge: &mut u32, start: P, end: P) {
        let prev_to = self.e(*prev_edge).to;
        let (_, p) = dist_infinite_sq(start, end, self.n(prev_to).p);
        let dist = (self.n(prev_to).p - p).norm();
        self.nm(prev_to).dist = dist;
        let node = self.new_node(p, true);
        self.nm(node).dist = 0;
        let forth = self.new_edge(EdgeType::ExtraVd, true);
        let back = self.new_edge(EdgeType::ExtraVd, true);
        self.em(*prev_edge).next = forth;
        {
            let f = self.em(forth);
            f.prev = *prev_edge;
            f.from = prev_to;
            f.to = node;
            f.twin = back;
        }
        {
            let b = self.em(back);
            b.twin = forth;
            b.from = node;
            b.to = prev_to;
        }
        self.nm(node).incident = back;
        *prev_edge = back;
    }

    fn source_of(&self, e: u32) -> (P, P) {
        let mut f = e;
        while self.e(f).prev != NONE {
            f = self.e(f).prev;
        }
        let mut t = e;
        while self.next(t) != NONE {
            t = self.next(t);
        }
        (self.from(f).p, self.to(t).p)
    }

    fn insert_rib(&mut self, edge: u32, mid_node: u32) -> (u32, u32) {
        let edge_before = self.e(edge).prev;
        let edge_after = self.e(edge).next;
        let node_before = self.e(edge).from;
        let node_after = self.e(edge).to;
        let p = self.n(mid_node).p;
        let (a, b) = self.source_of(edge);
        let (_, px) = dist_segment_sq(a, b, p);
        let dist = (p - px).norm();
        self.nm(mid_node).dist = dist;
        self.nm(mid_node).ratio = 0.0;
        let source_node = self.new_node(px, false);
        self.nm(source_node).dist = 0;
        let first = edge;
        let second = self.new_edge(EdgeType::Normal, false);
        let outward = self.new_edge(EdgeType::TransitionEnd, false);
        let inward = self.new_edge(EdgeType::TransitionEnd, false);
        if edge_before != NONE {
            self.em(edge_before).next = first;
        }
        self.em(first).next = outward;
        self.em(outward).next = NONE;
        self.em(inward).next = second;
        self.em(second).next = edge_after;
        if edge_after != NONE {
            self.em(edge_after).prev = second;
        }
        self.em(second).prev = inward;
        self.em(inward).prev = NONE;
        self.em(outward).prev = first;
        self.em(first).prev = edge_before;
        self.em(first).to = mid_node;
        self.em(outward).to = source_node;
        self.em(inward).to = mid_node;
        self.em(second).to = node_after;
        self.em(first).from = node_before;
        self.em(outward).from = mid_node;
        self.em(inward).from = source_node;
        self.em(second).from = mid_node;
        self.nm(node_before).incident = first;
        self.nm(mid_node).incident = outward;
        self.nm(source_node).incident = inward;
        if edge_after != NONE {
            self.nm(node_after).incident = edge_after;
        }
        self.set_central(first, true);
        self.set_central(outward, false);
        self.set_central(inward, false);
        self.set_central(second, true);
        self.em(outward).twin = inward;
        self.em(inward).twin = outward;
        self.em(first).twin = NONE;
        self.em(second).twin = NONE;
        (first, second)
    }

    fn insert_node(&mut self, edge: u32, mid: P, bead_count: i64) -> u32 {
        let mid_node = self.new_node(mid, false);
        let twin = self.twin(edge);
        self.em(edge).twin = NONE;
        if twin != NONE {
            self.em(twin).twin = NONE;
        }
        let (lf, ls) = self.insert_rib(edge, mid_node);
        if twin == NONE {
            self.nm(mid_node).beads = bead_count;
            return ls;
        }
        let (rf, rs) = self.insert_rib(twin, mid_node);
        self.em(lf).twin = rs;
        self.em(rs).twin = lf;
        self.em(ls).twin = rf;
        self.em(rf).twin = ls;
        self.nm(mid_node).beads = bead_count;
        ls
    }

    fn collapse_small_edges(&mut self, snap_dist: i64) {
        let collapse = |a: P, b: P| shorter_then(a - b, snap_dist);
        for e in self.edge_list() {
            if !self.edge_alive[e as usize] || self.e(e).prev != NONE {
                continue;
            }
            let qs = e;
            let mut qe = qs;
            let mut guard = 0;
            while self.next(qe) != NONE && guard < 100_000 {
                qe = self.next(qe);
                guard += 1;
            }
            let qm = if self.next(qs) == qe { NONE } else { self.next(qs) };
            if qm != NONE && collapse(self.from(qm).p, self.to(qm).p) {
                let qmt = self.twin(qm);
                if qmt == NONE {
                    continue;
                }
                let qm_from = self.e(qm).from;
                let mut count = 0;
                let mut ef3 = qe;
                while ef3 != NONE && ef3 != qmt {
                    self.em(ef3).from = qm_from;
                    let t = self.twin(ef3);
                    if t == NONE {
                        break;
                    }
                    self.em(t).to = qm_from;
                    count += 1;
                    if count > 1000 {
                        break;
                    }
                    ef3 = self.next(t);
                }
                if self.n(qm_from).incident == qm {
                    let inc = if self.next(qmt) != NONE {
                        self.next(qmt)
                    } else {
                        self.twin(self.e(qm).prev)
                    };
                    self.nm(qm_from).incident = inc;
                }
                let qm_to = self.e(qm).to;
                self.node_alive[qm_to as usize] = false;
                let (qprev, qnext) = (self.e(qm).prev, self.e(qm).next);
                self.em(qprev).next = qnext;
                self.em(qnext).prev = qprev;
                let (tprev, tnext) = (self.e(qmt).prev, self.e(qmt).next);
                if tnext != NONE {
                    self.em(tnext).prev = tprev;
                }
                if tprev != NONE {
                    self.em(tprev).next = tnext;
                }
                self.edge_alive[qmt as usize] = false;
                self.edge_alive[qm as usize] = false;
            }
            if collapse(self.from(qs).p, self.to(qe).p) && collapse(self.to(qs).p, self.from(qe).p) {
                let qst = self.twin(qs);
                let qet = self.twin(qe);
                if qst == NONE || qet == NONE {
                    continue;
                }
                let qe_to = self.e(qe).to;
                self.em(qst).to = qe_to;
                self.nm(qe_to).incident = qet;
                let qe_from = self.e(qe).from;
                if self.n(qe_from).incident == qe {
                    let inc = if self.next(qet) != NONE {
                        self.next(qet)
                    } else {
                        self.twin(self.e(qe).prev)
                    };
                    self.nm(qe_from).incident = inc;
                }
                let qs_from = self.e(qs).from;
                self.node_alive[qs_from as usize] = false;
                self.em(qst).twin = qet;
                self.em(qet).twin = qst;
                self.edge_alive[qs as usize] = false;
                self.edge_alive[qe as usize] = false;
            }
        }
    }

    // ------------------------------------------------------- construction

    fn construct(&mut self, polys: &[Vec<P>]) -> Option<()> {
        let segments = Segments::new(polys);
        let segs: Vec<(P, P)> = (0..segments.index.len()).map(|s| (segments.from(s), segments.to(s))).collect();
        let vd = voronoi::construct(&segs)?;
        let mut vd_edge_to_he = vec![NONE; vd.edges.len()];
        let mut vd_node_to_he = vec![NONE; vd.vertices.len()];
        for ci in 0..vd.cells.len() {
            let cell = vd.cells[ci];
            if cell.incident == NONE {
                continue;
            }
            let (start, end, starting, ending) = if cell.contains_point() {
                match self.point_cell_range(&vd, &cell, &segments) {
                    Some(r) => r,
                    None => continue,
                }
            } else {
                let r = vd.segment_cell_range(&cell, &segs);
                (r.start_point, r.end_point, r.begin, r.end)
            };
            if starting == NONE || ending == NONE {
                continue;
            }
            if !vd.is_finite(starting) || !vd.is_finite(ending) {
                continue;
            }
            let mut prev_edge = NONE;
            let v1 = vd.vertex_point(vd.v1(starting));
            self.transfer_edge(
                &vd,
                start,
                v1,
                starting,
                &mut prev_edge,
                start,
                end,
                &segments,
                &mut vd_edge_to_he,
                &mut vd_node_to_he,
            );
            if prev_edge == NONE {
                continue;
            }
            let starting_node = vd_node_to_he[vd.edges[starting as usize].v0 as usize];
            if starting_node != NONE {
                self.nm(starting_node).dist = 0;
            }
            self.make_rib(&mut prev_edge, start, end);
            let mut ve = vd.edges[starting as usize].next;
            let mut guard = 0;
            while ve != ending && ve != NONE && guard < 1_000_000 {
                guard += 1;
                if !vd.is_finite(ve) {
                    break;
                }
                let a = vd.vertex_point(vd.edges[ve as usize].v0);
                let b = vd.vertex_point(vd.v1(ve));
                self.transfer_edge(
                    &vd,
                    a,
                    b,
                    ve,
                    &mut prev_edge,
                    start,
                    end,
                    &segments,
                    &mut vd_edge_to_he,
                    &mut vd_node_to_he,
                );
                self.make_rib(&mut prev_edge, start, end);
                ve = vd.edges[ve as usize].next;
            }
            let a = vd.vertex_point(vd.edges[ending as usize].v0);
            self.transfer_edge(
                &vd,
                a,
                end,
                ending,
                &mut prev_edge,
                start,
                end,
                &segments,
                &mut vd_edge_to_he,
                &mut vd_node_to_he,
            );
            let last_to = self.e(prev_edge).to;
            if last_to != NONE {
                self.nm(last_to).dist = 0;
            }
        }
        self.separate_pointy_quad_end_nodes();
        self.collapse_small_edges(5);
        for e in self.edge_list() {
            if self.e(e).prev == NONE {
                let f = self.e(e).from;
                self.nm(f).incident = e;
            }
        }
        // Edges without twins (a broken diagram) would crash the walks below.
        if self.edge_list().iter().any(|e| self.twin(*e) == NONE) {
            return None;
        }
        Some(())
    }

    fn point_cell_range(&self, vd: &Diagram, cell: &voronoi::Cell, segs: &Segments<'_>) -> Option<(P, P, u32, u32)> {
        let inc = cell.incident;
        if !vd.is_finite(inc) {
            return None;
        }
        let v = &vd.vertices[vd.edges[inc as usize].v0 as usize];
        let lim = i64::MAX as f64;
        if v.x >= lim || v.x <= -lim || v.y >= lim || v.y <= -lim {
            return None;
        }
        let source = segs.point(cell);
        let (pi, i) = segs.point_index(cell);
        let mut some = vd.vertex_point(vd.edges[inc as usize].v0);
        if some == source {
            some = vd.vertex_point(vd.v1(inc));
        }
        let prev = segs.poly_point(pi, i as isize - 1);
        let next = segs.poly_point(pi, i as isize + 1);
        if !is_inside_corner(prev, source, next, some) {
            return None;
        }
        let (mut starting, mut ending) = (NONE, NONE);
        let mut e = inc;
        let mut guard = 0;
        loop {
            if vd.is_finite(e) && vd.vertex_point(vd.v1(e)) == source {
                starting = vd.edges[e as usize].next;
                ending = e;
            }
            e = vd.edges[e as usize].next;
            guard += 1;
            if e == inc || e == NONE || guard > 100_000 {
                break;
            }
        }
        if starting == NONE || ending == NONE || starting == ending {
            return None;
        }
        Some((source, source, starting, ending))
    }

    #[allow(clippy::too_many_arguments)]
    fn transfer_edge(
        &mut self,
        vd: &Diagram,
        from: P,
        to: P,
        vd_edge: u32,
        prev_edge: &mut u32,
        start: P,
        end: P,
        segs: &Segments<'_>,
        vd_edge_to_he: &mut [u32],
        vd_node_to_he: &mut [u32],
    ) {
        let vtwin = vd.edges[vd_edge as usize].twin;
        let he_twin = if vtwin == NONE { NONE } else { vd_edge_to_he[vtwin as usize] };
        if he_twin != NONE {
            let end_node = vd_node_to_he[vd.v1(vd_edge) as usize];
            let mut twin = he_twin;
            let mut guard = 0;
            loop {
                guard += 1;
                if twin == NONE || guard > 1_000_000 {
                    return;
                }
                let edge = self.new_edge(EdgeType::Normal, true);
                let (tf, tt) = (self.e(twin).from, self.e(twin).to);
                {
                    let ed = self.em(edge);
                    ed.from = tt;
                    ed.to = tf;
                    ed.twin = twin;
                }
                self.em(twin).twin = edge;
                self.nm(tt).incident = edge;
                if *prev_edge != NONE {
                    self.em(edge).prev = *prev_edge;
                    self.em(*prev_edge).next = edge;
                }
                *prev_edge = edge;
                if self.e(edge).to == end_node {
                    return;
                }
                let tp = self.e(twin).prev;
                if tp == NONE {
                    return;
                }
                let tpt = self.twin(tp);
                if tpt == NONE || self.e(tpt).prev == NONE {
                    return;
                }
                self.make_rib(prev_edge, start, end);
                twin = self.e(tpt).prev;
            }
        } else {
            let disc = self.discretize(vd, vd_edge, segs);
            if disc.len() < 2 {
                return;
            }
            let mut v0 = if *prev_edge != NONE {
                self.e(*prev_edge).to
            } else {
                let vv = vd.edges[vd_edge as usize].v0 as usize;
                if vd_node_to_he[vv] == NONE {
                    vd_node_to_he[vv] = self.new_node(from, true);
                }
                vd_node_to_he[vv]
            };
            for (k, &p1) in disc.iter().enumerate().skip(1) {
                let v1 = if k < disc.len() - 1 {
                    self.new_node(p1, true)
                } else {
                    let vv = vd.v1(vd_edge) as usize;
                    if vd_node_to_he[vv] == NONE {
                        vd_node_to_he[vv] = self.new_node(to, true);
                    }
                    vd_node_to_he[vv]
                };
                let edge = self.new_edge(EdgeType::Normal, true);
                self.em(edge).from = v0;
                self.em(edge).to = v1;
                self.nm(v0).incident = edge;
                if *prev_edge != NONE {
                    self.em(edge).prev = *prev_edge;
                    self.em(*prev_edge).next = edge;
                }
                *prev_edge = edge;
                v0 = v1;
                if k < disc.len() - 1 {
                    self.make_rib(prev_edge, start, end);
                }
            }
            vd_edge_to_he[vd_edge as usize] = *prev_edge;
        }
    }

    fn discretize(&self, vd: &Diagram, e: u32, segs: &Segments<'_>) -> Vec<P> {
        let edge = &vd.edges[e as usize];
        let left = vd.cells[edge.cell as usize];
        let right = vd.cells[vd.edges[edge.twin as usize].cell as usize];
        let start = vd.vertex_point(edge.v0);
        let end = vd.vertex_point(vd.v1(e));
        let pl = left.contains_point();
        let pr = right.contains_point();
        if (!pl && !pr) || !edge.primary {
            return vec![start, end];
        }
        if pl != pr {
            let (pc, sc) = if pl { (left, right) } else { (right, left) };
            let p = segs.point(&pc);
            let a = segs.from(sc.source);
            let b = segs.to(sc.source);
            return discretize_parabola(p, a, b, start, end, self.discretization_step_size, self.transitioning_angle);
        }
        let lp = segs.point(&left);
        let rp = segs.point(&right);
        let d = (rp - lp).norm();
        let middle = (lp + rp) / 2;
        let x_axis = (rp - lp).perp();
        let x_len = x_axis.norm().max(1);
        let proj = |q: P| -> i64 { (q - middle).dot(x_axis) / x_len };
        let start_x = proj(start);
        let end_x = proj(end);
        let bound = (0.5 / ((std::f64::consts::PI - self.transitioning_angle) * 0.5).tan()) as f32;
        let mut ms_x = ((-d) as f32 * bound) as i64;
        let mut me_x = (d as f32 * bound) as i64;
        let mut ms = middle + x_axis * ms_x / x_len;
        let mut me = middle + x_axis * me_x / x_len;
        let mut dir = 1i64;
        if start_x > end_x {
            dir = -1;
            std::mem::swap(&mut ms, &mut me);
            std::mem::swap(&mut ms_x, &mut me_x);
        }
        let (a, b) = (start, end);
        let mut ret = vec![a];
        let mut add_ms = ms_x * dir > start_x * dir;
        let mut add_me = me_x * dir > start_x * dir;
        let ab = b - a;
        let ab_size = ab.norm();
        let step = self.discretization_step_size;
        let mut step_count = (ab_size + step / 2) / step;
        if step_count % 2 == 1 {
            step_count += 1;
        }
        for s in 1..step_count {
            let here = a + ab * s / step_count;
            let xh = proj(here);
            if add_ms && ms_x * dir < xh * dir {
                ret.push(ms);
                add_ms = false;
            }
            if add_me && me_x * dir < xh * dir {
                ret.push(me);
                add_me = false;
            }
            ret.push(here);
        }
        if add_me && me_x * dir < end_x * dir {
            ret.push(me);
        }
        ret.push(b);
        ret
    }

    fn separate_pointy_quad_end_nodes(&mut self) {
        let mut visited = HashSet::new();
        for e in self.edge_list() {
            if self.e(e).prev != NONE {
                continue;
            }
            let f = self.e(e).from;
            if visited.insert(f) {
                continue;
            }
            let copy = *self.n(f);
            let nn = self.new_node(copy.p, false);
            *self.nm(nn) = copy;
            self.nm(nn).incident = e;
            self.em(e).from = nn;
            let t = self.twin(e);
            if t != NONE {
                self.em(t).to = nn;
            }
        }
    }

    // --------------------------------------------------------- transitions

    pub(super) fn generate_toolpaths(mut self) -> Vec<Vec<ExtrusionLine>> {
        self.update_is_central();
        // `filterCentral` tests `isLocalMaximum() && !isLocalMaximum()` in
        // libslic3r, so it never filters anything; it is left out.
        self.update_bead_count();
        self.filter_noncentral_regions();
        self.generate_transitioning_ribs();
        // `generateExtraRibs` uses `getNonlinearThicknesses`, always empty
        // for the strategy chain Bambu builds (see beading.rs).
        self.generate_segments();
        self.toolpaths
    }

    fn update_is_central(&mut self) {
        let outer_edge_filter_length = self.strat.transition_thickness(0) / 2;
        let cap = (self.strat.transitioning_angle() * 0.5).sin() as f32;
        for e in self.edge_list() {
            let t = self.twin(e);
            if t == NONE {
                continue;
            }
            let c = if self.e(t).central != -1 {
                self.central(t)
            } else if self.e(e).kind == EdgeType::ExtraVd
                || self.from(e).dist.max(self.to(e).dist) < outer_edge_filter_length
            {
                false
            } else {
                let d_r = (self.to(e).dist - self.from(e).dist).abs();
                let d_d = self.len(e);
                (d_r as f32) < d_d as f32 * cap
            };
            self.set_central(e, c);
        }
    }

    fn is_end_of_central(&self, e: u32) -> bool {
        if !self.central(e) {
            return false;
        }
        if self.next(e) == NONE {
            return true;
        }
        let twin = self.twin(e);
        let mut o = self.next(e);
        while o != NONE && o != twin {
            if self.central(o) {
                return false;
            }
            o = self.rot(o);
        }
        true
    }

    fn update_bead_count(&mut self) {
        for e in self.edge_list() {
            if self.central(e) {
                let to = self.e(e).to;
                let d = self.n(to).dist;
                self.nm(to).beads = self.strat.optimal_bead_count(d * 2);
            }
        }
        for n in self.node_list() {
            if self.node_is_local_max(n, false) {
                if self.n(n).dist < 0 {
                    let mut dist = i64::MAX;
                    let first = self.n(n).incident;
                    let mut e = first;
                    let mut guard = 0;
                    while e != NONE {
                        dist = dist.min(self.to(e).dist + self.len(e));
                        e = self.rot(e);
                        guard += 1;
                        if e == first || guard > 10_000 {
                            break;
                        }
                    }
                    self.nm(n).dist = dist;
                }
                let d = self.n(n).dist;
                self.nm(n).beads = self.strat.optimal_bead_count(d * 2);
            }
        }
    }

    fn filter_noncentral_regions(&mut self) {
        for e in self.edge_list() {
            if !self.is_end_of_central(e) {
                continue;
            }
            let bc = self.to(e).beads;
            self.filter_noncentral(e, bc, 0, 400_000, 0);
        }
    }

    fn filter_noncentral(&mut self, to_edge: u32, bead_count: i64, traveled: i64, max_dist: i64, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        let r = self.to(to_edge).dist;
        let twin = self.twin(to_edge);
        let mut next = self.next(to_edge);
        while next != NONE && next != twin {
            if self.to(next).dist >= r || shorter_then(self.to(next).p - self.from(next).p, 10_000) {
                break;
            }
            next = self.rot(next);
        }
        if next == twin || next == NONE {
            return false;
        }
        let length = self.len(next);
        let nb = self.to(next).beads;
        let dissolve = if nb == bead_count {
            true
        } else if nb < 0 {
            self.filter_noncentral(next, bead_count, traveled + length, max_dist, depth + 1)
        } else {
            traveled + length < max_dist && (nb - bead_count).abs() == 1
        };
        if dissolve {
            self.set_central(next, true);
            let nt = self.twin(next);
            if nt != NONE {
                self.set_central(nt, true);
            }
            let to = self.e(next).to;
            let d = self.n(to).dist;
            self.nm(to).beads = self.strat.optimal_bead_count(d * 2);
            self.nm(to).ratio = 0.0;
        }
        dissolve
    }

    fn has_transitions(&self, e: u32) -> bool {
        let t = self.e(e).trans;
        t != NONE && !self.trans[t as usize].is_empty()
    }

    fn has_ends(&self, e: u32) -> bool {
        let t = self.e(e).ends;
        t != NONE && !self.ends[t as usize].is_empty()
    }

    fn generate_transitioning_ribs(&mut self) {
        self.generate_transition_mids();
        self.filter_transition_mids();
        self.generate_all_transition_ends();
        self.apply_transitions();
        // libslic3r keeps only weak pointers to these lists past this point.
        for e in &mut self.edges {
            e.trans = NONE;
            e.ends = NONE;
        }
        self.trans.clear();
        self.ends.clear();
    }

    fn generate_transition_mids(&mut self) {
        for e in self.edge_list() {
            if !self.central(e) {
                continue;
            }
            let start_r = self.from(e).dist;
            let end_r = self.to(e).dist;
            let start_bc = self.from(e).beads;
            let end_bc = self.to(e).beads;
            if start_r >= end_r || start_bc == end_bc {
                continue;
            }
            let edge_size = self.len(e);
            for lower in start_bc..end_bc {
                let mut mid_r = self.strat.transition_thickness(lower) / 2;
                if mid_r > end_r {
                    mid_r = end_r;
                }
                if mid_r < start_r {
                    mid_r = start_r;
                }
                let mid_pos = edge_size * (mid_r - start_r) / (end_r - start_r);
                if self.e(e).trans == NONE {
                    self.trans.push(Vec::new());
                    let id = (self.trans.len() - 1) as u32;
                    self.em(e).trans = id;
                }
                let id = self.next_tm_id;
                self.next_tm_id += 1;
                let list = self.e(e).trans as usize;
                self.trans[list].push(TransitionMiddle {
                    pos: mid_pos,
                    lower,
                    radius: mid_r,
                    id,
                });
            }
        }
    }

    fn erase_transition(&mut self, edge: u32, id: u32) {
        let t = self.e(edge).trans;
        if t != NONE {
            self.trans[t as usize].retain(|m| m.id != id);
        }
    }

    fn filter_transition_mids(&mut self) {
        for e in self.edge_list() {
            if !self.has_transitions(e) {
                continue;
            }
            let list = self.e(e).trans as usize;
            let ab_size = self.len(e);
            let back = *self.trans[list].last().expect("non-empty");
            let to_dissolve_back = self.dissolve_nearby(e, back, ab_size - back.pos, self.transition_filter_dist, true, 0);
            let mut should_back = !to_dissolve_back.is_empty();
            for (redge, id) in to_dissolve_back {
                let Some(b) = self.trans[list].last().copied() else { break };
                self.dissolve_bead_count_region(e, b.lower + 1, b.lower, 0);
                self.erase_transition(redge, id);
            }
            let Some(back) = self.trans[list].last().copied() else { continue };
            {
                let tbc = back.lower;
                let half = ((1.0 - f64::from(self.strat.transition_anchor_pos(tbc)))
                    * self.strat.transitioning_length(tbc) as f64) as i64;
                should_back |= self.filter_end_of_central(e, ab_size - back.pos, half, tbc, 0);
            }
            if should_back {
                self.trans[list].pop();
            }
            if self.trans[list].is_empty() {
                continue;
            }
            let front = self.trans[list][0];
            let et = self.twin(e);
            let to_dissolve_front =
                self.dissolve_nearby(et, front, front.pos, self.transition_filter_dist, false, 0);
            let mut should_front = !to_dissolve_front.is_empty();
            for (redge, id) in to_dissolve_front {
                let Some(f) = self.trans[list].first().copied() else { break };
                self.dissolve_bead_count_region(et, f.lower, f.lower + 1, 0);
                self.erase_transition(redge, id);
            }
            let Some(front) = self.trans[list].first().copied() else { continue };
            {
                let tbc = front.lower;
                let half = (self.strat.transition_anchor_pos(tbc) * self.strat.transitioning_length(tbc) as f32) as i64;
                should_front |= self.filter_end_of_central(et, front.pos, half, tbc + 1, 0);
            }
            if should_front {
                self.trans[list].remove(0);
            }
        }
    }

    fn dissolve_nearby(
        &self,
        edge_to_start: u32,
        origin: TransitionMiddle,
        traveled: i64,
        max_dist: i64,
        going_up: bool,
        depth: u32,
    ) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        if traveled > max_dist || depth > MAX_DEPTH {
            return out;
        }
        let mut should_dissolve = true;
        let twin = self.twin(edge_to_start);
        let mut edge = self.next(edge_to_start);
        while edge != NONE && edge != twin {
            if !self.central(edge) {
                edge = self.rot(edge);
                continue;
            }
            let ab_size = self.len(edge);
            let is_aligned = self.is_upward(edge);
            let aligned = if is_aligned { edge } else { self.twin(edge) };
            let mut seen = false;
            let radius_here = self.from(edge).dist;
            let odd = (origin.lower % 2 != 0) == going_up;
            let width_dev = (origin.radius - radius_here).abs() * 2;
            let line_dev = if odd { width_dev } else { width_dev / 2 };
            if line_dev > self.allowed_filter_deviation {
                should_dissolve = false;
            }
            if should_dissolve && aligned != NONE && self.has_transitions(aligned) {
                let list = self.e(aligned).trans as usize;
                for t in &self.trans[list] {
                    let pos = if is_aligned { t.pos } else { ab_size - t.pos };
                    if traveled + pos < max_dist && t.lower == origin.lower {
                        out.push((aligned, t.id));
                        seen = true;
                    }
                }
            }
            if should_dissolve && !seen {
                let here = self.dissolve_nearby(edge, origin, traveled + ab_size, max_dist, going_up, depth + 1);
                if here.is_empty() {
                    return Vec::new();
                }
                out.extend(here);
                should_dissolve = !out.is_empty();
            }
            edge = self.rot(edge);
        }
        if !should_dissolve {
            out.clear();
        }
        out
    }

    fn dissolve_bead_count_region(&mut self, edge_to_start: u32, from_bc: i64, to_bc: i64, depth: u32) {
        if depth > MAX_DEPTH {
            return;
        }
        let to = self.e(edge_to_start).to;
        if self.n(to).beads != from_bc {
            return;
        }
        self.nm(to).beads = to_bc;
        let twin = self.twin(edge_to_start);
        let mut edge = self.next(edge_to_start);
        while edge != NONE && edge != twin {
            if self.central(edge) {
                self.dissolve_bead_count_region(edge, from_bc, to_bc, depth + 1);
            }
            edge = self.rot(edge);
        }
    }

    fn filter_end_of_central(&mut self, edge_to_start: u32, traveled: i64, max_dist: i64, replacing: i64, depth: u32) -> bool {
        if traveled > max_dist || depth > MAX_DEPTH {
            return false;
        }
        let mut is_end = true;
        let mut should = false;
        let twin = self.twin(edge_to_start);
        let mut next = self.next(edge_to_start);
        while next != NONE && next != twin {
            if self.central(next) {
                let length = self.len(next);
                should |= self.filter_end_of_central(next, traveled + length, max_dist, replacing, depth + 1);
                is_end = false;
            }
            next = self.rot(next);
        }
        if is_end && traveled < max_dist {
            should = true;
        }
        if should {
            let to = self.e(edge_to_start).to;
            self.nm(to).beads = replacing;
        }
        should
    }

    fn generate_all_transition_ends(&mut self) {
        for e in self.edge_list() {
            if !self.has_transitions(e) {
                continue;
            }
            let list = self.trans[self.e(e).trans as usize].clone();
            for t in list {
                self.generate_transition_ends(e, t.pos, t.lower);
            }
        }
    }

    fn generate_transition_ends(&mut self, e: u32, mid_pos: i64, lower: i64) {
        let ab_size = self.len(e);
        let transition_length = self.strat.transitioning_length(lower);
        let mid_position = self.strat.transition_anchor_pos(lower);
        let mid_rest = f64::from(mid_position);
        {
            let start_pos = ab_size - mid_pos;
            let half = (mid_position * transition_length as f32) as i64;
            let end_pos = start_pos + half;
            let t = self.twin(e);
            self.generate_transition_end(t, start_pos, end_pos, half, mid_rest, 0.0, lower, 0);
        }
        {
            let start_pos = mid_pos;
            let half = ((1.0 - f64::from(mid_position)) * transition_length as f64) as i64;
            let end_pos = mid_pos + half;
            self.generate_transition_end(e, start_pos, end_pos, half, mid_rest, 1.0, lower, 0);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn generate_transition_end(
        &mut self,
        edge: u32,
        start_pos: i64,
        end_pos: i64,
        half: i64,
        start_rest: f64,
        end_rest: f64,
        lower: i64,
        depth: u32,
    ) -> bool {
        if edge == NONE || depth > MAX_DEPTH {
            return false;
        }
        let ab_size = self.len(edge);
        let going_up = end_rest > start_rest;
        if !self.central(edge) {
            return false;
        }
        if end_pos > ab_size {
            let rest = (end_rest - (start_rest - end_rest) * (end_pos - ab_size) as f64 / (start_pos - end_pos) as f64) as f32;
            let twin = self.twin(edge);
            let mut central_count = 0;
            let mut o = self.next(edge);
            while o != NONE && o != twin {
                if self.central(o) {
                    central_count += 1;
                }
                o = self.rot(o);
            }
            let mut is_only_going_down = true;
            let mut has_recursed = false;
            let mut o = self.next(edge);
            while o != NONE && o != twin {
                let next = self.rot(o);
                if !self.central(o) {
                    o = next;
                    continue;
                }
                if central_count > 1 && going_up && self.is_going_down(o, 0, end_pos - ab_size + half, lower, 0) {
                    o = next;
                    continue;
                }
                let down =
                    self.generate_transition_end(o, 0, end_pos - ab_size, half, f64::from(rest), end_rest, lower, depth + 1);
                is_only_going_down &= down;
                o = next;
                has_recursed = true;
            }
            if !going_up || (has_recursed && !is_only_going_down) {
                let to = self.e(edge).to;
                self.nm(to).ratio = rest;
                self.nm(to).beads = lower;
            }
            return is_only_going_down;
        }
        let is_lower_end = end_rest == 0.0;
        let (upward, pos) = if self.is_upward(edge) {
            (edge, end_pos)
        } else {
            (self.twin(edge), ab_size - end_pos)
        };
        if !self.has_ends(upward) {
            self.ends.push(VecDeque::new());
            let id = (self.ends.len() - 1) as u32;
            self.em(upward).ends = id;
        }
        let list = &mut self.ends[self.edges[upward as usize].ends as usize];
        let te = TransitionEnd { pos, lower, is_lower_end };
        if list.is_empty() || pos < list[0].pos {
            list.push_front(te);
        } else {
            list.push_back(te);
        }
        false
    }

    fn is_going_down(&self, o: u32, traveled: i64, max_dist: i64, lower: i64, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        if self.to(o).dist == 0 {
            return true;
        }
        let is_upward = self.to(o).dist >= self.from(o).dist;
        let upward = if is_upward { o } else { self.twin(o) };
        if self.to(o).beads > lower + 1 {
            return false;
        }
        let length = self.len(o);
        if upward != NONE && self.has_transitions(upward) {
            let list = &self.trans[self.e(upward).trans as usize];
            let mid = if is_upward { list[0] } else { list[list.len() - 1] };
            if mid.lower == lower
                && ((is_upward && mid.pos + traveled < max_dist) || (!is_upward && length - mid.pos + traveled < max_dist))
            {
                return true;
            }
        }
        if traveled + length > max_dist {
            return false;
        }
        let tb = self.to(o).beads;
        if tb <= lower && !(tb == lower && self.to(o).ratio > 0.0) {
            return true;
        }
        let mut is_only = true;
        let mut has_recursed = false;
        let twin = self.twin(o);
        let mut next = self.next(o);
        while next != NONE && next != twin {
            if self.central(next) {
                let d = self.is_going_down(next, traveled + length, max_dist, lower, depth + 1);
                is_only &= d;
                has_recursed = true;
            }
            next = self.rot(next);
        }
        has_recursed && is_only
    }

    fn apply_transitions(&mut self) {
        for e in self.edge_list() {
            let t = self.twin(e);
            if t == NONE || !self.has_ends(t) {
                continue;
            }
            let length = self.len(e);
            if !self.has_ends(e) {
                self.ends.push(VecDeque::new());
                let id = (self.ends.len() - 1) as u32;
                self.em(e).ends = id;
            }
            let twin_list = self.e(t).ends as usize;
            let own = self.e(e).ends as usize;
            let moved: Vec<TransitionEnd> = self.ends[twin_list].drain(..).collect();
            for end in moved {
                self.ends[own].push_back(TransitionEnd {
                    pos: length - end.pos,
                    lower: end.lower,
                    is_lower_end: end.is_lower_end,
                });
            }
        }
        for e in self.edge_list() {
            if !self.has_ends(e) {
                continue;
            }
            let list = self.e(e).ends as usize;
            let mut ends: Vec<TransitionEnd> = self.ends[list].iter().copied().collect();
            ends.sort_by_key(|t| t.pos);
            self.ends[list] = ends.iter().copied().collect();
            let from = self.e(e).from;
            let to = self.e(e).to;
            let a = self.n(from).p;
            let b = self.n(to).p;
            let ab = b - a;
            let ab_size = ab.norm();
            let mut last = e;
            for t in ends {
                let new_bc = if t.is_lower_end { t.lower } else { t.lower + 1 };
                let end_pos = t.pos;
                let close = if end_pos < ab_size / 2 { from } else { to };
                if (end_pos < SNAP_DIST || end_pos > ab_size - SNAP_DIST) && self.n(close).beads == new_bc {
                    self.nm(close).ratio = 0.0;
                    continue;
                }
                let mid = a + normal(ab, end_pos);
                last = self.insert_node(last, mid, new_bc);
            }
        }
    }

    // ------------------------------------------------------ segment output

    fn has_beading(&self, n: u32) -> bool {
        self.n(n).beading != NONE
    }

    fn set_beading(&mut self, n: u32, b: BeadingPropagation) {
        self.beadings.push(b);
        let id = (self.beadings.len() - 1) as u32;
        self.nm(n).beading = id;
    }

    fn generate_segments(&mut self) {
        let mut mids: Vec<u32> = self
            .edge_list()
            .into_iter()
            .filter(|&e| self.e(e).prev != NONE && self.next(e) != NONE && self.is_upward(e))
            .collect();
        // libslic3r's comparator: higher `to` R first; among equal R, flat
        // edges first, ordered by their distance to go up.
        let keys: HashMap<u32, (i64, u8, i64)> = mids
            .iter()
            .map(|&e| {
                let flat = self.from(e).dist == self.to(e).dist;
                let up = if flat {
                    let m = i64::MAX;
                    let a = self.dist_to_go_up(e, 0).unwrap_or(m);
                    let b = self.dist_to_go_up(self.twin(e), 0).unwrap_or(m);
                    a.min(b).saturating_sub(self.len(e))
                } else {
                    0
                };
                (e, (-self.to(e).dist, u8::from(!flat), up))
            })
            .collect();
        mids.sort_by_key(|e| keys[e]);

        for n in self.node_list() {
            let node = *self.n(n);
            if node.beads <= 0 {
                continue;
            }
            let b = if node.ratio == 0.0 {
                self.strat.compute(node.dist * 2, node.beads)
            } else {
                let low = self.strat.compute(node.dist * 2, node.beads);
                let high = self.strat.compute(node.dist * 2, node.beads + 1);
                interpolate(&low, 1.0 - f64::from(node.ratio), &high)
            };
            self.set_beading(n, BeadingPropagation::new(b));
        }
        self.propagate_upward(&mids);
        self.propagate_downward(&mids);
        self.generate_junctions();
        self.connect_junctions();
        self.generate_local_maxima_single_beads();
    }

    fn propagate_upward(&mut self, mids: &[u32]) {
        for &e in mids.iter().rev() {
            let (from, to) = (self.e(e).from, self.e(e).to);
            if self.n(to).beads >= 0 || !self.has_beading(from) || self.has_beading(to) {
                continue;
            }
            let length = self.len(e);
            let mut upper = self.beadings[self.n(from).beading as usize].clone();
            upper.dist_to_bottom_source += length;
            upper.is_upward_propagated_only = true;
            self.set_beading(to, upper);
        }
    }

    fn propagate_downward(&mut self, mids: &[u32]) {
        for &e in mids {
            if self.central(e) {
                continue;
            }
            let (from, to) = (self.e(e).from, self.e(e).to);
            if self.n(from).dist == self.n(to).dist && self.has_beading(from) && !self.has_beading(to) {
                let t = self.twin(e);
                self.propagate_downward_edge(t);
            } else {
                self.propagate_downward_edge(e);
            }
        }
    }

    fn propagate_downward_edge(&mut self, e: u32) {
        if e == NONE {
            return;
        }
        let length = self.len(e);
        let to = self.e(e).to;
        let from = self.e(e).from;
        let Some(top_id) = self.get_or_create_beading(to) else { return };
        let top = self.beadings[top_id as usize].clone();
        if !self.has_beading(from) {
            let mut p = top;
            p.dist_from_top_source += length;
            self.set_beading(from, p);
        } else {
            let bid = self.n(from).beading as usize;
            let bottom = self.beadings[bid].clone();
            let total = top.dist_from_top_source + length + bottom.dist_to_bottom_source;
            let denom = total.min(self.beading_propagation_transition_dist);
            let ratio = f64::from(bottom.dist_to_bottom_source as f32 / denom as f32).max(0.0);
            if ratio >= 1.0 {
                let mut b = top;
                b.dist_from_top_source += length;
                self.beadings[bid] = b;
            } else {
                let merged = interpolate_switching(&top.beading, ratio, &bottom.beading, self.n(from).dist);
                self.beadings[bid] = BeadingPropagation::new(merged);
            }
        }
    }

    fn get_or_create_beading(&mut self, n: u32) -> Option<u32> {
        if !self.has_beading(n) {
            if self.n(n).beads == -1 {
                if let Some(b) = self.nearest_beading(n, 100_000) {
                    return Some(b);
                }
                let mut dist = i64::MAX;
                let first = self.n(n).incident;
                let mut e = first;
                let mut guard = 0;
                while e != NONE {
                    dist = dist.min(self.to(e).dist + self.len(e));
                    e = self.rot(e);
                    guard += 1;
                    if e == first || guard > 10_000 {
                        break;
                    }
                }
                if dist == i64::MAX {
                    return None;
                }
                self.nm(n).beads = self.strat.optimal_bead_count(dist * 2);
            }
            let node = *self.n(n);
            let b = self.strat.compute(node.dist * 2, node.beads);
            self.set_beading(n, BeadingPropagation::new(b));
        }
        Some(self.n(n).beading)
    }

    fn nearest_beading(&self, n: u32, max_dist: i64) -> Option<u32> {
        let mut heap: BinaryHeap<std::cmp::Reverse<(i64, u64, u32)>> = BinaryHeap::new();
        let mut seq = 0u64;
        let first = self.n(n).incident;
        let mut o = first;
        let mut guard = 0;
        while o != NONE {
            heap.push(std::cmp::Reverse((self.len(o), seq, o)));
            seq += 1;
            o = self.rot(o);
            guard += 1;
            if o == first || guard > 10_000 {
                break;
            }
        }
        for _ in 0..BEAD_SEARCH_MAX {
            let std::cmp::Reverse((d, _, e)) = heap.pop()?;
            if d > max_dist {
                return None;
            }
            let to = self.e(e).to;
            if self.has_beading(to) {
                return Some(self.n(to).beading);
            }
            let twin = self.twin(e);
            let mut f = self.next(e);
            while f != NONE && f != twin {
                heap.push(std::cmp::Reverse((d + self.len(f), seq, f)));
                seq += 1;
                f = self.rot(f);
            }
        }
        None
    }

    fn generate_junctions(&mut self) {
        for e in self.edge_list() {
            let (from, to) = (self.e(e).from, self.e(e).to);
            if self.n(from).dist > self.n(to).dist {
                continue;
            }
            let start_r = self.n(to).dist;
            let end_r = self.n(from).dist;
            if (self.n(from).beads == self.n(to).beads && self.n(from).beads >= 0) || end_r >= start_r {
                continue;
            }
            let Some(bid) = self.get_or_create_beading(to) else { continue };
            let beading = self.beadings[bid as usize].beading.clone();
            self.junctions.push(Vec::new());
            let jid = (self.junctions.len() - 1) as u32;
            self.em(e).junctions = jid;
            let a = self.n(to).p;
            let b = self.n(from).p;
            let ab = b - a;
            let n = beading.toolpath_locations.len() as i64;
            let mut j = (n.max(1) - 1) / 2;
            while j >= 0 && j < n {
                if beading.toolpath_locations[j as usize] <= start_r + 1 {
                    break;
                }
                j -= 1;
            }
            if j + 1 < n
                && beading.toolpath_locations[(j + 1) as usize] <= start_r + 5000
                && beading.total_thickness < start_r + 5000
            {
                j += 1;
            }
            let mut out = Vec::new();
            while j >= 0 && j < n {
                let bead_r = beading.toolpath_locations[j as usize];
                if bead_r < end_r {
                    break;
                }
                let mut p = a + ab * (bead_r - start_r) / (end_r - start_r);
                if bead_r > start_r - 5000 {
                    p = a;
                }
                out.push(Junction {
                    p,
                    w: beading.bead_widths[j as usize],
                    perimeter_index: j as usize,
                });
                j -= 1;
            }
            self.junctions[jid as usize] = out;
        }
    }

    fn junctions_of(&self, e: u32) -> Vec<Junction> {
        let j = self.e(e).junctions;
        if j == NONE { Vec::new() } else { self.junctions[j as usize].clone() }
    }

    fn quad_max_r_edge_to(&self, qs: u32) -> u32 {
        let mut max_r = -1;
        let mut ret = NONE;
        let mut e = qs;
        let mut guard = 0;
        while e != NONE && guard < 100_000 {
            let r = self.to(e).dist;
            if r > max_r {
                max_r = r;
                ret = e;
            }
            e = self.next(e);
            guard += 1;
        }
        if ret != NONE && self.next(ret) == NONE && self.to(ret).dist - 5000 < self.from(ret).dist {
            ret = self.e(ret).prev;
        }
        ret
    }

    fn connect_junctions(&mut self) {
        let mut unprocessed = DenseSet::new();
        for e in self.edge_list() {
            if self.e(e).prev == NONE {
                unprocessed.insert(e);
            }
        }
        let mut passed_odd: HashSet<u32> = HashSet::new();
        while let Some(&domain_start) = unprocessed.items.first() {
            let mut qs = domain_start;
            let mut new_domain_start = true;
            let mut guard = 0;
            loop {
                guard += 1;
                unprocessed.erase(qs);
                if guard > 1_000_000 {
                    break;
                }
                let mut qe = qs;
                while self.next(qe) != NONE {
                    qe = self.next(qe);
                }
                let to_peak = self.quad_max_r_edge_to(qs);
                if to_peak == NONE || self.next(to_peak) == NONE {
                    break;
                }
                let from_peak = self.next(to_peak);
                let mut from_j = self.junctions_of(to_peak);
                let mut to_j = self.junctions_of(self.twin(from_peak));
                let tp_prev = self.e(to_peak).prev;
                if tp_prev != NONE {
                    let prev_j = self.junctions_of(tp_prev);
                    while let (Some(l), Some(f)) = (from_j.last(), prev_j.first()) {
                        if l.perimeter_index <= f.perimeter_index {
                            from_j.pop();
                        } else {
                            break;
                        }
                    }
                    from_j.extend(prev_j);
                }
                let fp_next = self.next(from_peak);
                if fp_next != NONE {
                    let next_j = self.junctions_of(self.twin(fp_next));
                    while let (Some(l), Some(f)) = (to_j.last(), next_j.first()) {
                        if l.perimeter_index <= f.perimeter_index {
                            to_j.pop();
                        } else {
                            break;
                        }
                    }
                    to_j.extend(next_j);
                }
                let count = from_j.len().min(to_j.len());
                let qs_to = self.e(qs).to;
                let qe_from = self.e(qe).from;
                let qs_next = self.next(qs);
                for rev in 0..count {
                    let from = from_j[from_j.len() - 1 - rev];
                    let to = to_j[to_j.len() - 1 - rev];
                    let nqs = *self.n(qs_to);
                    let nqe = *self.n(qe_from);
                    let from_is_odd = nqs.beads > 0
                        && nqs.beads % 2 == 1
                        && nqs.ratio == 0.0
                        && rev == count - 1
                        && shorter_then(from.p - nqs.p, 5000);
                    let to_is_odd = nqe.beads > 0
                        && nqe.beads % 2 == 1
                        && nqe.ratio == 0.0
                        && rev == count - 1
                        && shorter_then(to.p - nqe.p, 5000);
                    let is_odd_segment = from_is_odd && to_is_odd;
                    if is_odd_segment && qs_next != NONE && passed_odd.contains(&self.twin(qs_next)) {
                        continue;
                    }
                    let from_3way = from_is_odd && self.node_is_multi_intersection(qs_to);
                    let to_3way = to_is_odd && self.node_is_multi_intersection(qe_from);
                    passed_odd.insert(qs_next);
                    self.add_toolpath_segment(from, to, is_odd_segment, new_domain_start, from_3way, to_3way);
                }
                new_domain_start = false;
                qs = self.next_unconnected(qs);
                if qs == domain_start || qs == NONE {
                    break;
                }
            }
            unprocessed.erase(domain_start);
        }
    }

    fn add_toolpath_segment(&mut self, from: Junction, to: Junction, is_odd: bool, force_new: bool, from_3way: bool, to_3way: bool) {
        if from == to {
            return;
        }
        let inset = from.perimeter_index;
        if inset >= self.toolpaths.len() {
            self.toolpaths.resize_with(inset + 1, Vec::new);
        }
        let lines = &mut self.toolpaths[inset];
        let mut force = force_new;
        match lines.last() {
            None => force = true,
            Some(l) => {
                if l.is_odd != is_odd || l.junctions.last().is_none_or(|j| j.perimeter_index != inset) {
                    force = true;
                }
            }
        }
        if !force {
            let last = lines.last_mut().expect("checked");
            let lj = *last.junctions.last().expect("checked");
            if shorter_then(lj.p - from.p, 10_000) && (lj.w - from.w).abs() < 10_000 && !from_3way {
                last.junctions.push(to);
                return;
            }
            if shorter_then(lj.p - to.p, 10_000) && (lj.w - to.w).abs() < 10_000 && !to_3way {
                last.junctions.push(from);
                return;
            }
        }
        lines.push(ExtrusionLine {
            inset_idx: inset,
            is_odd,
            is_closed: false,
            junctions: vec![from, to],
        });
    }

    fn generate_local_maxima_single_beads(&mut self) {
        for n in self.node_list() {
            if !self.has_beading(n) {
                continue;
            }
            let beading = &self.beadings[self.n(n).beading as usize].beading;
            if beading.bead_widths.len() % 2 == 1 && self.node_is_local_max(n, true) && !self.node_is_central(n) {
                let inset = beading.bead_widths.len() / 2;
                let width = beading.bead_widths[inset];
                let p = self.n(n).p;
                if inset >= self.toolpaths.len() {
                    self.toolpaths.resize_with(inset + 1, Vec::new);
                }
                let r = width / 8;
                let mut line = ExtrusionLine {
                    inset_idx: inset,
                    is_odd: true,
                    is_closed: false,
                    junctions: Vec::with_capacity(6),
                };
                for s in 0..6 {
                    let a = (2.0 * std::f64::consts::PI / 6.0 * f64::from(s)) as f32;
                    let off = P::new(
                        (r as f32 * a.cos()).round() as i64,
                        (r as f32 * a.sin()).round() as i64,
                    );
                    line.junctions.push(Junction {
                        p: p + off,
                        w: width,
                        perimeter_index: inset,
                    });
                }
                self.toolpaths[inset].push(line);
            }
        }
    }
}

/// `SkeletalTrapezoidation::interpolate(left, ratio, right)`.
fn interpolate(left: &Beading, ratio_left: f64, right: &Beading) -> Beading {
    let ratio_right = (1.0 - ratio_left) as f32;
    let mut ret = if left.total_thickness > right.total_thickness {
        left.clone()
    } else {
        right.clone()
    };
    let n = left.bead_widths.len().min(right.bead_widths.len());
    for i in 0..n {
        if left.bead_widths[i] == 0 || right.bead_widths[i] == 0 {
            ret.bead_widths[i] = 0;
        } else {
            ret.bead_widths[i] = (ratio_left * left.bead_widths[i] as f64
                + f64::from(ratio_right) * right.bead_widths[i] as f64) as i64;
        }
        if i < left.toolpath_locations.len() && i < right.toolpath_locations.len() && i < ret.toolpath_locations.len() {
            ret.toolpath_locations[i] = (ratio_left * left.toolpath_locations[i] as f64
                + f64::from(ratio_right) * right.toolpath_locations[i] as f64) as i64;
        }
    }
    ret
}

/// `interpolate(left, ratio, right, switching_radius)`.
fn interpolate_switching(left: &Beading, ratio_left: f64, right: &Beading, switching_radius: i64) -> Beading {
    let ret = interpolate(left, ratio_left, right);
    let len = left.toolpath_locations.len() as i64;
    let mut next = len - 1;
    while next >= 0 {
        if switching_radius > left.toolpath_locations[next as usize] {
            break;
        }
        next -= 1;
    }
    if next < 0 || next + 1 == len {
        return ret;
    }
    let i = next as usize;
    if i >= right.toolpath_locations.len() || i >= ret.toolpath_locations.len() {
        return ret;
    }
    if ret.toolpath_locations[i] > switching_radius {
        let denom = (left.toolpath_locations[i] - right.toolpath_locations[i]) as f32;
        let mut new_ratio = (switching_radius - right.toolpath_locations[i]) as f32 / denom;
        new_ratio = (new_ratio + 0.1).min(1.0);
        return interpolate(left, f64::from(new_ratio), right);
    }
    ret
}

/// `LinearAlg2D::isInsideCorner`.
fn is_inside_corner(a: P, b: P, c: P, q: P) -> bool {
    let ba = normal(a - b, 10_000);
    let bc = normal(c - b, 10_000);
    let bq = ((q.x - b.x) as f64, (q.y - b.y) as f64);
    let perp = (-bq.1, bq.0);
    let pa = ba.x as f64 * perp.0 + ba.y as f64 * perp.1;
    let pc = bc.x as f64 * perp.0 + bc.y as f64 * perp.1;
    if (pa > 0.0) != (pc > 0.0) {
        pa > 0.0
    } else {
        let qa = ba.x as f64 * bq.0 + ba.y as f64 * bq.1;
        let qc = bc.x as f64 * bq.0 + bc.y as f64 * bq.1;
        (qc < qa) == (pa > 0.0)
    }
}

/// `VoronoiUtils::discretize_parabola`.
fn discretize_parabola(p: P, a: P, b: P, start: P, end: P, step: i64, transitioning_angle: f64) -> Vec<P> {
    let ab = b - a;
    let ab_size = ab.norm().max(1);
    let sx = (start - a).dot(ab) / ab_size;
    let ex = (end - a).dot(ab) / ab_size;
    let sxex = ex - sx;
    let px = (p - a).dot(ab) / ab_size;
    let (_, pxx) = dist_infinite_sq(a, b, p);
    let ppxx = pxx - p;
    let d = ppxx.norm();
    if d == 0 {
        return vec![start, end];
    }
    let rp = ppxx.perp();
    let rl = ((rp.x as f64).powi(2) + (rp.y as f64).powi(2)).sqrt();
    let (rc, rs) = (rp.x as f64 / rl, rp.y as f64 / rl);
    let marking_bound = (transitioning_angle * 0.5).atan();
    let mut msx = (-marking_bound * d as f64) as i64;
    let mut mex = (marking_bound * d as f64) as i64;
    let h = msx * msx / (2 * d) + d / 2;
    let mut ms = P::new(msx, h).rotated(rc, rs) + pxx;
    let mut me = P::new(mex, h).rotated(rc, rs) + pxx;
    let dir: i64 = if sx > ex { -1 } else { 1 };
    if dir < 0 {
        std::mem::swap(&mut ms, &mut me);
        std::mem::swap(&mut msx, &mut mex);
    }
    let mut add_ms = msx * dir > (sx - px) * dir && msx * dir < (ex - px) * dir;
    let mut add_me = mex * dir > (sx - px) * dir && mex * dir < (ex - px) * dir;
    let apex = P::new(0, d / 2).rotated(rc, rs) + pxx;
    let mut add_apex = (sx - px) * dir < 0 && (ex - px) * dir > 0;
    let step_count = ((ex - sx).abs() as f64 / step as f64).round() as i64;
    let mut out = vec![start];
    for s in 1..step_count {
        let x = sx + sxex * s / step_count - px;
        let y = x * x / (2 * d) + d / 2;
        if add_ms && msx * dir < x * dir {
            out.push(ms);
            add_ms = false;
        }
        if add_apex && x * dir > 0 {
            out.push(apex);
            add_apex = false;
        }
        if add_me && mex * dir < x * dir {
            out.push(me);
            add_me = false;
        }
        out.push(P::new(x, y).rotated(rc, rs) + pxx);
    }
    if add_apex {
        out.push(apex);
    }
    if add_me {
        out.push(me);
    }
    out.push(end);
    out
}
