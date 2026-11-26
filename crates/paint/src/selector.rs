//! Bambu Studio's `TriangleSelector` (`libslic3r/TriangleSelector.cpp`),
//! line by line: every original triangle is the root of a tree of
//! subdivisions (1, 2 or 3 sides split at their midpoints), each leaf has a
//! state. Sub-triangles share midpoints with their neighbours, so the
//! painting stays a conforming mesh. Floats are `f32` as in libslic3r, so
//! splits and strings match Bambu's.

use std::collections::VecDeque;

use crate::State;
use crate::cursor::{ClippingPlane, Cursor};
use crate::data::PaintData;
use crate::math::{Vec3, midpoint, normal_matrix, normalized, squared_norm, sub};
use crate::mesh::{face_neighbors, face_normals};

/// One node of a triangle's split tree.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Triangle {
    /// Indices into the selector's vertices.
    pub(crate) verts: [i32; 3],
    /// The original triangle this one comes from.
    pub(crate) source: i32,
    pub(crate) children: [i32; 4],
    splits: u8,
    /// The vertex opposite the split side (1 split), shared by the two
    /// split sides (2 splits); 0 for 3 splits.
    special: u8,
    state: State,
    selected_by_seed_fill: bool,
    valid: bool,
}

impl Triangle {
    fn new(a: i32, b: i32, c: i32, source: i32, state: State) -> Self {
        Self {
            verts: [a, b, c],
            source,
            children: [-1; 4],
            splits: 0,
            special: 0,
            state,
            selected_by_seed_fill: false,
            valid: true,
        }
    }
    fn set_division(&mut self, sides: i32, special: i32) {
        self.splits = sides as u8;
        self.special = special as u8;
    }
    fn is_split(&self) -> bool {
        self.splits != 0
    }
    fn split_sides(&self) -> i32 {
        i32::from(self.splits)
    }
    fn special_side(&self) -> i32 {
        i32::from(self.special)
    }
    fn set_state(&mut self, s: State) {
        debug_assert!(!self.is_split());
        self.state = s;
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Vertex {
    pub(crate) v: Vec3,
    ref_cnt: i32,
    /// Next free vertex while released (Bambu keeps it in `v`'s bytes).
    next_free: i32,
}

impl Vertex {
    fn new(v: Vec3) -> Self {
        Self { v, ref_cnt: 0, next_free: -1 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Partition {
    First,
    Second,
}

#[inline]
fn next3(i: i32) -> i32 {
    if i == 2 { 0 } else { i + 1 }
}
#[inline]
fn prev3(i: i32) -> i32 {
    if i == 0 { 2 } else { i - 1 }
}
#[inline]
fn get(v: [i32; 3], i: i32) -> i32 {
    v[i as usize]
}

/// A mesh's painting (see the crate documentation).
#[derive(Clone, Debug)]
pub struct TriangleSelector {
    mesh_vertices: Vec<Vec3>,
    mesh_faces: Vec<[u32; 3]>,
    neighbors: Vec<[i32; 3]>,
    face_normals: Vec<Vec3>,
    vertices: Vec<Vertex>,
    triangles: Vec<Triangle>,
    invalid_triangles: i32,
    edge_limit_sqr: f32,
    orig_size_vertices: i32,
    orig_size_indices: i32,
    cursor: Option<Cursor>,
    old_cursor_radius_sqr: f32,
    free_triangles_head: i32,
    free_vertices_head: i32,
    /// nudl's addition (not in Bambu): the original faces brushes, fills
    /// and `set_facet` may have changed since [`Self::take_touched`], so a
    /// renderer updates only those.
    touched: Vec<u32>,
}

/// A triangle mesh: vertices and the faces' vertex indices.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facets {
    pub vertices: Vec<Vec3>,
    pub indices: Vec<[u32; 3]>,
}

impl TriangleSelector {
    /// A selector on a mesh, nothing painted. Faces must index `vertices`;
    /// neighbours come from shared vertex indices, so a mesh whose vertices
    /// are not welded paints face by face.
    #[must_use]
    pub fn new(vertices: &[Vec3], faces: &[[u32; 3]]) -> Self {
        let mut s = Self {
            mesh_vertices: vertices.to_vec(),
            mesh_faces: faces.to_vec(),
            neighbors: face_neighbors(faces, vertices.len()),
            face_normals: face_normals(vertices, faces),
            vertices: Vec::new(),
            triangles: Vec::new(),
            invalid_triangles: 0,
            edge_limit_sqr: 1.0,
            orig_size_vertices: 0,
            orig_size_indices: 0,
            cursor: None,
            old_cursor_radius_sqr: 0.0,
            free_triangles_head: -1,
            free_vertices_head: -1,
            touched: Vec::new(),
        };
        s.reset();
        s
    }

    /// Number of original triangles.
    #[must_use]
    pub fn face_count(&self) -> usize {
        self.orig_size_indices as usize
    }

    /// The neighbours of each original face (across edge `(v[i], v[i+1])`).
    #[must_use]
    pub fn neighbors(&self) -> &[[i32; 3]] {
        &self.neighbors
    }

    /// Clears the painting.
    pub fn reset(&mut self) {
        self.vertices.clear();
        self.triangles.clear();
        self.invalid_triangles = 0;
        self.free_triangles_head = -1;
        self.free_vertices_head = -1;
        self.vertices.extend(self.mesh_vertices.iter().map(|&v| Vertex::new(v)));
        for i in 0..self.mesh_faces.len() {
            let f = self.mesh_faces[i];
            self.push_triangle(f[0] as i32, f[1] as i32, f[2] as i32, i as i32, State::NONE);
        }
        self.orig_size_vertices = self.vertices.len() as i32;
        self.orig_size_indices = self.triangles.len() as i32;
    }

    /// Sides shorter than this are not split by brushes (`select_patch`
    /// sets it from the brush radius).
    pub fn set_edge_limit(&mut self, edge_limit: f32) {
        self.edge_limit_sqr = edge_limit.powf(2.0);
    }

    fn push_triangle(&mut self, a: i32, b: i32, c: i32, source: i32, state: State) -> i32 {
        for i in [a, b, c] {
            self.vertices[i as usize].ref_cnt += 1;
        }
        if self.free_triangles_head == -1 {
            let idx = self.triangles.len() as i32;
            self.triangles.push(Triangle::new(a, b, c, source, state));
            idx
        } else {
            let idx = self.free_triangles_head;
            self.free_triangles_head = self.triangles[idx as usize].children[0];
            self.invalid_triangles -= 1;
            self.triangles[idx as usize] = Triangle::new(a, b, c, source, state);
            idx
        }
    }

    fn tri(&self, i: i32) -> &Triangle {
        &self.triangles[i as usize]
    }

    // ---- point location ----------------------------------------------

    /// The leaf of original face `facet_idx` that holds `hit`, or `None`.
    #[must_use]
    pub fn select_unsplit_triangle(&self, hit: Vec3, facet_idx: usize) -> Option<usize> {
        if facet_idx >= self.triangles.len() || !self.triangles[facet_idx].valid {
            return None;
        }
        let r = self.select_unsplit_triangle_rec(hit, facet_idx as i32, self.neighbors[facet_idx]);
        (r >= 0).then_some(r as usize)
    }

    fn select_unsplit_triangle_rec(&self, hit: Vec3, facet_idx: i32, neighbors: [i32; 3]) -> i32 {
        let tr = self.tri(facet_idx);
        if !tr.valid {
            return -1;
        }
        if !tr.is_split() {
            let [a, b, c] = tr.verts.map(|i| self.vertices[i as usize].v);
            return if point_inside_triangle(hit, a, b, c) { facet_idx } else { -1 };
        }
        let n = tr.split_sides() + 1;
        for i in 0..n {
            let child = tr.children[i as usize];
            let [a, b, c] = self.tri(child).verts.map(|v| self.vertices[v as usize].v);
            if point_inside_triangle(hit, a, b, c) {
                return self.select_unsplit_triangle_rec(hit, child, self.child_neighbors(tr, neighbors, i));
            }
        }
        -1
    }

    // ---- brush ---------------------------------------------------------

    /// Bambu's `select_patch`: paints `new_state` with the brush, starting
    /// at original face `facet_start` (the face the hit point is on) and
    /// spreading to neighbours the brush touches. With `triangle_splitting`
    /// the triangles at the brush's edge are subdivided to follow it.
    /// `highlight_by_angle_deg` > 0 paints only faces overhanging more than
    /// that (world normal Z < -cos(angle)).
    pub fn select_patch(&mut self, facet_start: usize, cursor: Cursor, new_state: State, triangle_splitting: bool, highlight_by_angle_deg: f32) {
        if facet_start >= self.orig_size_indices as usize {
            return;
        }
        let is_hr = cursor.is_height_range();
        let radius_sqr = cursor.radius_sqr;
        let normal_matrix = normal_matrix(&cursor.trafo_d);
        self.cursor = Some(cursor);
        if self.old_cursor_radius_sqr != radius_sqr {
            if is_hr {
                self.set_edge_limit(0.1);
                self.old_cursor_radius_sqr = 0.1;
            } else {
                self.set_edge_limit((radius_sqr.sqrt() / 5.0).min(0.2));
                self.old_cursor_radius_sqr = radius_sqr;
            }
        }
        let highlight_limit = -(f64::from(highlight_by_angle_deg).to_radians().cos()) as f32;
        let mut start_facets = Vec::new();
        if is_hr {
            for facet in 0..self.orig_size_indices as usize {
                let inside = self.cursor.as_ref().is_some_and(|c| c.is_edge_inside_cursor(&self.triangles[facet], &self.vertices));
                if inside {
                    start_facets.push(facet);
                }
            }
        } else {
            start_facets.push(facet_start);
        }
        let mut visited = vec![false; self.orig_size_indices as usize];
        for start in start_facets {
            if visited[start] {
                continue;
            }
            let mut to_check: Vec<usize> = Vec::with_capacity(16);
            to_check.push(start);
            let mut head = 0;
            while head < to_check.len() {
                let facet = to_check[head];
                let ok_angle = highlight_by_angle_deg == 0.0 || {
                    let n = self.face_normals[self.triangles[facet].source as usize];
                    normalized(normal_matrix.mul(n))[2] < highlight_limit
                };
                if !visited[facet] && ok_angle {
                    self.touched.push(facet as u32);
                }
                if !visited[facet] && ok_angle && self.select_triangle(facet as i32, new_state, triangle_splitting) {
                    for nb in self.neighbors[facet] {
                        if nb >= 0 && self.cursor.as_ref().is_some_and(|c| c.is_facet_visible(nb as usize, &self.face_normals)) {
                            to_check.push(nb as usize);
                        }
                    }
                }
                visited[facet] = true;
                head += 1;
            }
        }
    }

    fn select_triangle(&mut self, facet_idx: i32, state: State, splitting: bool) -> bool {
        if !self.tri(facet_idx).valid {
            return false;
        }
        let neighbors = self.neighbors[facet_idx as usize];
        if !self.select_triangle_recursive(facet_idx, neighbors, state, splitting) {
            return false;
        }
        self.remove_useless_children(facet_idx);
        if 2 * self.invalid_triangles > self.triangles.len() as i32 {
            self.garbage_collect();
        }
        true
    }

    fn select_triangle_recursive(&mut self, facet_idx: i32, neighbors: [i32; 3], state: State, splitting: bool) -> bool {
        if !self.tri(facet_idx).valid {
            return false;
        }
        let Some(cursor) = self.cursor.as_ref() else { return false };
        let tr = *self.tri(facet_idx);
        let inside = cursor.vertices_inside(&tr, &self.vertices);
        if inside == 0 && !cursor.is_pointer_in_triangle(&tr, &self.vertices) && !cursor.is_edge_inside_cursor(&tr, &self.vertices) {
            return false;
        }
        if inside == 3 {
            self.undivide_triangle(facet_idx);
            self.triangles[facet_idx as usize].set_state(state);
        } else {
            if !tr.is_split() && tr.state == state {
                return true;
            }
            if splitting {
                self.split_triangle(facet_idx, neighbors);
            } else if !self.tri(facet_idx).is_split() {
                self.triangles[facet_idx as usize].set_state(state);
            }
            let n = self.tri(facet_idx).split_sides() + 1;
            if n != 1 {
                for i in 0..n {
                    let tr = *self.tri(facet_idx);
                    let cn = self.child_neighbors(&tr, neighbors, i);
                    self.select_triangle_recursive(tr.children[i as usize], cn, state, splitting);
                }
            }
        }
        true
    }

    /// Sets original face `facet_idx` whole to `state`.
    pub fn set_facet(&mut self, facet_idx: usize, state: State) {
        if facet_idx >= self.orig_size_indices as usize {
            return;
        }
        self.touched.push(facet_idx as u32);
        self.undivide_triangle(facet_idx as i32);
        self.triangles[facet_idx].set_state(state);
    }

    fn split_triangle(&mut self, facet_idx: i32, neighbors: [i32; 3]) {
        if self.tri(facet_idx).is_split() {
            return;
        }
        let tr = *self.tri(facet_idx);
        let old_state = tr.state;
        let limit = f64::from(self.edge_limit_sqr);
        let mut pts = tr.verts.map(|i| self.vertices[i as usize].v);
        if let Some(c) = self.cursor.as_ref()
            && !c.uniform_scaling
        {
            pts = pts.map(|p| c.trafo.apply(p));
        }
        let sides = [
            f64::from(squared_norm(sub(pts[2], pts[1]))),
            f64::from(squared_norm(sub(pts[0], pts[2]))),
            f64::from(squared_norm(sub(pts[1], pts[0]))),
        ];
        let mut to_split: Vec<i32> = Vec::with_capacity(3);
        let mut keep = -1;
        for (i, &s) in sides.iter().enumerate() {
            if s > limit {
                to_split.push(i as i32);
            } else {
                keep = i as i32;
            }
        }
        if to_split.is_empty() {
            self.triangles[facet_idx as usize].set_division(0, 0);
            return;
        }
        let special = if to_split.len() == 2 { keep } else { to_split[0] };
        self.triangles[facet_idx as usize].set_division(to_split.len() as i32, special);
        self.perform_split(facet_idx, neighbors, old_state);
    }

    fn undivide_triangle(&mut self, facet_idx: i32) {
        let tr = *self.tri(facet_idx);
        if !tr.is_split() {
            return;
        }
        for i in 0..=tr.split_sides() {
            let child = tr.children[i as usize];
            self.undivide_triangle(child);
            let verts = self.tri(child).verts;
            for iv in verts {
                let v = &mut self.vertices[iv as usize];
                v.ref_cnt -= 1;
                if v.ref_cnt == 0 {
                    v.next_free = self.free_vertices_head;
                    self.free_vertices_head = iv;
                }
            }
            let ct = &mut self.triangles[child as usize];
            ct.valid = false;
            ct.children[0] = self.free_triangles_head;
            self.free_triangles_head = child;
            self.invalid_triangles += 1;
        }
        self.triangles[facet_idx as usize].set_division(0, 0);
    }

    fn remove_useless_children(&mut self, facet_idx: i32) {
        let tr = *self.tri(facet_idx);
        if !tr.is_split() {
            return;
        }
        for i in 0..=tr.split_sides() {
            let c = tr.children[i as usize];
            if self.tri(c).is_split() {
                self.remove_useless_children(c);
            }
        }
        let mut first = State::NONE;
        for i in 0..=tr.split_sides() {
            let c = self.tri(tr.children[i as usize]);
            if c.is_split() {
                return;
            }
            if i == 0 {
                first = c.state;
            } else if c.state != first {
                return;
            }
        }
        self.undivide_triangle(facet_idx);
        self.triangles[facet_idx as usize].set_state(first);
    }

    /// Drops released triangles and vertices, renumbering the rest.
    pub fn garbage_collect(&mut self) {
        let orig_t = self.orig_size_indices as usize;
        let orig_v = self.orig_size_vertices as usize;
        let mut new_tri = vec![-1i32; self.triangles.len()];
        let mut next = orig_t as i32;
        for (i, t) in self.triangles.iter().enumerate().skip(orig_t) {
            if t.valid {
                new_tri[i] = next;
                next += 1;
            }
        }
        let mut new_vert = vec![-1i32; self.vertices.len()];
        let mut next = orig_v as i32;
        for (i, v) in self.vertices.iter().enumerate().skip(orig_v) {
            if v.ref_cnt != 0 {
                new_vert[i] = next;
                next += 1;
            }
        }
        let mut k = 0;
        self.triangles.retain(|t| {
            k += 1;
            k <= orig_t || t.valid
        });
        let mut k = 0;
        self.vertices.retain(|v| {
            k += 1;
            k <= orig_v || v.ref_cnt != 0
        });
        for t in &mut self.triangles {
            if t.is_split() {
                for j in 0..=t.split_sides() as usize {
                    t.children[j] = new_tri[t.children[j] as usize];
                }
            }
            for idx in &mut t.verts {
                if *idx >= orig_v as i32 {
                    *idx = new_vert[*idx as usize];
                }
            }
        }
        self.invalid_triangles = 0;
        self.free_triangles_head = -1;
        self.free_vertices_head = -1;
    }

    // ---- topology --------------------------------------------------------

    /// Bambu's `neighbor_child` on the CCW side `(vi, vj)` of `tr`; the side
    /// is found by `vi` alone (Bambu only asserts `vj`).
    fn neighbor_child_tr(&self, tr: &Triangle, vi: i32, partition: Partition) -> i32 {
        if tr.split_sides() == 0 {
            return -1;
        }
        let edge = if tr.verts[0] == vi { 0 } else if tr.verts[1] == vi { 1 } else { 2 };
        let child_idx = match tr.split_sides() {
            1 => {
                if edge != next3(tr.special_side()) {
                    let c = tr.children[if edge == tr.special_side() { 0 } else { 1 }];
                    return self.neighbor_child_tr(self.tri(c), vi, partition);
                }
                if partition == Partition::First { 0 } else { 1 }
            }
            2 => {
                if edge == next3(tr.special_side()) {
                    return self.neighbor_child_tr(self.tri(tr.children[2]), vi, partition);
                }
                if edge == tr.special_side() {
                    if partition == Partition::First { 0 } else { 1 }
                } else if partition == Partition::First {
                    2
                } else {
                    0
                }
            }
            _ => match (edge, partition) {
                (0, Partition::First) => 0,
                (0, Partition::Second) => 1,
                (1, Partition::First) => 1,
                (1, Partition::Second) => 2,
                (_, Partition::First) => 2,
                (_, Partition::Second) => 0,
            },
        };
        tr.children[child_idx]
    }

    /// `_vj` is the side's other end, as Bambu passes it (only asserted).
    fn neighbor_child(&self, itriangle: i32, vi: i32, _vj: i32, partition: Partition) -> i32 {
        if itriangle == -1 { -1 } else { self.neighbor_child_tr(self.tri(itriangle), vi, partition) }
    }

    fn triangle_subtriangles_tr(tr: &Triangle, vi: i32) -> (i32, i32) {
        if tr.split_sides() == 0 {
            return (-1, -1);
        }
        let edge = if tr.verts[0] == vi { 0 } else if tr.verts[1] == vi { 1 } else { 2 };
        let c = tr.children;
        match tr.split_sides() {
            1 => {
                if edge == next3(tr.special_side()) {
                    (c[0], c[1])
                } else {
                    (c[if edge == tr.special_side() { 0 } else { 1 }], -1)
                }
            }
            2 => {
                if edge == next3(tr.special_side()) {
                    (c[2], -1)
                } else if edge == tr.special_side() {
                    (c[0], c[1])
                } else {
                    (c[2], c[0])
                }
            }
            _ => match edge {
                0 => (c[0], c[1]),
                1 => (c[1], c[2]),
                _ => (c[2], c[0]),
            },
        }
    }

    fn triangle_subtriangles(&self, itriangle: i32, vi: i32) -> (i32, i32) {
        if itriangle == -1 { (-1, -1) } else { Self::triangle_subtriangles_tr(self.tri(itriangle), vi) }
    }

    /// Bambu's `triangle_midpoint` of the CCW side starting at `vi`.
    fn triangle_midpoint_tr(&self, tr: &Triangle, vi: i32) -> i32 {
        if tr.split_sides() == 0 {
            return -1;
        }
        let edge = if tr.verts[0] == vi { 0 } else if tr.verts[1] == vi { 1 } else { 2 };
        let c = tr.children;
        match tr.split_sides() {
            1 => {
                if edge == next3(tr.special_side()) {
                    self.tri(c[0]).verts[2]
                } else {
                    self.triangle_midpoint_tr(self.tri(c[if edge == tr.special_side() { 0 } else { 1 }]), vi)
                }
            }
            2 => {
                if edge == next3(tr.special_side()) {
                    self.triangle_midpoint_tr(self.tri(c[2]), vi)
                } else if edge == tr.special_side() {
                    self.tri(c[0]).verts[1]
                } else {
                    self.tri(c[1]).verts[2]
                }
            }
            _ => match edge {
                0 => self.tri(c[0]).verts[1],
                1 => self.tri(c[1]).verts[2],
                _ => self.tri(c[2]).verts[2],
            },
        }
    }

    /// `_vj` is the side's other end, as Bambu passes it (only asserted).
    fn triangle_midpoint(&self, itriangle: i32, vi: i32, _vj: i32) -> i32 {
        if itriangle == -1 { -1 } else { self.triangle_midpoint_tr(self.tri(itriangle), vi) }
    }

    fn triangle_midpoint_or_allocate(&mut self, itriangle: i32, vi: i32, vj: i32) -> i32 {
        let mut mid = self.triangle_midpoint(itriangle, vi, vj);
        if mid == -1 {
            let c = midpoint(self.vertices[vi as usize].v, self.vertices[vj as usize].v);
            if self.free_vertices_head == -1 {
                mid = self.vertices.len() as i32;
                self.vertices.push(Vertex::new(c));
            } else {
                mid = self.free_vertices_head;
                self.free_vertices_head = self.vertices[mid as usize].next_free;
                self.vertices[mid as usize].v = c;
                self.vertices[mid as usize].next_free = -1;
            }
        }
        mid
    }

    fn child_neighbors(&self, tr: &Triangle, n: [i32; 3], child_idx: i32) -> [i32; 3] {
        let i = tr.special_side();
        let j = next3(i);
        let k = next3(j);
        let v = tr.verts;
        let c = tr.children;
        match tr.split_sides() {
            1 => match child_idx {
                0 => [get(n, i), self.neighbor_child(get(n, j), get(v, k), get(v, j), Partition::Second), c[1]],
                _ => [self.neighbor_child(get(n, j), get(v, k), get(v, j), Partition::First), get(n, k), c[0]],
            },
            2 => match child_idx {
                0 => [
                    self.neighbor_child(get(n, i), get(v, j), get(v, i), Partition::Second),
                    c[1],
                    self.neighbor_child(get(n, k), get(v, i), get(v, k), Partition::First),
                ],
                1 => [self.neighbor_child(get(n, i), get(v, j), get(v, i), Partition::First), c[2], c[0]],
                _ => [get(n, j), self.neighbor_child(get(n, k), get(v, i), get(v, k), Partition::Second), c[1]],
            },
            3 => match child_idx {
                0 => [
                    self.neighbor_child(n[0], v[1], v[0], Partition::Second),
                    c[3],
                    self.neighbor_child(n[2], v[0], v[2], Partition::First),
                ],
                1 => [
                    self.neighbor_child(n[0], v[1], v[0], Partition::First),
                    self.neighbor_child(n[1], v[2], v[1], Partition::Second),
                    c[3],
                ],
                2 => [
                    self.neighbor_child(n[1], v[2], v[1], Partition::First),
                    self.neighbor_child(n[2], v[0], v[2], Partition::Second),
                    c[3],
                ],
                _ => [c[1], c[2], c[0]],
            },
            _ => [-1; 3],
        }
    }

    fn child_neighbors_propagated(tr: &Triangle, np: [i32; 3], child_idx: i32, child_neighbors: [i32; 3]) -> [i32; 3] {
        let i = tr.special_side();
        let j = next3(i);
        let k = next3(j);
        let mut out = child_neighbors;
        let mut replace = |idx: usize, nb: i32| {
            if out[idx] == -1 {
                out[idx] = get(np, nb);
            }
        };
        match tr.split_sides() {
            1 => {
                if child_idx == 0 {
                    replace(0, i);
                    replace(1, j);
                } else {
                    replace(0, j);
                    replace(1, k);
                }
            }
            2 => match child_idx {
                0 => {
                    replace(0, i);
                    replace(2, k);
                }
                1 => replace(0, i),
                _ => {
                    replace(0, j);
                    replace(1, k);
                }
            },
            3 => match child_idx {
                0 => {
                    replace(0, 0);
                    replace(2, 2);
                }
                1 => {
                    replace(0, 0);
                    replace(1, 1);
                }
                2 => {
                    replace(0, 1);
                    replace(1, 2);
                }
                _ => {}
            },
            _ => {}
        }
        out
    }

    fn perform_split(&mut self, facet_idx: i32, neighbors: [i32; 3], old_state: State) {
        let tr = *self.tri(facet_idx);
        let sp = tr.special_side();
        let mut v: Vec<i32> = Vec::with_capacity(6);
        let mut idx = sp;
        for _ in 0..3 {
            v.push(tr.verts[idx as usize]);
            idx = next3(idx);
        }
        let src = tr.source;
        let mut children = [-1i32; 4];
        match tr.split_sides() {
            1 => {
                let m = self.triangle_midpoint_or_allocate(get(neighbors, next3(sp)), v[2], v[1]);
                v.insert(2, m);
                children[0] = self.push_triangle(v[0], v[1], v[2], src, old_state);
                children[1] = self.push_triangle(v[2], v[3], v[0], src, old_state);
            }
            2 => {
                let m = self.triangle_midpoint_or_allocate(get(neighbors, sp), v[1], v[0]);
                v.insert(1, m);
                let m = self.triangle_midpoint_or_allocate(get(neighbors, prev3(sp)), v[0], v[3]);
                v.insert(4, m);
                children[0] = self.push_triangle(v[0], v[1], v[4], src, old_state);
                children[1] = self.push_triangle(v[1], v[2], v[4], src, old_state);
                children[2] = self.push_triangle(v[2], v[3], v[4], src, old_state);
            }
            3 => {
                let m = self.triangle_midpoint_or_allocate(neighbors[0], v[1], v[0]);
                v.insert(1, m);
                let m = self.triangle_midpoint_or_allocate(neighbors[1], v[3], v[2]);
                v.insert(3, m);
                let m = self.triangle_midpoint_or_allocate(neighbors[2], v[0], v[4]);
                v.insert(5, m);
                children[0] = self.push_triangle(v[0], v[1], v[5], src, old_state);
                children[1] = self.push_triangle(v[1], v[2], v[3], src, old_state);
                children[2] = self.push_triangle(v[3], v[4], v[5], src, old_state);
                children[3] = self.push_triangle(v[1], v[3], v[5], src, old_state);
            }
            _ => {}
        }
        let n = tr.split_sides() as usize + 1;
        self.triangles[facet_idx as usize].children[..n].copy_from_slice(&children[..n]);
    }

    // ---- queries ---------------------------------------------------------

    /// Whether some leaf has `state`.
    #[must_use]
    pub fn has_facets(&self, state: State) -> bool {
        self.triangles.iter().any(|t| t.valid && !t.is_split() && t.state == state)
    }

    /// How many leaves have `state`.
    #[must_use]
    pub fn num_facets(&self, state: State) -> usize {
        self.triangles.iter().filter(|t| t.valid && !t.is_split() && t.state == state).count()
    }

    /// The leaves with `state`, as a mesh (T-joints left as they are).
    #[must_use]
    pub fn get_facets(&self, state: State) -> Facets {
        let mut out = Facets::default();
        let mut map = vec![-1i32; self.vertices.len()];
        for t in &self.triangles {
            if t.valid && !t.is_split() && t.state == state {
                let idx = t.verts.map(|j| {
                    if map[j as usize] == -1 {
                        map[j as usize] = out.vertices.len() as i32;
                        out.vertices.push(self.vertices[j as usize].v);
                    }
                    map[j as usize] as u32
                });
                out.indices.push(idx);
            }
        }
        out
    }

    /// The leaves of every state from `NONE` to `max` (Bambu's `get_facets`
    /// per type), indexed by state: what a renderer draws, one colour per
    /// state.
    #[must_use]
    pub fn get_facets_per_state(&self, max: State) -> Vec<Facets> {
        (0..=max.0).map(|s| self.get_facets(State(s))).collect()
    }

    /// The original faces a brush, a fill or [`Self::set_facet`] may have
    /// changed since the last call, ascending and without repeats (a
    /// superset: faces a brush looked at but left alone are in it). nudl's
    /// addition, so a renderer rebuilds only those; [`Self::reset`] and
    /// [`Self::deserialize`] are not recorded.
    pub fn take_touched(&mut self) -> Vec<u32> {
        let mut t = std::mem::take(&mut self.touched);
        t.sort_unstable();
        t.dedup();
        t
    }

    /// Calls `f(state, marked by the seed fill, corners)` for every leaf of
    /// original face `facet` (the face itself when it is not split).
    pub fn for_each_leaf(&self, facet: usize, f: &mut impl FnMut(State, bool, [Vec3; 3])) {
        if facet < self.orig_size_indices as usize {
            self.for_each_leaf_rec(facet as i32, f);
        }
    }

    fn for_each_leaf_rec(&self, idx: i32, f: &mut impl FnMut(State, bool, [Vec3; 3])) {
        let t = self.tri(idx);
        if !t.valid {
            return;
        }
        if t.is_split() {
            for i in 0..=t.split_sides() {
                self.for_each_leaf_rec(t.children[i as usize], f);
            }
        } else {
            f(t.state, t.selected_by_seed_fill, t.verts.map(|v| self.vertices[v as usize].v));
        }
    }

    /// The original faces with a leaf marked by the seed or bucket fill,
    /// ascending (what a hover highlight covers).
    #[must_use]
    pub fn seed_fill_marked(&self) -> Vec<u32> {
        let mut out: Vec<u32> = self
            .triangles
            .iter()
            .filter(|t| t.valid && !t.is_split() && t.selected_by_seed_fill)
            .map(|t| t.source as u32)
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The leaves with `state`, T-joints with finer neighbours split so the
    /// result is a conforming mesh (Bambu's `get_facets_strict`).
    #[must_use]
    pub fn get_facets_strict(&self, state: State) -> Facets {
        let mut out = Facets::default();
        let mut map = vec![-1i32; self.vertices.len()];
        for (i, v) in self.vertices.iter().enumerate() {
            if v.ref_cnt > 0 {
                map[i] = out.vertices.len() as i32;
                out.vertices.push(v.v);
            }
        }
        let mut tris: Vec<[i32; 3]> = Vec::new();
        for i in 0..self.orig_size_indices as usize {
            self.get_facets_strict_recursive(&self.triangles[i], self.neighbors[i], state, &mut tris);
        }
        out.indices = tris.into_iter().map(|t| t.map(|v| map[v as usize] as u32)).collect();
        out
    }

    fn get_facets_strict_recursive(&self, tr: &Triangle, neighbors: [i32; 3], state: State, out: &mut Vec<[i32; 3]>) {
        if tr.is_split() {
            for i in 0..=tr.split_sides() {
                self.get_facets_strict_recursive(self.tri(tr.children[i as usize]), self.child_neighbors(tr, neighbors, i), state, out);
            }
        } else if tr.state == state {
            self.get_facets_split_by_tjoints(tr.verts, neighbors, out);
        }
    }

    fn get_facets_split_by_tjoints(&self, v: [i32; 3], n: [i32; 3], out: &mut Vec<[i32; 3]>) {
        let m = [
            self.triangle_midpoint(n[0], v[1], v[0]),
            self.triangle_midpoint(n[1], v[2], v[1]),
            self.triangle_midpoint(n[2], v[0], v[2]),
        ];
        let splits = m.iter().filter(|&&x| x != -1).count();
        match splits {
            0 => out.push(v),
            1 => {
                let i = if m[0] != -1 { 2 } else if m[1] != -1 { 0 } else { 1 };
                let j = next3(i);
                let k = next3(j);
                self.get_facets_split_by_tjoints(
                    [get(v, i), get(v, j), get(m, j)],
                    [get(n, i), self.neighbor_child(get(n, j), get(v, k), get(v, j), Partition::Second), -1],
                    out,
                );
                self.get_facets_split_by_tjoints(
                    [get(m, j), get(v, k), get(v, i)],
                    [self.neighbor_child(get(n, j), get(v, k), get(v, j), Partition::First), get(n, k), -1],
                    out,
                );
            }
            2 => {
                let i = if m[0] == -1 { 2 } else if m[1] == -1 { 0 } else { 1 };
                let j = next3(i);
                let k = next3(j);
                self.get_facets_split_by_tjoints(
                    [get(v, i), get(m, i), get(m, k)],
                    [
                        self.neighbor_child(get(n, i), get(v, j), get(v, i), Partition::Second),
                        -1,
                        self.neighbor_child(get(n, k), get(v, i), get(v, k), Partition::First),
                    ],
                    out,
                );
                self.get_facets_split_by_tjoints(
                    [get(m, i), get(v, j), get(m, k)],
                    [self.neighbor_child(get(n, i), get(v, j), get(v, i), Partition::First), -1, -1],
                    out,
                );
                self.get_facets_split_by_tjoints(
                    [get(v, j), get(v, k), get(m, k)],
                    [get(n, j), self.neighbor_child(get(n, k), get(v, i), get(v, k), Partition::Second), -1],
                    out,
                );
            }
            _ => {
                self.get_facets_split_by_tjoints(
                    [v[0], m[0], m[2]],
                    [
                        self.neighbor_child(n[0], v[1], v[0], Partition::Second),
                        -1,
                        self.neighbor_child(n[2], v[0], v[2], Partition::First),
                    ],
                    out,
                );
                self.get_facets_split_by_tjoints(
                    [m[0], v[1], m[1]],
                    [
                        self.neighbor_child(n[0], v[1], v[0], Partition::First),
                        self.neighbor_child(n[1], v[2], v[1], Partition::Second),
                        -1,
                    ],
                    out,
                );
                self.get_facets_split_by_tjoints(
                    [m[1], v[2], m[2]],
                    [
                        self.neighbor_child(n[1], v[2], v[1], Partition::First),
                        self.neighbor_child(n[2], v[0], v[2], Partition::Second),
                        -1,
                    ],
                    out,
                );
                out.push(m);
            }
        }
    }

    /// The selector's vertex positions (what [`Self::get_seed_fill_contour`]
    /// indexes).
    #[must_use]
    pub fn vertex(&self, i: usize) -> Vec3 {
        self.vertices[i].v
    }

    // ---- seed fill / bucket fill ----------------------------------------

    /// Clears the seed-fill mark of every leaf.
    pub fn seed_fill_unselect_all_triangles(&mut self) {
        for t in &mut self.triangles {
            if !t.is_split() {
                t.selected_by_seed_fill = false;
            }
        }
    }

    /// Paints `new_state` on every leaf marked by the seed or bucket fill
    /// and merges children left all alike. The marks stay (as in Bambu):
    /// call [`Self::seed_fill_unselect_all_triangles`] to drop them.
    pub fn seed_fill_apply_on_triangles(&mut self, new_state: State) {
        for t in &mut self.triangles {
            if !t.is_split() && t.selected_by_seed_fill {
                if t.state != new_state {
                    self.touched.push(t.source as u32);
                }
                t.set_state(new_state);
            }
        }
        for i in 0..self.triangles.len() {
            let t = &self.triangles[i];
            if t.is_split() && t.valid {
                self.remove_useless_children(i as i32);
            }
        }
    }

    fn is_facet_clipped(&self, facet_idx: usize, clp: &ClippingPlane) -> bool {
        self.triangles[facet_idx]
            .verts
            .iter()
            .any(|&v| clp.is_active() && clp.is_mesh_point_clipped(self.vertices[v as usize].v))
    }

    /// Bambu's `seed_fill_select_triangles`: marks the original faces
    /// reached from `facet_start` across edges whose faces differ by less
    /// than `seed_fill_angle` degrees. `trafo` is the mesh-to-world
    /// transform (its linear part turns normals for `highlight_by_angle_deg`).
    #[allow(clippy::too_many_arguments)]
    pub fn seed_fill_select_triangles(
        &mut self,
        hit: Vec3,
        facet_start: usize,
        trafo: &crate::Affine,
        clp: &ClippingPlane,
        seed_fill_angle: f32,
        highlight_by_angle_deg: f32,
        force_reselection: bool,
    ) {
        if let Some(s) = self.select_unsplit_triangle(hit, facet_start)
            && self.triangles[s].selected_by_seed_fill
            && !force_reselection
            && !clp.is_active()
        {
            return;
        }
        self.seed_fill_unselect_all_triangles();
        let mut visited = vec![false; self.triangles.len()];
        let mut queue = VecDeque::new();
        queue.push_back(facet_start);
        let limit = f64::from(seed_fill_angle).to_radians().cos() - 1e-4;
        let highlight_limit = -(f64::from(highlight_by_angle_deg).to_radians().cos()) as f32;
        let normal_matrix = normal_matrix(trafo);
        while let Some(cur) = queue.pop_front() {
            let ok_angle = highlight_by_angle_deg == 0.0 || {
                let n = self.face_normals[self.triangles[cur].source as usize];
                normalized(normal_matrix.mul(n))[2] < highlight_limit
            };
            if !visited[cur] && ok_angle {
                let t = self.triangles[cur];
                if t.is_split() {
                    for c in 0..=t.split_sides() as usize {
                        let child = t.children[c] as usize;
                        if !visited[child] {
                            queue.push_back(child);
                        }
                    }
                } else {
                    self.triangles[cur].selected_by_seed_fill = true;
                }
                if cur < self.orig_size_indices as usize {
                    for nb in self.neighbors[cur] {
                        if nb >= 0 && !visited[nb as usize] && !self.is_facet_clipped(nb as usize, clp) {
                            let n1 = self.face_normals[self.triangles[nb as usize].source as usize];
                            let n2 = self.face_normals[self.triangles[cur].source as usize];
                            if f64::from(crate::math::dot(n1, n2).clamp(0.0, 1.0)) >= limit {
                                queue.push_back(nb as usize);
                            }
                        }
                    }
                }
            }
            visited[cur] = true;
        }
    }

    fn precompute_all_neighbors(&self) -> (Vec<[i32; 3]>, Vec<[i32; 3]>) {
        let mut nb = vec![[-1i32; 3]; self.triangles.len()];
        let mut np = vec![[-1i32; 3]; self.triangles.len()];
        for f in 0..self.orig_size_indices as usize {
            nb[f] = self.neighbors[f];
            np[f] = nb[f];
            if self.triangles[f].is_split() {
                self.precompute_all_neighbors_recursive(f as i32, nb[f], np[f], &mut nb, &mut np);
            }
        }
        (nb, np)
    }

    fn precompute_all_neighbors_recursive(&self, facet: i32, n: [i32; 3], p: [i32; 3], nb: &mut [[i32; 3]], np: &mut [[i32; 3]]) {
        let tr = self.tri(facet);
        if !tr.valid {
            return;
        }
        nb[facet as usize] = n;
        np[facet as usize] = p;
        if tr.is_split() {
            for i in 0..=tr.split_sides() {
                let cn = self.child_neighbors(tr, n, i);
                let cp = Self::child_neighbors_propagated(tr, p, i, cn);
                self.precompute_all_neighbors_recursive(tr.children[i as usize], cn, cp, nb, np);
            }
        }
    }

    fn append_touching_subtriangles(&self, itriangle: i32, vi: i32, vj: i32, out: &mut Vec<i32>) {
        if itriangle == -1 {
            return;
        }
        let (a, b) = self.triangle_subtriangles(itriangle, vi);
        for (sub, part) in [(a, Partition::First), (b, Partition::Second)] {
            if sub == -1 {
                continue;
            }
            if !self.tri(sub).is_split() {
                out.push(sub);
            } else {
                let mid = self.triangle_midpoint(itriangle, vi, vj);
                if mid != -1 {
                    if part == Partition::First {
                        self.append_touching_subtriangles(sub, vi, mid, out);
                    } else {
                        self.append_touching_subtriangles(sub, mid, vj, out);
                    }
                } else {
                    self.append_touching_subtriangles(sub, vi, vj, out);
                }
            }
        }
    }

    fn append_touching_edges(&self, itriangle: i32, vi: i32, vj: i32, out: &mut Vec<[i32; 2]>) {
        if itriangle == -1 {
            return;
        }
        let (a, b) = self.triangle_subtriangles(itriangle, vi);
        for (sub, part) in [(a, Partition::First), (b, Partition::Second)] {
            if sub == -1 {
                continue;
            }
            let st = self.tri(sub);
            if !st.is_split() {
                if !st.selected_by_seed_fill {
                    let mid = self.triangle_midpoint(itriangle, vi, vj);
                    if part == Partition::First && mid != -1 {
                        out.push([vi, mid]);
                    } else if part == Partition::First {
                        out.push([vi, vj]);
                    } else {
                        out.push([mid, vj]);
                    }
                }
            } else {
                let mid = self.triangle_midpoint(itriangle, vi, vj);
                if mid != -1 {
                    if part == Partition::First {
                        self.append_touching_edges(sub, vi, mid, out);
                    } else {
                        self.append_touching_edges(sub, mid, vj, out);
                    }
                } else {
                    self.append_touching_edges(sub, vi, vj, out);
                }
            }
        }
    }

    /// Bambu's `bucket_fill_select_triangles`: marks the leaves of the same
    /// state as the one under `hit` that connect to it (through edges
    /// within `seed_fill_angle` degrees; negative = any angle). Without
    /// `propagate` only that leaf is marked.
    pub fn bucket_fill_select_triangles(
        &mut self,
        hit: Vec3,
        facet_start: usize,
        clp: &ClippingPlane,
        seed_fill_angle: f32,
        propagate: bool,
        force_reselection: bool,
    ) {
        let Some(start) = self.select_unsplit_triangle(hit, facet_start) else { return };
        if self.triangles[start].selected_by_seed_fill && !force_reselection && !clp.is_active() {
            return;
        }
        let start_state = self.triangles[start].state;
        self.seed_fill_unselect_all_triangles();
        if !propagate {
            self.triangles[start].selected_by_seed_fill = true;
            return;
        }
        let limit = (if seed_fill_angle < 0.0 { -1.0 } else { f64::from(seed_fill_angle).to_radians().cos() }) - 1e-4;
        let (nb, np) = self.precompute_all_neighbors();
        let mut visited = vec![false; self.triangles.len()];
        let mut queue = VecDeque::new();
        queue.push_back(start as i32);
        while let Some(cur) = queue.pop_front() {
            let cu = cur as usize;
            if !visited[cu] {
                self.triangles[cu].selected_by_seed_fill = true;
                let v = self.triangles[cu].verts;
                let n = nb[cu];
                let mut touching = Vec::new();
                self.append_touching_subtriangles(n[0], v[1], v[0], &mut touching);
                self.append_touching_subtriangles(n[1], v[2], v[1], &mut touching);
                self.append_touching_subtriangles(n[2], v[0], v[2], &mut touching);
                for x in np[cu] {
                    if x != -1 && !self.tri(x).is_split() {
                        touching.push(x);
                    }
                }
                for t in touching {
                    let tu = t as usize;
                    if t < 0 || visited[tu] || self.triangles[tu].state != start_state || self.is_facet_clipped(tu, clp) {
                        continue;
                    }
                    let n1 = self.face_normals[self.triangles[tu].source as usize];
                    let n2 = self.face_normals[self.triangles[cu].source as usize];
                    if seed_fill_angle >= -1e-4 && f64::from(crate::math::dot(n1, n2).clamp(0.0, 1.0)) < limit {
                        continue;
                    }
                    queue.push_back(t);
                }
            }
            visited[cu] = true;
        }
    }

    /// The edges around what the seed or bucket fill marked, as pairs of
    /// vertex indices ([`Self::vertex`]): the outline a GUI draws on hover.
    #[must_use]
    pub fn get_seed_fill_contour(&self) -> Vec<[i32; 2]> {
        let mut out = Vec::new();
        for f in 0..self.orig_size_indices as usize {
            let n = self.neighbors[f];
            self.get_seed_fill_contour_recursive(f as i32, n, n, &mut out);
        }
        out
    }

    fn get_seed_fill_contour_recursive(&self, facet: i32, n: [i32; 3], p: [i32; 3], out: &mut Vec<[i32; 2]>) {
        let tr = self.tri(facet);
        if !tr.valid {
            return;
        }
        if tr.is_split() {
            for i in 0..=tr.split_sides() {
                let cn = self.child_neighbors(tr, n, i);
                let cp = Self::child_neighbors_propagated(tr, p, i, cn);
                self.get_seed_fill_contour_recursive(tr.children[i as usize], cn, cp, out);
            }
        } else if tr.selected_by_seed_fill {
            let v = tr.verts;
            self.append_touching_edges(n[0], v[1], v[0], out);
            self.append_touching_edges(n[1], v[2], v[1], out);
            self.append_touching_edges(n[2], v[0], v[2], out);
            for idx in 0..3 {
                let x = p[idx];
                if x != -1 && !self.tri(x).is_split() && !self.tri(x).selected_by_seed_fill {
                    out.push([v[idx], v[(idx + 1) % 3]]);
                }
            }
        }
    }

    /// Adds `delta` to every leaf state at or above `threshold` (not NONE),
    /// as Bambu does when filaments are inserted.
    pub fn shift_states_above(&mut self, threshold: State, delta: i32) {
        for t in &mut self.triangles {
            if t.is_split() || !t.valid {
                continue;
            }
            if t.state >= threshold && t.state != State::NONE {
                let v = i32::from(t.state.0) + delta;
                if v >= 0 {
                    t.set_state(State(v as u8));
                }
            }
        }
    }

    // ---- (de)serialization -----------------------------------------------

    /// Bambu's `serialize`: each split or painted original triangle as a
    /// stream of bits (`xxyy` per node: `yy` split sides, `xx` special side
    /// or state; states >= 3 take `11 00` then nibbles), children in
    /// reverse order.
    #[must_use]
    pub fn serialize(&self) -> PaintData {
        let mut out = PaintData::default();
        for i in 0..self.orig_size_indices as usize {
            let t = &self.triangles[i];
            if t.is_split() || t.state != State::NONE {
                out.triangles.push((i as u32, out.bits.len() as u32));
                self.serialize_rec(i as i32, &mut out.bits);
            }
        }
        out
    }

    fn serialize_rec(&self, facet: i32, bits: &mut Vec<bool>) {
        let tr = self.tri(facet);
        let split = tr.split_sides();
        bits.push(split & 0b01 != 0);
        bits.push(split & 0b10 != 0);
        if split != 0 {
            let s = tr.special_side();
            bits.push(s & 0b01 != 0);
            bits.push(s & 0b10 != 0);
            for c in (0..=split).rev() {
                self.serialize_rec(tr.children[c as usize], bits);
            }
        } else {
            let mut n = i32::from(tr.state.0);
            if n >= 3 {
                bits.extend([true, true]);
                n -= 3;
                while n >= 15 {
                    bits.extend([true, true, true, true]);
                    n -= 15;
                }
                for b in 0..4 {
                    bits.push(n & (1 << b) != 0);
                }
            } else {
                bits.push(n & 0b01 != 0);
                bits.push(n & 0b10 != 0);
            }
        }
    }

    /// Bambu's `deserialize` (resets first). States above [`State::MAX`]
    /// become NONE. Data for triangles past the mesh is refused whole, as
    /// Bambu does.
    pub fn deserialize(&mut self, data: &PaintData) {
        self.deserialize_with(data, true, State::MAX, State::NONE, State::NONE);
    }

    /// [`Self::deserialize`] with Bambu's extra arguments: `max` caps the
    /// states, and `to_delete` (a removed filament) becomes `replace` while
    /// the states above it shift down by one.
    pub fn deserialize_with(&mut self, data: &PaintData, needs_reset: bool, max: State, to_delete: State, replace: State) {
        if needs_reset {
            self.reset();
        }
        if data.triangles.iter().any(|&(t, _)| t as usize >= self.triangles.len()) {
            return;
        }
        struct Info {
            facet: i32,
            neighbors: [i32; 3],
            processed: i32,
            total: i32,
        }
        let mut parents: Vec<Info> = Vec::new();
        for k in 0..data.triangles.len() {
            let triangle_id = data.triangles[k].0 as i32;
            let mut ibit = data.triangles[k].1 as usize;
            let mut next_nibble = || {
                let mut n = 0i32;
                for i in 0..4 {
                    n |= i32::from(data.bits.get(ibit).copied().unwrap_or(false)) << i;
                    ibit += 1;
                }
                n
            };
            parents.clear();
            loop {
                let code = next_nibble();
                let splits = code & 0b11;
                let children = if splits == 0 { 0 } else { splits + 1 };
                let is_split = children != 0;
                let mut state = State::NONE;
                if !is_split {
                    if code & 0b1100 == 0b1100 {
                        let mut next = next_nibble();
                        let mut num = 0;
                        while next == 0b1111 {
                            num += 1;
                            next = next_nibble();
                        }
                        state = State((next + 15 * num + 3).clamp(0, 255) as u8);
                    } else {
                        state = State((code >> 2) as u8);
                    }
                }
                if state == to_delete {
                    state = replace;
                } else if to_delete != State::NONE && state != State::NONE && state > to_delete {
                    state = State(state.0 - 1);
                }
                if state > max {
                    state = State::NONE;
                }
                let special = code >> 2;
                if parents.is_empty() {
                    if is_split {
                        let n = self.neighbors[triangle_id as usize];
                        parents.push(Info { facet: triangle_id, neighbors: n, processed: 0, total: children });
                        self.triangles[triangle_id as usize].set_division(splits, special);
                        self.perform_split(triangle_id, n, State::NONE);
                        continue;
                    }
                    self.triangles[triangle_id as usize].set_state(state);
                    break;
                }
                let (pf, pn, pp, pt) = {
                    let last = parents.last().map_or((0, [-1; 3], 0, 0), |l| (l.facet, l.neighbors, l.processed, l.total));
                    (last.0, last.1, last.2, last.3)
                };
                let child_idx = pt - pp - 1;
                if is_split {
                    let tr = *self.tri(pf);
                    let n = self.child_neighbors(&tr, pn, child_idx);
                    let this_idx = tr.children[child_idx as usize];
                    self.triangles[this_idx as usize].set_division(splits, special);
                    self.perform_split(this_idx, n, State::NONE);
                    parents.push(Info { facet: this_idx, neighbors: n, processed: 0, total: children });
                } else {
                    let c = self.tri(pf).children[child_idx as usize];
                    self.triangles[c as usize].set_state(state);
                    if let Some(l) = parents.last_mut() {
                        l.processed += 1;
                    }
                }
                while parents.last().is_some_and(|l| l.processed == l.total) {
                    parents.pop();
                    match parents.last_mut() {
                        Some(l) => l.processed += 1,
                        None => break,
                    }
                }
                if parents.is_empty() {
                    break;
                }
            }
        }
    }
}

/// Bambu's `is_point_inside_triangle` (barycentric, Ericson 3.4).
fn point_inside_triangle(pt: Vec3, p1: Vec3, p2: Vec3, p3: Vec3) -> bool {
    use crate::math::dot;
    let v0 = sub(p2, p1);
    let v1 = sub(p3, p1);
    let v2 = sub(pt, p1);
    let d00 = dot(v0, v0);
    let d01 = dot(v0, v1);
    let d11 = dot(v1, v1);
    let d20 = dot(v2, v0);
    let d21 = dot(v2, v1);
    let denom = d00 * d11 - d01 * d01;
    let y = (d11 * d20 - d01 * d21) / denom;
    let z = (d00 * d21 - d01 * d20) / denom;
    let x = 1.0 - y - z;
    [x, y, z].iter().all(|&c| (0.0..=1.0).contains(&c))
}
