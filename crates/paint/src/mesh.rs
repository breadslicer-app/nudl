//! What the selector needs from the mesh: libslic3r's `its_face_neighbors`
//! (sequential `create_face_neighbors_index`) and `its_face_normals`.

use crate::math::{Vec3, cross, normalized, sub};

/// For each face, the face across each edge `(v[i], v[i+1])`, -1 if none.
/// An edge pairs with the first later face (in face order, among those
/// around its first vertex) that runs it the other way and is still free
/// there, as Bambu's `create_face_neighbors_index`.
#[must_use]
pub fn face_neighbors(faces: &[[u32; 3]], vertex_count: usize) -> Vec<[i32; 3]> {
    // Faces around each vertex, ascending (Bambu's `VertexFaceIndex`).
    let mut count = vec![0u32; vertex_count + 1];
    for f in faces {
        for &v in f {
            if let Some(c) = count.get_mut(v as usize + 1) {
                *c += 1;
            }
        }
    }
    for i in 1..count.len() {
        count[i] += count[i - 1];
    }
    let mut fill = count.clone();
    let mut around = vec![0u32; faces.len() * 3];
    for (fi, f) in faces.iter().enumerate() {
        for &v in f {
            if let Some(slot) = fill.get_mut(v as usize) {
                around[*slot as usize] = fi as u32;
                *slot += 1;
            }
        }
    }
    let mut neighbors = vec![[-1i32; 3]; faces.len()];
    for face_idx in 0..faces.len() {
        let tri = faces[face_idx];
        for edge_index in 0..3 {
            if neighbors[face_idx][edge_index] != -1 {
                continue;
            }
            let (e0, e1) = (tri[edge_index], tri[(edge_index + 1) % 3]);
            let Some(range) = count.get(e0 as usize..=e0 as usize + 1) else { continue };
            for &other in &around[range[0] as usize..range[1] as usize] {
                let other = other as usize;
                if other <= face_idx {
                    continue;
                }
                let of = faces[other];
                let Some(vertex_index) = of.iter().position(|&v| v == e1) else { continue };
                if e0 != of[(vertex_index + 1) % 3] {
                    continue;
                }
                if neighbors[other][vertex_index] != -1 {
                    continue;
                }
                neighbors[face_idx][edge_index] = other as i32;
                neighbors[other][vertex_index] = face_idx as i32;
                break;
            }
        }
    }
    neighbors
}

/// Unit normal of each face (`(v1 - v0) x (v2 - v0)`, normalized).
#[must_use]
pub fn face_normals(vertices: &[Vec3], faces: &[[u32; 3]]) -> Vec<Vec3> {
    faces
        .iter()
        .map(|f| {
            let [a, b, c] = f.map(|i| vertices[i as usize]);
            normalized(cross(sub(b, a), sub(c, a)))
        })
        .collect()
}
