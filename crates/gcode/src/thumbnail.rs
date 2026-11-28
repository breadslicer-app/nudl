//! Thumbnails of the print for the printer's screen and Bambu Studio: the
//! extrusions seen from the front and above, shaded by height and feature.

use std::io::Write as _;

use nudl_engine::{Role, SlicedPrint};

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
        let tone = 0.55 + 0.45 * ((z - z0) / zr);
        // Bambu's plate picture shows the part only.
        for path in layer.paths.iter().filter(|p| !p.role.is_support() && !matches!(p.role, Role::Skirt | Role::Brim)) {
            let shade = tone
                * match path.role {
                    Role::OuterWall => 1.0,
                    Role::TopSurface => 1.08,
                    _ => 0.85,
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

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut h = crc32fast::Hasher::new();
    h.update(kind);
    h.update(data);
    out.extend_from_slice(&h.finalize().to_be_bytes());
}

/// Encodes an RGBA image as PNG.
#[must_use]
pub fn encode_png(img: &Image) -> Vec<u8> {
    let mut raw = Vec::with_capacity((img.width as usize * 4 + 1) * img.height as usize);
    for row in img.rgba.chunks_exact(img.width as usize * 4) {
        raw.push(0); // filter: none
        raw.extend_from_slice(row);
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    let _ = z.write_all(&raw);
    let idat = z.finish().unwrap_or_default();

    let mut out = Vec::with_capacity(idat.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&img.width.to_be_bytes());
    ihdr.extend_from_slice(&img.height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_has_signature_and_chunks() {
        let img = Image {
            width: 2,
            height: 2,
            rgba: vec![255; 16],
        };
        let png = encode_png(&img);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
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
