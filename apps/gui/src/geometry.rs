//! CPU-side geometry for the 3D view: the model, and the toolpaths as
//! Bambu's G-code viewer draws them, coloured by feature.

use nudl_engine::{Role, SlicedPrint};
use rayon::prelude::*;
use sc_mesh_core::IndexedMesh;

use crate::render::{PathSegment, Vertex};

/// The model's colour: Breadslicer's warm light grey (0.82, 0.82, 0.80).
const MODEL_COLOR: [u8; 4] = [209, 209, 204, 255];

/// Bambu Studio's preview colours by feature.
#[must_use]
pub(crate) fn role_color(role: Role) -> [u8; 4] {
    match role {
        Role::OuterWall => [255, 140, 20, 255],
        Role::InnerWall => [255, 214, 92, 255],
        Role::GapFill => [235, 235, 235, 255],
        Role::SparseInfill => [178, 52, 44, 255],
        Role::SolidInfill => [156, 82, 206, 255],
        Role::TopSurface => [235, 64, 64, 255],
        Role::BottomSurface => [104, 98, 210, 255],
        Role::Bridge => [70, 140, 200, 255],
        Role::Skirt | Role::Brim => [0, 150, 120, 255],
        #[allow(unreachable_patterns)]
        _ => [180, 180, 180, 255],
    }
}

/// The zonal infill's pre-roof lines (sparse infill with its own speed
/// limit): a lighter red than the core, so they read as part of the infill.
const PREROOF_COLOR: [u8; 4] = [236, 128, 96, 255];

/// A path's colour by feature.
fn path_color(path: &nudl_engine::ExtrusionPath) -> [u8; 4] {
    if path.role == Role::SparseInfill && path.speed_cap > 0.0 { PREROOF_COLOR } else { role_color(path.role) }
}

/// Flag of a selected object, taken off the vertex alpha (see `fs_lit`).
pub(crate) const FLAG_SELECTED: u8 = 64;
/// Flag of an object off the printable area.
pub(crate) const FLAG_OUTSIDE: u8 = 128;
/// Flag of an object on another plate than the active one (dimmed).
pub(crate) const FLAG_OTHER_PLATE: u8 = 32;

/// The model's colour with `flags` in its alpha.
#[must_use]
pub(crate) fn model_color(flags: u8) -> [u8; 4] {
    let mut c = MODEL_COLOR;
    c[3] = 255 - flags;
    c
}

/// The transform an object is drawn with: from its mesh (as loaded) to its
/// bed-space mesh `world`, slid by `slide` (mm). The offset is the one
/// `Object::world_mesh` put its first vertex at, so the drawn object lies
/// exactly on its picking mesh without walking all its vertices.
#[must_use]
pub(crate) fn instance_affine(o: &nudl_model::Object, world: &nudl_model::WorldMesh, slide: [f32; 3]) -> [[f32; 4]; 3] {
    let m = o.placement.linear();
    let (Some(v), Some(w)) = (o.mesh.vertices().first(), world.mesh.vertices().first()) else {
        return [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
    };
    let v = [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])];
    [0, 1, 2].map(|r| {
        let moved = m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2];
        let off = f64::from(w[r]) - moved + f64::from(slide[r]);
        [m[r][0] as f32, m[r][1] as f32, m[r][2] as f32, off as f32]
    })
}

/// Every object's bed-space mesh in one vertex and index list: what the view
/// uploaded on every change before it drew instances (for `--screenshot`'s
/// measurement only).
#[must_use]
pub(crate) fn merged_for_bench(world: &[std::sync::Arc<nudl_model::WorldMesh>]) -> (Vec<Vertex>, Vec<u32>) {
    let nv: usize = world.iter().map(|w| w.mesh.vertices().len()).sum();
    let nf: usize = world.iter().map(|w| w.mesh.faces().len()).sum();
    let mut vertices = Vec::with_capacity(nv);
    let mut indices = Vec::with_capacity(nf * 3);
    for w in world {
        let base = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
        vertices.par_extend(w.mesh.vertices().par_iter().map(|v| Vertex {
            pos: [v[0], v[1], v[2]],
            color: MODEL_COLOR,
        }));
        indices.par_extend(
            w.mesh
                .faces()
                .par_iter()
                .flat_map_iter(|t| t.vertices.map(|v| u32::try_from(usize::from(v)).unwrap_or(0) + base)),
        );
    }
    (vertices, indices)
}

