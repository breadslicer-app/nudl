//! Thumbnails of the print for the printer's screen and Bambu Studio, as
//! Bambu Studio writes them: the plate lit (`plate_<n>.png`) and in the
//! filament's flat colour (`plate_no_light_<n>.png`); the bed seen from
//! above (`top_<n>.png`) and its objects each in its own colour
//! (`pick_<n>.png`, what the printer's object skipping reads: the colour is
//! the object's `identify_id`). Drawn from the objects' meshes as Bambu
//! draws them ([`Solid`]); without meshes, from the extrusions (seen from
//! the front and above, shaded by height and feature), which is also what a
//! plain `.gcode`'s `; THUMBNAIL_BLOCK` shows.

use nudl_engine::{Role, SlicedPrint};

mod solid;
pub use solid::{Solid, render_solids, render_solids_lit, render_solids_pick, render_solids_top};

/// An RGBA image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Parses `#RRGGBB` (alpha ignored); white when it cannot.
#[must_use]
pub fn parse_color(hex: &str) -> [u8; 3] {
    let h = hex.trim_start_matches('#');
    let c = |i: usize| u8::from_str_radix(h.get(i..i + 2).unwrap_or("ff"), 16).unwrap_or(255);
    [c(0), c(2), c(4)]
}

/// Renders `print` into a `size` x `size` image, filament `color`, on a
/// transparent background.
#[must_use]
pub fn render(print: &SlicedPrint, size: u32, color: [u8; 3]) -> Image {
    render_view(print, size, color, true)
}

/// [`render`] in the filament's colour alone, unlit (Bambu's
/// `plate_no_light_<n>.png`).
#[must_use]
pub fn render_flat(print: &SlicedPrint, size: u32, color: [u8; 3]) -> Image {
    render_view(print, size, color, false)
}

/// The part's paths of `print`, as the thumbnails draw them.
fn part_paths(layer: &nudl_engine::LayerToolpaths) -> impl Iterator<Item = &nudl_engine::ExtrusionPath> {
    // Bambu's plate picture shows the part only.
    layer.paths.iter().filter(|p| !p.role.is_support() && !matches!(p.role, Role::Skirt | Role::Brim))
}

/// How a picture of the bed from above maps millimetres to pixels: the
/// printable area's longer side across the image, the bed's back at the
/// top (Bambu's `top_<n>.png` and `pick_<n>.png`).
#[derive(Clone, Copy, Debug)]
pub struct TopView {
    size: u32,
    scale: f64,
    centre: [f64; 2],
}

impl TopView {
    /// The bed's printable area `(min, max)`, mm, in a `size` image.
    #[must_use]
    pub fn new(bed: ([f64; 2], [f64; 2]), size: u32) -> Self {
        let (lo, hi) = bed;
        let span = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1.0);
        Self { size, scale: f64::from(size) / span, centre: [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0] }
    }

    fn pixel(&self, x: f64, y: f64) -> (f64, f64) {
        let half = f64::from(self.size) / 2.0;
        (half + (x - self.centre[0]) * self.scale, half - (y - self.centre[1]) * self.scale)
    }
}

/// The part's paths seen from above in the filament's colour, on a
/// transparent background (Bambu's `top_<n>.png`).
#[must_use]
pub fn render_top(print: &SlicedPrint, view: TopView, color: [u8; 3]) -> Image {
    let size = view.size;
    let mut rgba = vec![0u8; (size * size) as usize * 4];
    let px = [color[0], color[1], color[2], 255];
    let step_mm = 0.7 / view.scale;
    // From above every layer shows where nothing higher covers it: the
    // same colour throughout, so the order does not matter.
    for layer in &print.layers {
        for path in part_paths(layer) {
            let pts = &path.points;
            let count = pts.len() + usize::from(path.closed);
            for i in 1..count {
                let (a, b) = (pts[i - 1], pts[i % pts.len()]);
                let (ax, ay) = (nudl_geom::unscaled(a.x), nudl_geom::unscaled(a.y));
                let (bx, by) = (nudl_geom::unscaled(b.x), nudl_geom::unscaled(b.y));
                let steps = ((bx - ax).hypot(by - ay) / step_mm).ceil().max(1.0) as usize;
                for s in 0..=steps {
                    let t = s as f64 / steps as f64;
                    let (u, v) = view.pixel(ax + (bx - ax) * t, ay + (by - ay) * t);
                    if u < 0.0 || v < 0.0 || u >= f64::from(size) || v >= f64::from(size) {
                        continue;
                    }
                    let idx = (v as usize * size as usize + u as usize) * 4;
                    rgba[idx..idx + 4].copy_from_slice(&px);
                }
            }
        }
    }
    Image { width: size, height: size, rgba }
}

