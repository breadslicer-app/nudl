//! The painting as Bambu stores it: `FacetsAnnotation`'s data (a stream of
//! bits per painted triangle of the original mesh) and its 3MF strings
//! (`Model.cpp`, `get_triangle_as_string` / `set_triangle_from_string`).

use crate::State;

/// Painted triangles of one mesh, in Bambu's compact form: for each
/// original triangle that is split or painted, `(triangle index, first
/// bit)`, ascending by triangle; the bits encode the triangle's split tree
/// and states (see [`crate::TriangleSelector::serialize`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct PaintData {
    pub triangles: Vec<(u32, u32)>,
    pub bits: Vec<bool>,
}

impl PaintData {
    /// No triangle painted.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.triangles.is_empty()
    }

    /// Bambu's `set_triangle_from_string`: appends triangle `triangle`'s
    /// data from its 3MF string (hex digits, the last digit holds the first
    /// four bits). Triangles must come in increasing order. Returns false
    /// (and appends nothing) for an empty string or one with a character
    /// other than `0-9A-F`.
    pub fn push_triangle_string(&mut self, triangle: u32, s: &str) -> bool {
        if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit() || (b'A'..=b'F').contains(&c)) {
            return false;
        }
        debug_assert!(self.triangles.last().is_none_or(|t| t.0 < triangle));
        self.triangles.push((triangle, self.bits.len() as u32));
        for c in s.bytes().rev() {
            let dec = if c.is_ascii_digit() { c - b'0' } else { 10 + c - b'A' };
            for i in 0..4 {
                self.bits.push(dec & (1 << i) != 0);
            }
        }
        true
    }

    /// From `(triangle index, 3MF string)` pairs in increasing triangle
    /// order. Pairs with an invalid string are skipped.
    #[must_use]
    pub fn from_strings<'a>(strings: impl IntoIterator<Item = (u32, &'a str)>) -> Self {
        let mut out = Self::default();
        for (t, s) in strings {
            out.push_triangle_string(t, s);
        }
        out
    }

    /// Bambu's `get_triangle_as_string`: triangle `triangle`'s 3MF string,
    /// empty when it is not painted.
    #[must_use]
    pub fn triangle_string(&self, triangle: u32) -> String {
        let Ok(k) = self.triangles.binary_search_by_key(&triangle, |t| t.0) else {
            return String::new();
        };
        let (start, end) = self.range(k);
        let mut digits = Vec::with_capacity((end - start) / 4);
        let mut offset = start;
        while offset < end {
            let mut code = 0u8;
            for i in (0..4).rev() {
                code = (code << 1) | u8::from(self.bits.get(offset + i).copied().unwrap_or(false));
            }
            offset += 4;
            digits.push(if code < 10 { b'0' + code } else { b'A' + code - 10 });
        }
        digits.reverse();
        String::from_utf8(digits).unwrap_or_default()
    }

    /// Every painted triangle and its 3MF string, in triangle order.
    #[must_use]
    pub fn strings(&self) -> Vec<(u32, String)> {
        self.triangles.iter().map(|&(t, _)| (t, self.triangle_string(t))).collect()
    }

    /// The bit range of the `k`th entry.
    pub(crate) fn range(&self, k: usize) -> (usize, usize) {
        let start = self.triangles[k].1 as usize;
        let end = self.triangles.get(k + 1).map_or(self.bits.len(), |t| t.1 as usize);
        (start, end)
    }

    /// Bambu's lightweight `TriangleSelector::has_facets(data, state)`:
    /// whether some leaf has `state`, without building a selector.
    #[must_use]
    pub fn has_state(&self, state: State) -> bool {
        let test = i32::from(state.0);
        let mut parents_children: Vec<i32> = Vec::with_capacity(64);
        for k in 0..self.triangles.len() {
            let mut ibit = self.range(k).0;
            let bits = &self.bits;
            let mut next_nibble = || {
                let mut n = 0i32;
                for i in 0..4 {
                    n |= i32::from(bits.get(ibit).copied().unwrap_or(false)) << i;
                    ibit += 1;
                }
                n
            };
            let mut num_children_or_state = || {
                let code = next_nibble();
                let splits = code & 0b11;
                if splits == 0 {
                    if code & 0b1100 == 0b1100 {
                        let mut next = next_nibble();
                        let mut num = 0;
                        while next == 0b1111 {
                            num += 1;
                            next = next_nibble();
                        }
                        next + 15 * num + 3
                    } else {
                        code >> 2
                    }
                } else {
                    -splits - 1
                }
            };
            let state = num_children_or_state();
            if state < 0 {
                parents_children.clear();
                parents_children.push(-state);
                while let Some(last) = parents_children.last_mut() {
                    *last -= 1;
                    if *last >= 0 {
                        let s = num_children_or_state();
                        if s < 0 {
                            parents_children.push(-s);
                        } else if s == test {
                            return true;
                        }
                    } else {
                        parents_children.pop();
                    }
                }
            } else if state == test {
                return true;
            }
        }
        false
    }

    /// The data of `triangles` (indices into this data's mesh), renumbered
    /// to `0..` in that order: a part's slice of an object's painting.
    /// `triangles` must be increasing.
    #[must_use]
    pub fn extract(&self, triangles: std::ops::Range<u32>) -> Self {
        let mut out = Self::default();
        for k in 0..self.triangles.len() {
            let t = self.triangles[k].0;
            if triangles.contains(&t) {
                let (a, b) = self.range(k);
                out.triangles.push((t - triangles.start, out.bits.len() as u32));
                out.bits.extend_from_slice(&self.bits[a..b]);
            }
        }
        out
    }

    /// Only the triangles `keep` accepts (indices unchanged).
    #[must_use]
    pub fn filter(&self, keep: impl Fn(u32) -> bool) -> Self {
        let mut out = Self::default();
        for k in 0..self.triangles.len() {
            let t = self.triangles[k].0;
            if keep(t) {
                let (a, b) = self.range(k);
                out.triangles.push((t, out.bits.len() as u32));
                out.bits.extend_from_slice(&self.bits[a..b]);
            }
        }
        out
    }

    /// Appends `other` with its triangles shifted by `offset` (merging the
    /// parts of an object). `offset` must be past every triangle already here.
    pub fn append(&mut self, other: &Self, offset: u32) {
        let base = self.bits.len() as u32;
        self.triangles.extend(other.triangles.iter().map(|&(t, b)| (t + offset, b + base)));
        self.bits.extend_from_slice(&other.bits);
    }
}