/// Bambu's colours for the parts that do not print (`GLVolume`'s
/// `MODEL_MIDIFIER_COL`, `MODEL_NEGTIVE_COL`, `SUPPORT_ENFORCER_COL`,
/// `SUPPORT_BLOCKER_COL`), alpha included: they are drawn see-through.
#[must_use]
pub(crate) fn volume_color(kind: nudl_model::VolumeKind) -> [u8; 4] {
    use nudl_model::VolumeKind;
    match kind {
        VolumeKind::Modifier => [255, 255, 0, 153],
        VolumeKind::Negative => [77, 77, 77, 102],
        VolumeKind::SupportEnforcer => [77, 77, 255, 102],
        VolumeKind::SupportBlocker => [255, 77, 77, 102],
        VolumeKind::Part => MODEL_COLOR,
    }
}

/// The plate's volumes (bed space) as one triangle list in their colours.
#[must_use]
pub(crate) fn volumes_mesh(volumes: &[(&IndexedMesh, nudl_model::VolumeKind)]) -> (Vec<Vertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (mesh, kind) in volumes {
        let base = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
        let color = volume_color(*kind);
        vertices.extend(mesh.vertices().iter().map(|v| Vertex { pos: [v[0], v[1], v[2]], color }));
        indices.extend(
            mesh.faces()
                .iter()
                .flat_map(|t| t.vertices.map(|v| u32::try_from(usize::from(v)).unwrap_or(0) + base)),
        );
    }
    (vertices, indices)
}

/// The toolpaths as Bambu's advanced G-code viewer draws them (#88,
/// `AdvancedRenderer.cpp`): one [`PathSegment`] per extrusion segment, which
/// the view draws as an instance of its prism (`render::PRISM_INDICES`). A
/// segment joins the one before (`add_segment`'s `has_prev`: the wedge that
/// closes the corner) when that one, the last drawn in the layer, ends
/// where it starts: along a path, and from one path to the next when no
/// travel is between them (a change of feature alone does not break it).
/// Returns the segments and the first segment of every layer (plus the
/// end), so a layer range is one draw.
///
/// Each segment's colour is its feature's; with several filaments (`plan`)
/// its alpha is the filament slot printing it (255: none, the tower), which
/// the view colours by when it shows filaments (`render::Uniforms::
/// paths_mode`): a view, not another mesh. `tower`: the prime tower's
/// rectangle `(x0, y0, x1, y1)`, mm, and its last layer, drawn as its walls.
#[must_use]
pub(crate) fn toolpath_mesh(
    print: &SlicedPrint,
    plan: Option<&nudl_gcode::multi::ToolPlan>,
    tower: Option<(f64, f64, f64, f64, usize)>,
) -> (Vec<PathSegment>, Vec<u32>) {
    // Build every layer in parallel, then concatenate.
    let per_layer: Vec<Vec<PathSegment>> = print
        .layers
        .par_iter()
        .enumerate()
        .map(|(li, layer)| {
            let top = layer.print_z as f32;
            let mut out = Vec::new();
            let runs = plan.and_then(|plan| plan.runs.get(li));
            let tower_paths = tower_paths(tower, li, layer.height);
            // The last segment drawn in the layer: its start and its end.
            let mut last: Option<(nudl_geom::Point, nudl_geom::Point)> = None;
            for (pi, path) in layer.paths.iter().chain(&tower_paths).enumerate() {
                let color = if pi >= layer.paths.len() {
                    TOWER_COLOR
                } else {
                    let mut c = path_color(path);
                    if let Some(slot) = runs.and_then(|runs| runs.iter().rev().find(|r| r.0 <= pi)).and_then(|r| u8::try_from(r.1).ok()) {
                        c[3] = slot.min(254);
                    }
                    c
                };
                // Objects with their own layer height share a layer with
                // the others (#60): each path is as thick as it prints. A
                // bridge's thread is round (`width == height`): the layer's.
                let height = if (path.height - layer.height).abs() > 1e-9 && (path.width - path.height).abs() > 1e-9 {
                    path.height
                } else {
                    layer.height
                };
                let size = [path.width as f32, height as f32];
                let pts = &path.points;
                let n = pts.len();
                if n < 2 {
                    continue;
                }
                let segs = if path.closed { n } else { n - 1 };
                for i in 0..segs {
                    let (a, b) = (pts[i], pts[(i + 1) % n]);
                    if !drawn(a, b) {
                        // Too short to draw: the chain goes on past it.
                        if let Some(l) = last.as_mut()
                            && l.1 == a
                        {
                            l.1 = b;
                        }
                        continue;
                    }
                    let prev = match last {
                        Some((s, e)) if e == a => s,
                        _ => a,
                    };
                    out.push(PathSegment {
                        start: [nudl_geom_mm(a.x), nudl_geom_mm(a.y), top],
                        end: [nudl_geom_mm(b.x), nudl_geom_mm(b.y)],
                        prev: [nudl_geom_mm(prev.x), nudl_geom_mm(prev.y)],
                        size,
                        color,
                    });
                    last = Some((a, b));
                }
            }
            out
        })
        .collect();
    let total: usize = per_layer.iter().map(Vec::len).sum();
    let mut segments = Vec::with_capacity(total);
    let mut starts = Vec::with_capacity(per_layer.len() + 1);
    for layer in per_layer {
        starts.push(u32::try_from(segments.len()).unwrap_or(u32::MAX));
        segments.extend_from_slice(&layer);
    }
    starts.push(u32::try_from(segments.len()).unwrap_or(u32::MAX));
    (segments, starts)
}