/// Each object's footprint (`(identify_id, hull)`, bed mm) filled in its
/// pick colour, the id's low 24 bits as red, green, blue (Bambu's
/// `pick_<n>.png`), on a transparent background.
#[must_use]
pub fn render_pick(objects: &[(u32, &[[f64; 2]])], view: TopView) -> Image {
    let size = view.size;
    let mut rgba = vec![0u8; (size * size) as usize * 4];
    for &(id, hull) in objects {
        if hull.len() < 3 {
            continue;
        }
        let px = [(id & 0xff) as u8, (id >> 8 & 0xff) as u8, (id >> 16 & 0xff) as u8, 255];
        let pts: Vec<(f64, f64)> = hull.iter().map(|p| view.pixel(p[0], p[1])).collect();
        let (v0, v1) = pts.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
        let rows = (v0.max(0.0).floor() as u32)..(v1.min(f64::from(size)).ceil() as u32);
        // Scanlines through pixel centres, even-odd.
        let mut xs = Vec::new();
        for row in rows {
            let y = f64::from(row) + 0.5;
            xs.clear();
            for k in 0..pts.len() {
                let (a, b) = (pts[k], pts[(k + 1) % pts.len()]);
                if (a.1 <= y) != (b.1 <= y) {
                    xs.push(a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0));
                }
            }
            xs.sort_by(f64::total_cmp);
            for span in xs.as_chunks::<2>().0 {
                let from = (span[0] - 0.5).ceil().max(0.0) as u32;
                let to = ((span[1] - 0.5).floor() + 1.0).min(f64::from(size)).max(0.0) as u32;
                for col in from..to {
                    let idx = ((row * size + col) * 4) as usize;
                    rgba[idx..idx + 4].copy_from_slice(&px);
                }
            }
        }
    }
    Image { width: size, height: size, rgba }
}

fn render_view(print: &SlicedPrint, size: u32, color: [u8; 3], lit: bool) -> Image {
    let n = (size * size) as usize;
    let mut rgba = vec![0u8; n * 4];
    let mut depth = vec![f32::NEG_INFINITY; n];
    let ((x0, y0, z0), (x1, y1, z1)) = print.bounds;
    if print.layers.is_empty() || x1.partial_cmp(&x0) != Some(std::cmp::Ordering::Greater) {
        return Image { width: size, height: size, rgba };
    }
    // View from the front (-Y) and 30° above.
    let (se, ce) = (30f64.to_radians().sin(), 30f64.to_radians().cos());
    let sy = |y: f64, z: f64| y * se + z * ce;
    let (v0, v1) = (sy(y0, z0).min(sy(y1, z0)), sy(y1, z1).max(sy(y0, z1)));
    let span = (x1 - x0).max(v1 - v0).max(1e-3);
    let margin = 0.06 * f64::from(size);
    let scale = (f64::from(size) - 2.0 * margin) / span;
    let (cx, cv) = ((x0 + x1) / 2.0, (v0 + v1) / 2.0);
    let half = f64::from(size) / 2.0;
    let zr = (z1 - z0).max(1e-3);
    let step_mm = 0.7 / scale;

    for layer in &print.layers {
        let z = layer.print_z;
        // Shaded by height in 16 steps: bands that look the same as a
        // smooth ramp at this size and compress to a fraction of it.
        let tone = 0.55 + 0.45 * ((z - z0) / zr * 16.0).floor().min(16.0) / 16.0;
        for path in part_paths(layer) {
            let shade = if lit {
                tone * match path.role {
                    Role::OuterWall => 1.0,
                    Role::TopSurface => 1.08,
                    _ => 0.85,
                }
            } else {
                1.0
            };
            let px: [u8; 3] = [0, 1, 2].map(|i| (f64::from(color[i]) * shade).clamp(0.0, 255.0) as u8);
            let pts = &path.points;
            let count = pts.len() + usize::from(path.closed);
            for i in 1..count {
                let a = pts[i - 1];
                let b = pts[i % pts.len()];
                let (ax, ay) = (nudl_geom::unscaled(a.x), nudl_geom::unscaled(a.y));
                let (bx, by) = (nudl_geom::unscaled(b.x), nudl_geom::unscaled(b.y));
                let len = (bx - ax).hypot(by - ay);
                let steps = (len / step_mm).ceil().max(1.0) as usize;
                for s in 0..=steps {
                    let t = s as f64 / steps as f64;
                    let (x, y) = (ax + (bx - ax) * t, ay + (by - ay) * t);
                    let u = half + (x - cx) * scale;
                    let v = half - (sy(y, z) - cv) * scale;
                    if u < 0.0 || v < 0.0 || u >= f64::from(size) || v >= f64::from(size) {
                        continue;
                    }
                    let idx = v as usize * size as usize + u as usize;
                    // Closer to a camera at the front and above: smaller y, bigger z.
                    let d = (z * se - y * ce) as f32;
                    if d > depth[idx] {
                        depth[idx] = d;
                        rgba[idx * 4..idx * 4 + 4].copy_from_slice(&[px[0], px[1], px[2], 255]);
                    }
                }
            }
        }
    }
    Image { width: size, height: size, rgba }
}

