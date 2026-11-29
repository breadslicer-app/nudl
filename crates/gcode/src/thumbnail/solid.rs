//! The plate's pictures drawn from its objects' meshes, as Bambu Studio
//! draws them (`GLCanvas3D::_render_thumbnail_internal`): an orthographic
//! camera from the front left and above (`Camera::set_iso_orientation`)
//! fitted to the objects' box (`zoom_to_box`), each face lit by its
//! `thumbnail` shader's two lights; the unlit picture in the filament's
//! colour; the bed from above (`Top_Plate`); each object in its pick colour.
//! Faces are flat, as Bambu's volumes, so the pictures are a few flat
//! colours that compress to a few KB.

use sc_mesh_core::IndexedMesh;

use super::{Image, TopView};

/// An object's mesh as the pictures draw it: bed space, mm.
#[derive(Clone, Copy, Debug)]
pub struct Solid<'a> {
    pub mesh: &'a IndexedMesh,
    /// The filament slot of each run of faces, `(first face, slot)`; empty:
    /// slot 0 throughout.
    pub runs: &'a [(usize, usize)],
}

impl<'a> Solid<'a> {
    /// `mesh` in one filament.
    #[must_use]
    pub const fn new(mesh: &'a IndexedMesh) -> Self {
        Self { mesh, runs: &[] }
    }
}

const S2: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// The `thumbnail` shader's lights, in camera space.
const LIGHT_TOP_DIR: [f64; 3] = [-0.457_495_7, 0.457_495_7, 0.762_492_9];
const LIGHT_FRONT_DIR: [f64; 3] = [0.698_507_4, 0.139_701_5, 0.698_507_4];
const INTENSITY_CORRECTION: f64 = 0.6;
const LIGHT_TOP_DIFFUSE: f64 = 0.8 * INTENSITY_CORRECTION;
const LIGHT_FRONT_DIFFUSE: f64 = 0.3 * INTENSITY_CORRECTION;
const INTENSITY_AMBIENT: f64 = 0.3;
/// `emission_factor` of the plate pictures.
const EMISSION: f64 = 0.1;
/// Bambu draws a filament darker than this at this grey
/// (`adjust_color_for_rendering`).
const BLACK_THRESHOLD: f64 = 0.2;

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// An orthographic camera: its axes in bed space, what it looks at, pixels
/// per mm.
#[derive(Clone, Copy, Debug)]
struct Camera {
    right: [f64; 3],
    up: [f64; 3],
    /// Towards the camera.
    back: [f64; 3],
    target: [f64; 3],
    zoom: f64,
    size: u32,
}