/// The prime tower's walls on layer `li` (none past its last layer).
fn tower_paths(tower: Option<(f64, f64, f64, f64, usize)>, li: usize, height: f64) -> Vec<nudl_engine::ExtrusionPath> {
    let Some((x0, y0, x1, y1, last)) = tower else { return Vec::new() };
    if li > last {
        return Vec::new();
    }
    let p = |x: f64, y: f64| nudl_geom::point_mm(x, y);
    vec![nudl_engine::ExtrusionPath {
        role: Role::Skirt,
        points: vec![p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)],
        closed: true,
        width: 0.5,
        height,
        speed_cap: 0.0,
    }]
}

/// Whether the segment from `a` to `b` is drawn: not under 0.1 µm long.
fn drawn(a: nudl_geom::Point, b: nudl_geom::Point) -> bool {
    let (dx, dy) = (nudl_geom_mm(b.x) - nudl_geom_mm(a.x), nudl_geom_mm(b.y) - nudl_geom_mm(a.y));
    (dx * dx + dy * dy).sqrt() >= 1e-4
}

/// What [`toolpath_mesh`] of `print` (with the tower `tower`) takes on the
/// GPU, bytes, counted without building it: the same segments, the same
/// ones skipped. Whether a preview fits on the GPU.
#[must_use]
pub(crate) fn toolpath_mesh_bytes(print: &SlicedPrint, tower: Option<(f64, f64, f64, f64, usize)>) -> u64 {
    let segments = |pts: &[nudl_geom::Point], closed: bool| -> u64 {
        let n = pts.len();
        if n < 2 {
            return 0;
        }
        let segs = if closed { n } else { n - 1 };
        (0..segs).filter(|&i| drawn(pts[i], pts[(i + 1) % n])).count() as u64
    };
    let count: u64 = print
        .layers
        .par_iter()
        .enumerate()
        .map(|(li, layer)| {
            layer.paths.iter().chain(&tower_paths(tower, li, layer.height)).map(|p| segments(&p.points, p.closed)).sum::<u64>()
        })
        .sum();
    count * size_of::<PathSegment>() as u64
}

/// The prime tower in the preview.
const TOWER_COLOR: [u8; 4] = [140, 150, 160, 255];

#[inline]
fn nudl_geom_mm(v: i64) -> f32 {
    nudl_geom::unscaled(v) as f32
}