/// Encodes an RGBA image as PNG (`nudl_bambu::png::encode_rgba`).
#[must_use]
pub fn encode_png(img: &Image) -> Vec<u8> {
    nudl_bambu::png::encode_rgba(img.width, img.height, &img.rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_colours_are_the_ids() {
        let view = TopView::new(([0.0, 0.0], [256.0, 256.0]), 512);
        let a = [[10.0, 10.0], [30.0, 10.0], [30.0, 30.0], [10.0, 30.0]];
        let img = render_pick(&[(0x0002_0165, &a)], view);
        // (20, 20) mm is pixel (40, 472).
        let at = |x: usize, y: usize| &img.rgba[(y * 512 + x) * 4..(y * 512 + x) * 4 + 4];
        assert_eq!(at(40, 472), [0x65, 0x01, 0x02, 255]);
        assert_eq!(at(100, 100), [0, 0, 0, 0]);
        let filled = img.rgba.as_chunks::<4>().0.iter().filter(|p| p[3] == 255).count();
        assert!((1550..=1650).contains(&filled), "20 mm square at 2 px/mm: {filled}");
    }

    #[test]
    fn colors_parse() {
        assert_eq!(parse_color("#00AE42"), [0, 0xAE, 0x42]);
        assert_eq!(parse_color("nope"), [255, 255, 255]);
    }
}

/// The thumbnails as G-code comments, as Bambu Studio writes them into a
/// plain `.gcode` for printers other than its own
/// (`export_thumbnails_to_file`): one `; THUMBNAIL_BLOCK_START` block per
/// size of `thumbnail_size` (`"50x50"`, Bambu's default), the PNG in base64
/// rows of 78 characters. Klipper's, OctoPrint's and many printers' screens
/// read them.
#[must_use]
pub fn gcode_block(print: &SlicedPrint, sizes: &[(f64, f64)], color: [u8; 3]) -> String {
    let mut out = String::new();
    for &(w, h) in sizes {
        let size = w.max(h).round().clamp(16.0, 1024.0) as u32;
        let png = encode_png(&render(print, size, color));
        let b64 = base64(&png);
        out.push_str("; THUMBNAIL_BLOCK_START\n");
        out.push_str(&format!("; thumbnail begin {size}x{size} {}\n", b64.len()));
        for row in b64.as_bytes().chunks(78) {
            out.push_str("; ");
            out.push_str(std::str::from_utf8(row).unwrap_or_default());
            out.push('\n');
        }
        out.push_str("; thumbnail end\n; THUMBNAIL_BLOCK_END\n\n");
    }
    out
}

/// Standard base64 with padding.
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod block_tests {
    #[test]
    fn base64_pads() {
        assert_eq!(super::base64(b"Man"), "TWFu");
        assert_eq!(super::base64(b"Ma"), "TWE=");
        assert_eq!(super::base64(b"M"), "TQ==");
    }
}