impl Camera {
    /// Bambu's iso view (`Rx(-45°) Rz(45°)`: from the front left, 45° up)
    /// fitted to `lo`..`hi` as `zoom_to_box` fits it.
    fn iso(lo: [f64; 3], hi: [f64; 3], size: u32) -> Self {
        let mut c = Self {
            right: [S2, -S2, 0.0],
            up: [0.5, 0.5, S2],
            back: [-0.5, -0.5, S2],
            target: [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0],
            zoom: 1.0,
            size,
        };
        let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for k in 0..8 {
            let p = [[lo[0], hi[0]][k & 1], [lo[1], hi[1]][k >> 1 & 1], [lo[2], hi[2]][k >> 2 & 1]];
            let d = [p[0] - c.target[0], p[1] - c.target[1], p[2] - c.target[2]];
            let (x, y) = (dot(d, c.right), dot(d, c.up));
            (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
        }
        // `DefaultZoomToBoxMarginFactor`.
        let span = ((x1 - x0) * 1.025).max((y1 - y0) * 1.025).max(1e-6);
        c.zoom = f64::from(size) / span;
        c
    }

    /// From above, the bed's back at the top, as [`TopView`] frames it.
    fn top(view: TopView) -> Self {
        Self {
            right: [1.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            back: [0.0, 0.0, 1.0],
            target: [view.centre[0], view.centre[1], 0.0],
            zoom: view.scale,
            size: view.size,
        }
    }

    /// Pixel x, y (down) and depth (larger is nearer) of bed point `p`, at
    /// `samples` x `samples` per pixel.
    fn project(&self, p: [f64; 3], samples: u32) -> [f64; 3] {
        let d = [p[0] - self.target[0], p[1] - self.target[1], p[2] - self.target[2]];
        let half = f64::from(self.size * samples) / 2.0;
        let z = self.zoom * f64::from(samples);
        [half + dot(d, self.right) * z, half - dot(d, self.up) * z, dot(d, self.back)]
    }

    /// The `thumbnail` shader's lighting of a face of normal `n` (unit,
    /// bed space): ambient, the top light, the front light and the
    /// emission (its specular term is below a grey level here).
    fn intensity(&self, n: [f64; 3]) -> f64 {
        let e = [dot(n, self.right), dot(n, self.up), dot(n, self.back)];
        INTENSITY_AMBIENT
            + dot(e, LIGHT_TOP_DIR).max(0.0) * LIGHT_TOP_DIFFUSE
            + dot(e, LIGHT_FRONT_DIR).max(0.0) * LIGHT_FRONT_DIFFUSE
            + EMISSION
    }
}

/// What a face is drawn with.
#[derive(Clone, Copy)]
enum Paint<'a> {
    /// Lit in its slot's colour, and unlit (Bambu's alpha says the slot).
    Shaded(&'a [[u8; 3]]),
    /// Lit, one picture.
    Lit(&'a [[u8; 3]]),
    /// One colour, no light (the pick picture).
    Flat([u8; 4]),
}

/// Depth-tested buffers of `size * samples` square.
struct Raster {
    side: usize,
    depth: Vec<f32>,
    colour: Vec<[u8; 4]>,
    /// The unlit picture, when drawing both.
    flat: Vec<[u8; 4]>,
}

impl Raster {
    fn new(side: usize, both: bool) -> Self {
        Self {
            side,
            depth: vec![f32::NEG_INFINITY; side * side],
            colour: vec![[0; 4]; side * side],
            flat: if both { vec![[0; 4]; side * side] } else { Vec::new() },
        }
    }

    /// Fills the triangle of pixels `t` (x, y, depth) whose centres it
    /// covers, nearer than what is there.
    fn triangle(&mut self, t: [[f64; 3]; 3], colour: [u8; 4], flat: [u8; 4]) {
        let [a, b, c] = t;
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
        if area.abs() < 1e-12 {
            return;
        }
        let inv = 1.0 / area;
        let side = self.side as f64;
        let x0 = a[0].min(b[0]).min(c[0]).max(0.0).floor() as usize;
        let x1 = (a[0].max(b[0]).max(c[0]).ceil().min(side)).max(0.0) as usize;
        let y0 = a[1].min(b[1]).min(c[1]).max(0.0).floor() as usize;
        let y1 = (a[1].max(b[1]).max(c[1]).ceil().min(side)).max(0.0) as usize;
        let both = !self.flat.is_empty();
        for y in y0..y1 {
            let py = y as f64 + 0.5;
            let row = y * self.side;
            for x in x0..x1 {
                let px = x as f64 + 0.5;
                let wa = ((b[0] - px) * (c[1] - py) - (c[0] - px) * (b[1] - py)) * inv;
                let wb = ((c[0] - px) * (a[1] - py) - (a[0] - px) * (c[1] - py)) * inv;
                let wc = 1.0 - wa - wb;
                if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                    continue;
                }
                let z = (wa * a[2] + wb * b[2] + wc * c[2]) as f32;
                let i = row + x;
                if z > self.depth[i] {
                    self.depth[i] = z;
                    self.colour[i] = colour;
                    if both {
                        self.flat[i] = flat;
                    }
                }
            }
        }
    }

    /// Every front face of `solids` seen by `cam`.
    fn draw(&mut self, solids: &[(Solid<'_>, Paint<'_>)], cam: &Camera, samples: u32) {
        for (solid, paint) in solids {
            let m = solid.mesh;
            let verts = m.vertices();
            let mut run = 0;
            for (f, face) in m.faces().iter().enumerate() {
                while solid.runs.get(run + 1).is_some_and(|r| r.0 <= f) {
                    run += 1;
                }
                let slot = solid.runs.get(run).map_or(0, |r| r.1);
                let p = face.vertices.map(|v| {
                    let v = verts[v.get() as usize];
                    [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])]
                });
                let (u, v) = ([p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]], [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]]);
                let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
                let len = dot(n, n).sqrt();
                // Back faces are behind front ones (Bambu culls them).
                if len == 0.0 || dot(n, cam.back) <= 0.0 {
                    continue;
                }
                let n = n.map(|c| c / len);
                let (colour, flat) = match *paint {
                    Paint::Shaded(colours) | Paint::Lit(colours) => {
                        let rgb = colours.get(slot).or(colours.first()).copied().unwrap_or([255; 3]);
                        let i = cam.intensity(n);
                        let lit = rgb.map(|c| (unit(c) * i * 255.0).round().clamp(0.0, 255.0) as u8);
                        let alpha = 255 - u8::try_from(slot.min(255)).unwrap_or(255);
                        ([lit[0], lit[1], lit[2], 255], [rgb[0], rgb[1], rgb[2], alpha])
                    }
                    Paint::Flat(c) => (c, c),
                };
                self.triangle(p.map(|q| cam.project(q, samples)), colour, flat);
            }
        }
    }
}