/// A box from `lo` to `hi`, mm (the prime tower on the plate).
#[must_use]
pub(crate) fn cuboid(lo: [f64; 3], hi: [f64; 3]) -> IndexedMesh {
    let v = |x: f64, y: f64, z: f64| sc_mesh_core::Vertex::new([x as f32, y as f32, z as f32]);
    let vertices = vec![
        v(lo[0], lo[1], lo[2]),
        v(hi[0], lo[1], lo[2]),
        v(hi[0], hi[1], lo[2]),
        v(lo[0], hi[1], lo[2]),
        v(lo[0], lo[1], hi[2]),
        v(hi[0], lo[1], hi[2]),
        v(hi[0], hi[1], hi[2]),
        v(lo[0], hi[1], hi[2]),
    ];
    let faces = [
        [0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7], [0, 1, 5], [0, 5, 4],
        [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7],
    ]
    .iter()
    .map(|&f| sc_mesh_core::IndexedTriangle::from_raw_indices(f))
    .collect();
    IndexedMesh::new(None, vertices, faces)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::PRISM_INDICES;
    use glam::Vec3;

    /// Bambu's prism of a segment as `AdvancedRenderer`'s `do_export` builds
    /// it on the CPU, the same vertices `vs_paths` builds on the GPU.
    fn prism(s: &PathSegment) -> [Vec3; 10] {
        let start = Vec3::from(s.start);
        let end = Vec3::new(s.end[0], s.end[1], s.start[2]);
        let line_dir = (end - start).normalize();
        let right = Vec3::new(line_dir.y, -line_dir.x, 0.0).normalize();
        let up = right.cross(line_dir);
        let (hw, hh) = (0.5 * s.size[0], 0.5 * s.size[1]);
        let ring = |c: Vec3| {
            let c = c - hh * up;
            [c + hh * up, c + hw * right, c - hh * up, c - hw * right]
        };
        let (a, b) = (ring(start), ring(end));
        let (left, right_corner) = if s.prev == [s.start[0], s.start[1]] {
            (a[3], a[1])
        } else {
            let prev_dir = (start - Vec3::new(s.prev[0], s.prev[1], s.start[2])).normalize();
            let prev_right = Vec3::new(prev_dir.y, -prev_dir.x, 0.0).normalize();
            let c = start - hh * prev_right.cross(prev_dir);
            (c - hw * prev_right, c + hw * prev_right)
        };
        [a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3], left, right_corner]
    }

    fn near(a: Vec3, b: Vec3) -> bool {
        a.distance(b) < 1e-5
    }

    const CORNER_AND_TRAVEL: &str = "; CHANGE_LAYER
