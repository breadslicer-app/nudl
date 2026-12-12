//! The Voronoi diagram of the outline's segments, as Arachne needs it.
//!
//! Built by `boostvoronoi` (a Rust port of Boost.Polygon's sweep line, the
//! library Bambu Studio uses), then copied into an owned half-edge structure
//! so it can be repaired the way Bambu's `Geometry::VoronoiDiagram` does:
//! when the diagram shows one of the known Boost degeneracies (a finite edge
//! with a non-finite vertex, a missing vertex, an edge crossing its input
//! segment), the input is rotated by a few odd angles, the diagram rebuilt,
//! and its vertices rotated back (snapped exactly onto the input endpoints
//! they stand for).

use boostvoronoi::prelude::{Builder, Line as BvLine, SourceCategory};

use super::geom::P;

pub(crate) const NONE: u32 = u32::MAX;

/// What a cell was made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Category {
    SegmentStart,
    SegmentEnd,
    Segment,
    SinglePoint,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Cell {
    pub(crate) source: usize,
    pub(crate) category: Category,
    pub(crate) incident: u32,
}

impl Cell {
    pub(crate) fn contains_point(&self) -> bool {
        self.category != Category::Segment
    }
    pub(crate) fn contains_segment(&self) -> bool {
        self.category == Category::Segment
    }
    pub(crate) fn is_degenerate(&self) -> bool {
        self.incident == NONE
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Edge {
    pub(crate) cell: u32,
    pub(crate) v0: u32,
    pub(crate) twin: u32,
    pub(crate) next: u32,
    pub(crate) primary: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Vertex {
    pub(crate) x: f64,
    pub(crate) y: f64,
    /// An edge starting at the vertex (Boost's `incident_edge`).
    pub(crate) incident: u32,
    color: u64,
}

/// The input: closed polygons, each point starting the segment to the next.
pub(crate) struct Segments<'a> {
    pub(crate) polys: &'a [Vec<P>],
    /// (polygon, point) of each segment, in diagram source order.
    pub(crate) index: Vec<(usize, usize)>,
}

impl<'a> Segments<'a> {
    pub(crate) fn new(polys: &'a [Vec<P>]) -> Self {
        let mut index = Vec::new();
        for (pi, poly) in polys.iter().enumerate() {
            for i in 0..poly.len() {
                index.push((pi, i));
            }
        }
        Self { polys, index }
    }
    pub(crate) fn from(&self, s: usize) -> P {
        let (pi, i) = self.index[s];
        self.polys[pi][i]
    }
    pub(crate) fn to(&self, s: usize) -> P {
        let (pi, i) = self.index[s];
        let poly = &self.polys[pi];
        poly[(i + 1) % poly.len()]
    }
    /// (polygon, point) of the point a point cell stands for.
    pub(crate) fn point_index(&self, cell: &Cell) -> (usize, usize) {
        let (pi, i) = self.index[cell.source];
        match cell.category {
            Category::SegmentEnd => (pi, (i + 1) % self.polys[pi].len()),
            _ => (pi, i),
        }
    }
    pub(crate) fn point(&self, cell: &Cell) -> P {
        let (pi, i) = self.point_index(cell);
        self.polys[pi][i]
    }
    pub(crate) fn poly_point(&self, pi: usize, i: isize) -> P {
        let poly = &self.polys[pi];
        let n = poly.len() as isize;
        poly[i.rem_euclid(n) as usize]
    }
}

#[derive(Debug, Default)]
pub(crate) struct Diagram {
    pub(crate) cells: Vec<Cell>,
    pub(crate) edges: Vec<Edge>,
    pub(crate) vertices: Vec<Vertex>,
}

/// The range of edges of a segment cell that lies along its segment's
/// interior side (Bambu's `SegmentCellRange`): from `begin` (starting at the
/// segment's end point) to `end` (ending at its start point).
#[derive(Clone, Copy, Debug)]
pub(crate) struct SegmentCellRange {
    pub(crate) start_point: P,
    pub(crate) end_point: P,
    pub(crate) begin: u32,
    pub(crate) end: u32,
}

impl SegmentCellRange {
    pub(crate) fn is_valid(&self) -> bool {
        self.begin != NONE && self.end != NONE
    }
}

impl Diagram {
    pub(crate) fn v1(&self, e: u32) -> u32 {
        self.edges[self.edges[e as usize].twin as usize].v0
    }
    pub(crate) fn is_finite(&self, e: u32) -> bool {
        self.edges[e as usize].v0 != NONE && self.v1(e) != NONE
    }
    pub(crate) fn vertex_point(&self, v: u32) -> P {
        let vx = &self.vertices[v as usize];
        P::new(vx.x.round() as i64, vx.y.round() as i64)
    }
    fn vertex_is_finite(&self, v: u32) -> bool {
        let vx = &self.vertices[v as usize];
        vx.x.is_finite() && vx.y.is_finite()
    }

    /// Bambu's `VoronoiUtils::compute_segment_cell_range`.
    pub(crate) fn segment_cell_range(&self, cell: &Cell, segs: &[(P, P)]) -> SegmentCellRange {
        let (from, to) = segs[cell.source];
        let mut range = SegmentCellRange {
            start_point: to,
            end_point: from,
            begin: NONE,
            end: NONE,
        };
        let mut seen_possible_start = false;
        let mut after_start = false;
        let mut ending_set_before_start = false;
        let first = cell.incident;
        let mut e = first;
        loop {
            if self.is_finite(e) {
                let v0 = self.vertex_point(self.edges[e as usize].v0);
                let v1 = self.vertex_point(self.v1(e));
                if v0 == to && !after_start {
                    range.begin = e;
                    seen_possible_start = true;
                } else if seen_possible_start {
                    after_start = true;
                }
                if v1 == from && (range.end == NONE || ending_set_before_start) {
                    ending_set_before_start = !after_start;
                    range.end = e;
                }
            }
            e = self.edges[e as usize].next;
            if e == first || e == NONE {
                break;
            }
        }
        range
    }

    fn has_known_issue(&self, segs: &[(P, P)]) -> bool {
        for e in 0..self.edges.len() as u32 {
            let edge = &self.edges[e as usize];
            let v1 = self.v1(e);
            if edge.v0 != NONE && v1 != NONE && (!self.vertex_is_finite(edge.v0) || !self.vertex_is_finite(v1)) {
                return true;
            }
        }
        for cell in &self.cells {
            if cell.is_degenerate() || !cell.contains_segment() {
                continue;
            }
            let range = self.segment_cell_range(cell, segs);
            if !range.is_valid() {
                return true;
            }
            let (from, to) = segs[cell.source];
            let (fx, fy) = (from.x as f64, from.y as f64);
            let (vx, vy) = ((to.x - from.x) as f64, (to.y - from.y) as f64);
            let mut e = range.begin;
            let mut guard = 0;
            while e != range.end {
                if !self.is_finite(e) {
                    return true;
                }
                let v = &self.vertices[self.v1(e) as usize];
                if vx * (v.y - fy) - vy * (v.x - fx) < 0.0 {
                    return true;
                }
                e = self.edges[e as usize].next;
                guard += 1;
                if e == NONE || guard > 100_000 {
                    return true;
                }
            }
        }
        false
    }
}

fn build_raw(segs: &[(P, P)]) -> Option<Diagram> {
    let lines: Vec<BvLine<i32>> = segs
        .iter()
        .map(|(a, b)| BvLine::from([a.x as i32, a.y as i32, b.x as i32, b.y as i32]))
        .collect();
    let vd = Builder::<i32>::default().with_segments(lines.iter()).ok()?.build().ok()?;
    let cells = vd
        .cells()
        .iter()
        .map(|c| Cell {
            source: c.source_index().usize(),
            category: match c.source_category() {
                SourceCategory::SegmentStart => Category::SegmentStart,
                SourceCategory::SegmentEnd => Category::SegmentEnd,
                SourceCategory::Segment => Category::Segment,
                SourceCategory::SinglePoint => Category::SinglePoint,
            },
            incident: c.get_incident_edge().map_or(NONE, |e| e.usize() as u32),
        })
        .collect();
    let mut edges = Vec::with_capacity(vd.edges().len());
    for e in vd.edges() {
        edges.push(Edge {
            cell: e.cell().map_or(NONE, |c| c.usize() as u32),
            v0: e.vertex0().map_or(NONE, |v| v.usize() as u32),
            twin: e.twin().map_or(NONE, |t| t.usize() as u32),
            next: e.next().map_or(NONE, |t| t.usize() as u32),
            primary: e.is_primary(),
        });
    }
    let vertices = vd
        .vertices()
        .iter()
        .map(|v| Vertex {
            x: v.x(),
            y: v.y(),
            incident: v.get_incident_edge().map_or(NONE, |e| e.usize() as u32),
            color: 0,
        })
        .collect();
    Some(Diagram {
        cells,
        edges,
        vertices,
    })
}

fn rotate(p: P, c: f64, s: f64) -> P {
    let (x, y) = (p.x as f64, p.y as f64);
    P::new((c * x - s * y).round() as i64, (c * y + s * x).round() as i64)
}

/// The diagram of `segs` (Bambu's `construct_voronoi` with
/// `try_to_repair_if_needed`). `None` when Boost fails outright.
pub(crate) fn construct(segs: &[(P, P)]) -> Option<Diagram> {
    let vd = build_raw(segs)?;
    if !vd.has_known_issue(segs) {
        return Some(vd);
    }
    let mut last = None;
    for angle in [
        std::f64::consts::PI / 6.0,
        std::f64::consts::PI / 5.0,
        std::f64::consts::PI / 7.0,
        std::f64::consts::PI / 11.0,
    ] {
        let (s, c) = angle.sin_cos();
        let rotated: Vec<(P, P)> = segs.iter().map(|(a, b)| (rotate(*a, c, s), rotate(*b, c, s))).collect();
        let Some(mut vd) = build_raw(&rotated) else { continue };
        let issue = vd.has_known_issue(&rotated);
        // Mark the vertices standing for input endpoints, so they come back
        // exactly onto the unrotated endpoints.
        for ci in 0..vd.cells.len() {
            let cell = vd.cells[ci];
            if cell.is_degenerate() || !cell.contains_segment() {
                continue;
            }
            let range = vd.segment_cell_range(&cell, &rotated);
            if !range.is_valid() {
                continue;
            }
            let v_end = vd.v1(range.end);
            if v_end != NONE && vd.vertices[v_end as usize].color == 0 {
                vd.vertices[v_end as usize].color = (cell.source as u64 + 1) << 1;
            }
            let v_begin = vd.edges[range.begin as usize].v0;
            if v_begin != NONE && vd.vertices[v_begin as usize].color == 0 {
                vd.vertices[v_begin as usize].color = ((cell.source as u64 + 1) << 1) | 1;
            }
        }
        let (s2, c2) = (-angle).sin_cos();
        for v in &mut vd.vertices {
            if v.color == 0 {
                let (x, y) = (v.x, v.y);
                v.x = c2 * x - s2 * y;
                v.y = c2 * y + s2 * x;
            } else {
                let seg = ((v.color >> 1) - 1) as usize;
                let p = if v.color & 1 == 1 { segs[seg].1 } else { segs[seg].0 };
                v.x = p.x as f64;
                v.y = p.y as f64;
            }
            v.color = 0;
        }
        if !issue {
            return Some(vd);
        }
        last = Some(vd);
    }
    last
}