/// A colour channel, 0..1.
fn unit(c: u8) -> f64 {
    f64::from(c) / 255.0
}

/// Bambu's `adjust_color_for_rendering`: a filament with every channel
/// below [`BLACK_THRESHOLD`] is drawn in that grey.
fn adjusted(rgb: [u8; 3]) -> [u8; 3] {
    let t = (BLACK_THRESHOLD * 255.0).round() as u8;
    if rgb.iter().all(|&c| f64::from(c) / 255.0 < BLACK_THRESHOLD) { [t; 3] } else { rgb }
}

/// `buf` (`size * samples` square) averaged down to `size`: each pixel the
/// mean of its samples, the background transparent black (as Bambu reads
/// its multisampled picture back).
fn resolve(buf: &[[u8; 4]], size: u32, samples: u32) -> Image {
    let (n, s) = (size as usize, samples as usize);
    let side = n * s;
    let mut rgba = Vec::with_capacity(n * n * 4);
    let count = (s * s) as u32;
    for y in 0..n {
        for x in 0..n {
            let mut sum = [0u32; 4];
            for dy in 0..s {
                for p in &buf[(y * s + dy) * side + x * s..][..s] {
                    for k in 0..4 {
                        sum[k] += u32::from(p[k]);
                    }
                }
            }
            rgba.extend(sum.map(|v| ((v + count / 2) / count) as u8));
        }
    }
    Image { width: size, height: size, rgba }
}

/// The box Bambu fits the camera to: the objects', 10% wider each side,
/// 20% taller above and below the bed.
fn plate_box(solids: &[Solid<'_>]) -> Option<([f64; 3], [f64; 3])> {
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for s in solids {
        for v in s.mesh.vertices() {
            for k in 0..3 {
                lo[k] = lo[k].min(f64::from(v[k]));
                hi[k] = hi[k].max(f64::from(v[k]));
            }
        }
    }
    if lo[0] > hi[0] {
        return None;
    }
    lo[2] = 0.0;
    let (w, d, h) = (hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]);
    Some((
        [lo[0] - w * 0.1, lo[1] - d * 0.1, lo[2] - h * 0.2],
        [hi[0] + w * 0.1, hi[1] + d * 0.1, hi[2] + h * 0.2],
    ))
}

/// Samples per pixel side of the plate pictures (Bambu draws them
/// multisampled).
const SAMPLES: u32 = 2;