; Z_HEIGHT: 0.2
; LAYER_HEIGHT: 0.2
; FEATURE: Outer wall
; LINE_WIDTH: 0.42
G1 X0 Y0
G1 X10 Y0 E0.5
G1 X10 Y10 E0.5
; FEATURE: Inner wall
G1 X0 Y10 E0.5
G1 X20 Y20
G1 X30 Y20 E0.5
; CHANGE_LAYER
; Z_HEIGHT: 0.4
; LAYER_HEIGHT: 0.2
G1 X40 Y20 E0.5
";

    /// A segment joins the one before along a path and across a change of
    /// feature with no travel: its wedge's corners are that segment's end
    /// corners (the joint is closed). A travel or a new layer breaks it.
    #[test]
    fn joints_share_the_corners_and_a_travel_breaks_the_path() {
        let print = crate::sliced::toolpaths(CORNER_AND_TRAVEL);
        let (s, starts) = toolpath_mesh(&print, None, None);
        assert_eq!(starts, vec![0, 4, 5]);
        let none = |i: usize| s[i].prev == [s[i].start[0], s[i].start[1]];
        assert!(none(0), "the first segment joins nothing");
        assert_eq!(s[1].prev, [0.0, 0.0], "the corner joins the segment before");
        assert_eq!(s[2].prev, [10.0, 0.0], "a change of feature alone does not break the path");
        assert_ne!(s[1].color, s[2].color);
        assert!(none(3), "a travel breaks the path");
        assert!(none(4), "a new layer starts with nothing before");
        for k in [1, 2] {
            let (before, this) = (prism(&s[k - 1]), prism(&s[k]));
            assert!(near(this[8], before[7]) && near(this[9], before[5]), "segment {k}'s wedge is not the joint");
        }
        // With nothing before, the wedge folds onto the start's corners.
        let p = prism(&s[0]);
        assert!(near(p[8], p[3]) && near(p[9], p[1]));
    }

    /// With several filaments each segment keeps its feature's colour and
    /// carries its filament slot in the alpha (the view colours by it); with
    /// one, the alpha is 255.
    #[test]
    fn a_segment_carries_its_filament_slot() {
        let print = crate::sliced::toolpaths(CORNER_AND_TRAVEL);
        let (plain, _) = toolpath_mesh(&print, None, None);
        assert!(plain.iter().all(|s| s.color[3] == 255));
        // Layer 0: path 0 on slot 0, path 1 on slot 1; layer 1 on slot 1.
        let plan = nudl_gcode::multi::ToolPlan { runs: vec![vec![(0, 0), (1, 1)], vec![(0, 1)]], first_filament: 0, slots: 2 };
        let (s, starts) = toolpath_mesh(&print, Some(&plan), None);
        assert_eq!(starts, vec![0, 4, 5]);
        assert_eq!(s.iter().map(|s| s.color[3]).collect::<Vec<_>>(), vec![0, 0, 1, 1, 1]);
        assert!(s.iter().zip(&plain).all(|(a, b)| a.color[..3] == b.color[..3]), "the feature's colour stays");
    }

    /// The prism's rhombus: the line's top at the layer's Z, its bottom a
    /// layer height down, its sides half the width out at mid height; both
    /// ends capped.
    #[test]
    fn the_section_is_a_rhombus_capped_at_both_ends() {
        let print = crate::sliced::toolpaths(CORNER_AND_TRAVEL);
        let (s, _) = toolpath_mesh(&print, None, None);
        let p = prism(&s[0]);
        assert!(near(p[0], Vec3::new(0.0, 0.0, 0.2)));
        assert!(near(p[2], Vec3::new(0.0, 0.0, 0.0)));
        assert!(near(p[1], Vec3::new(0.0, -0.21, 0.1)) && near(p[3], Vec3::new(0.0, 0.21, 0.1)));
        assert!(near(p[4], Vec3::new(10.0, 0.0, 0.2)));
        let tris: Vec<[u16; 3]> = PRISM_INDICES.as_chunks::<3>().0.to_vec();
        for cap in [[[0, 2, 1], [0, 3, 2]], [[4, 5, 6], [4, 6, 7]]] {
            for t in cap {
                assert!(tris.contains(&t), "cap triangle {t:?} missing");
                let [a, b, c] = t.map(|i| p[usize::from(i)]);
                assert!((b - a).cross(c - a).length() > 1e-6, "cap triangle {t:?} is flat");
            }
        }
        // Every triangle of the prism is drawn: 12 for the box, 4 for the
        // joint's wedge.
        assert_eq!(tris.len(), 16);
    }

    /// A closed path (the prime tower's walls) closes: its last segment
    /// back to the first point joins the one before it; the first joins
    /// nothing (it starts after a travel).
    #[test]
    fn a_closed_path_draws_its_closing_segment() {
        let print = crate::sliced::toolpaths(CORNER_AND_TRAVEL);
        let (s, starts) = toolpath_mesh(&print, None, Some((50.0, 50.0, 60.0, 60.0, 0)));
        assert_eq!(starts, vec![0, 8, 9]);
        let tower = &s[4..8];
        assert_eq!(tower[0].prev, [tower[0].start[0], tower[0].start[1]]);
        assert_eq!([tower[3].start[0], tower[3].start[1], tower[3].end[0], tower[3].end[1]], [50.0, 60.0, 50.0, 50.0]);
        assert_eq!(tower[3].prev, [60.0, 60.0]);
    }

    /// The preview's size counted without building it is what it takes,
    /// with the tower and a segment too short to draw.
    #[test]
    fn the_preview_size_is_counted_exactly() {
        let g = "; CHANGE_LAYER
; Z_HEIGHT: 0.2
; LAYER_HEIGHT: 0.2
; FEATURE: Outer wall
; LINE_WIDTH: 0.42
G1 X0 Y0
G1 X10 Y0 E0.5
G1 X10 Y0.00001 E0.001
G1 X10 Y10 E0.5
; CHANGE_LAYER
; Z_HEIGHT: 0.4
; LAYER_HEIGHT: 0.2
G1 X20 Y10 E0.5
G1 X20 Y20 E0.5
";
        let print = crate::sliced::toolpaths(g);
        for tower in [None, Some((30.0, 30.0, 40.0, 40.0, 0))] {
            let (segments, _) = toolpath_mesh(&print, None, tower);
            let built = size_of_val(segments.as_slice()) as u64;
            assert!(built > 0);
            assert_eq!(toolpath_mesh_bytes(&print, tower), built, "tower {tower:?}");
        }
    }
}