/// The plate seen from the iso view, `size` square: lit (Bambu's
/// `plate_<n>.png`) and unlit (`plate_no_light_<n>.png`, each slot's colour,
/// its alpha `255 - slot`), on a transparent background. `colours`: each
/// slot's filament colour.
#[must_use]
pub fn render_solids(solids: &[Solid<'_>], size: u32, colours: &[[u8; 3]]) -> (Image, Image) {
    let shown: Vec<[u8; 3]> = colours.iter().map(|&c| adjusted(c)).collect();
    let Some((lo, hi)) = plate_box(solids) else {
        let empty = Image { width: size, height: size, rgba: vec![0; (size * size) as usize * 4] };
        return (empty.clone(), empty);
    };
    let cam = Camera::iso(lo, hi, size);
    let mut r = Raster::new((size * SAMPLES) as usize, true);
    let painted: Vec<(Solid<'_>, Paint<'_>)> = solids.iter().map(|&s| (s, Paint::Shaded(&shown))).collect();
    r.draw(&painted, &cam, SAMPLES);
    (resolve(&r.colour, size, SAMPLES), resolve(&r.flat, size, SAMPLES))
}

/// [`render_solids`]' lit picture alone (the 128 px one).
#[must_use]
pub fn render_solids_lit(solids: &[Solid<'_>], size: u32, colours: &[[u8; 3]]) -> Image {
    let shown: Vec<[u8; 3]> = colours.iter().map(|&c| adjusted(c)).collect();
    let Some((lo, hi)) = plate_box(solids) else {
        return Image { width: size, height: size, rgba: vec![0; (size * size) as usize * 4] };
    };
    let cam = Camera::iso(lo, hi, size);
    let mut r = Raster::new((size * SAMPLES) as usize, false);
    let painted: Vec<(Solid<'_>, Paint<'_>)> = solids.iter().map(|&s| (s, Paint::Lit(&shown))).collect();
    r.draw(&painted, &cam, SAMPLES);
    resolve(&r.colour, size, SAMPLES)
}

/// The bed from above, lit (Bambu's `top_<n>.png`).
#[must_use]
pub fn render_solids_top(solids: &[Solid<'_>], view: TopView, colours: &[[u8; 3]]) -> Image {
    let shown: Vec<[u8; 3]> = colours.iter().map(|&c| adjusted(c)).collect();
    let mut r = Raster::new(view.size as usize, false);
    let painted: Vec<(Solid<'_>, Paint<'_>)> = solids.iter().map(|&s| (s, Paint::Lit(&shown))).collect();
    r.draw(&painted, &Camera::top(view), 1);
    resolve(&r.colour, view.size, 1)
}

/// The bed from above, each object in the colour of its `identify_id`
/// (`(id, solid)`), unlit and with no edge blending (Bambu's
/// `pick_<n>.png`, what the printer's object skipping reads).
#[must_use]
pub fn render_solids_pick(objects: &[(u32, Solid<'_>)], view: TopView) -> Image {
    let mut r = Raster::new(view.size as usize, false);
    let painted: Vec<(Solid<'_>, Paint<'_>)> = objects.iter().map(|&(id, s)| (s, Paint::Flat(nudl_bambu::png::pick_colour(id)))).collect();
    r.draw(&painted, &Camera::top(view), 1);
    resolve(&r.colour, view.size, 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_mesh_core::{IndexedTriangle, Vertex};

    /// A box `lo`..`hi`, faces outwards.
    fn cuboid(lo: [f32; 3], hi: [f32; 3]) -> IndexedMesh {
        let v: Vec<Vertex> = (0..8).map(|k| Vertex::new([[lo[0], hi[0]][k & 1], [lo[1], hi[1]][k >> 1 & 1], [lo[2], hi[2]][k >> 2 & 1]])).collect();
        let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let f: Vec<IndexedTriangle> = quads
            .iter()
            .flat_map(|q| [IndexedTriangle::from_raw_indices([q[0], q[1], q[2]]), IndexedTriangle::from_raw_indices([q[0], q[2], q[3]])])
            .collect();
        IndexedMesh::new(None, v, f)
    }

    fn colours(img: &Image) -> std::collections::BTreeMap<[u8; 4], usize> {
        let mut m = std::collections::BTreeMap::new();
        for p in img.rgba.as_chunks::<4>().0 {
            *m.entry(*p).or_insert(0) += 1;
        }
        m
    }

    /// A cube in Bambu's green: the three faces in the colours Bambu's
    /// CLI draws on the 3-plate oracle (top 160, left 109, right 94 of
    /// green 174), the unlit picture the filament's colour, the top view
    /// 155, the pick picture the id; flat colours, so a few KB.
    #[test]
    fn a_cube_looks_as_bambus() {
        let cube = cuboid([100.0, 100.0, 0.0], [120.0, 120.0, 20.0]);
        let solids = [Solid::new(&cube)];
        let green = [[0x00, 0xAE, 0x42]];
        let (lit, flat) = render_solids(&solids, 512, &green);
        let lit_c = colours(&lit);
        for face in [[0, 160, 61, 255], [0, 109, 41, 255], [0, 94, 36, 255]] {
            assert!(lit_c.get(&face).copied().unwrap_or(0) > 10_000, "{face:?} in {lit_c:?}");
        }
        let flat_c = colours(&flat);
        assert!(flat_c[&[0, 174, 66, 255]] > 50_000, "{flat_c:?}");
        // Fitted as Bambu fits it: the cube spans most of the picture.
        let drawn = lit.rgba.as_chunks::<4>().0.iter().filter(|p| p[3] > 0).count();
        assert!(drawn > 512 * 512 / 5, "{drawn}");
        let png = super::super::encode_png(&lit);
        assert!(png.len() < 4_400, "{} bytes", png.len());

        let view = TopView::new(([0.0, 0.0], [256.0, 256.0]), 512);
        let top = colours(&render_solids_top(&solids, view, &green));
        assert_eq!(top.get(&[0, 155, 59, 255]), Some(&1600), "{top:?}");
        let pick = colours(&render_solids_pick(&[(103, Solid::new(&cube))], view));
        assert_eq!(pick.get(&[103, 0, 0, 255]), Some(&1600), "{pick:?}");
        assert_eq!(pick.len(), 2);
    }

    /// A black filament is drawn dark grey, as Bambu draws it.
    #[test]
    fn black_is_drawn_grey() {
        let cube = cuboid([0.0, 0.0, 0.0], [10.0, 10.0, 10.0]);
        let img = render_solids_lit(&[Solid::new(&cube)], 64, &[[0, 0, 0]]);
        assert!(img.rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 255 && p[0] > 20), "drawn black");
    }
}
