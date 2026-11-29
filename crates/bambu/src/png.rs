//! The package's pictures as PNG: 8-bit RGBA, written by [`encode_rgba`]
//! and read back by [`decode_rgba`] (what merging plates needs to give a
//! plate's pick picture its objects' numbers in the whole package).

use std::io::{Read as _, Write as _};

/// PNG's Paeth predictor.
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let (pa, pb, pc) = ((p - i16::from(a)).abs(), (p - i16::from(b)).abs(), (p - i16::from(c)).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&u32::try_from(data.len()).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut h = crc32fast::Hasher::new();
    h.update(kind);
    h.update(data);
    out.extend_from_slice(&h.finalize().to_be_bytes());
}

/// Encodes a `width` x `height` RGBA image as PNG: rows unfiltered (as
/// Bambu writes them; the flat colours of the plate pictures compress
/// smaller so than with any filter, and twice as fast), deflated at its
/// best. Plate pictures come out smaller than Bambu's.
#[must_use]
pub fn encode_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let stride = width as usize * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for row in rgba.chunks_exact(stride.max(1)) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::with_capacity(raw.len() / 16), flate2::Compression::best());
    let _ = z.write_all(&raw);
    let idat = z.finish().unwrap_or_default();

    let mut out = Vec::with_capacity(idat.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// An 8-bit RGBA, non-interlaced PNG (what [`encode_rgba`] and Bambu Studio
/// write) as `(width, height, pixels)`; `None` for anything else.
#[must_use]
pub fn decode_rgba(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut rest = png.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let (mut width, mut height) = (0u32, 0u32);
    let mut idat = Vec::new();
    while rest.len() >= 12 {
        let len = u32::from_be_bytes(rest[..4].try_into().ok()?) as usize;
        let kind = &rest[4..8];
        let data = rest.get(8..8 + len)?;
        match kind {
            b"IHDR" => {
                width = u32::from_be_bytes(data.get(..4)?.try_into().ok()?);
                height = u32::from_be_bytes(data.get(4..8)?.try_into().ok()?);
                // 8 bits, RGBA, deflate, adaptive filters, no interlace.
                if data.get(8..13)? != [8, 6, 0, 0, 0] {
                    return None;
                }
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        rest = rest.get(12 + len..)?;
    }
    let stride = width as usize * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    flate2::read::ZlibDecoder::new(idat.as_slice()).read_to_end(&mut raw).ok()?;
    if raw.len() < (stride + 1) * height as usize {
        return None;
    }
    let mut out = vec![0u8; stride * height as usize];
    for y in 0..height as usize {
        let line = &raw[y * (stride + 1)..(y + 1) * (stride + 1)];
        let (filter, line) = (line[0], &line[1..]);
        let (done, row) = out.split_at_mut(y * stride);
        let prev = if y > 0 { &done[(y - 1) * stride..] } else { &[][..] };
        let row = &mut row[..stride];
        for i in 0..stride {
            let a = if i >= 4 { row[i - 4] } else { 0 };
            let b = prev.get(i).copied().unwrap_or(0);
            let c = if i >= 4 { prev.get(i - 4).copied().unwrap_or(0) } else { 0 };
            row[i] = line[i].wrapping_add(match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                4 => paeth(a, b, c),
                _ => return None,
            });
        }
    }
    Some((width, height, out))
}

/// The colour a pick picture gives object `id` (Bambu's: its low 24 bits as
/// red, green, blue, opaque).
#[must_use]
pub const fn pick_colour(id: u32) -> [u8; 4] {
    [(id & 0xff) as u8, (id >> 8 & 0xff) as u8, (id >> 16 & 0xff) as u8, 255]
}

/// A pick picture with every object's number moved by `shift` (an opaque
/// pixel is an object, its colour its number; the rest is left as it is).
/// `None` when it is not a PNG [`decode_rgba`] reads.
#[must_use]
pub fn shift_pick_ids(png: &[u8], shift: i64) -> Option<Vec<u8>> {
    if shift == 0 {
        return Some(png.to_vec());
    }
    let (w, h, mut px) = decode_rgba(png)?;
    for p in px.as_chunks_mut::<4>().0 {
        if p[3] == 255 {
            let id = i64::from(u32::from_le_bytes([p[0], p[1], p[2], 0]));
            p.copy_from_slice(&pick_colour(u32::try_from(id + shift).unwrap_or(0)));
        }
    }
    Some(encode_rgba(w, h, &px))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_has_signature_and_chunks() {
        let png = encode_rgba(2, 2, &[255; 16]);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    }

    /// What the encoder writes decodes back to the image, by hand as any
    /// decoder reads it and by [`decode_rgba`]; every filter decodes.
    #[test]
    fn png_decodes_to_the_image() {
        let (w, h) = (37u32, 11u32);
        let rgba: Vec<u8> = (0..w * h * 4).map(|i| ((i * 7 + i / 13 * 31) % 251) as u8).collect();
        let png = encode_rgba(w, h, &rgba);
        // By hand, filter by filter, as any decoder reads it.
        let idat_len = u32::from_be_bytes(png[33..37].try_into().unwrap()) as usize;
        assert_eq!(&png[37..41], b"IDAT");
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&png[41..41 + idat_len]).read_to_end(&mut raw).unwrap();
        let stride = (w * 4) as usize;
        let mut out = vec![0u8; stride * h as usize];
        for y in 0..h as usize {
            let f = raw[y * (stride + 1)];
            for i in 0..stride {
                let x = raw[y * (stride + 1) + 1 + i];
                let a = if i >= 4 { out[y * stride + i - 4] } else { 0 };
                let b = if y > 0 { out[(y - 1) * stride + i] } else { 0 };
                let c = if y > 0 && i >= 4 { out[(y - 1) * stride + i - 4] } else { 0 };
                out[y * stride + i] = match f {
                    0 => x,
                    1 => x.wrapping_add(a),
                    2 => x.wrapping_add(b),
                    3 => x.wrapping_add(((u16::from(a) + u16::from(b)) / 2) as u8),
                    4 => x.wrapping_add(paeth(a, b, c)),
                    _ => panic!("filter {f}"),
                };
            }
        }
        assert_eq!(out, rgba);
        assert_eq!(decode_rgba(&png), Some((w, h, rgba)));
    }

    /// Rows written with each of PNG's five filters decode back.
    #[test]
    fn every_filter_decodes() {
        let (w, h) = (9u32, 10u32);
        let stride = (w * 4) as usize;
        let rgba: Vec<u8> = (0..w * h * 4).map(|i| ((i * 13 + i / 7 * 5) % 253) as u8).collect();
        let mut raw = Vec::new();
        for y in 0..h as usize {
            let f = (y % 5) as u8;
            raw.push(f);
            for i in 0..stride {
                let x = rgba[y * stride + i];
                let a = if i >= 4 { rgba[y * stride + i - 4] } else { 0 };
                let b = if y > 0 { rgba[(y - 1) * stride + i] } else { 0 };
                let c = if y > 0 && i >= 4 { rgba[(y - 1) * stride + i - 4] } else { 0 };
                raw.push(x.wrapping_sub(match f {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                    _ => paeth(a, b, c),
                }));
            }
        }
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&raw).unwrap();
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = [w.to_be_bytes(), h.to_be_bytes()].concat();
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(&mut png, b"IHDR", &ihdr);
        chunk(&mut png, b"IDAT", &z.finish().unwrap());
        chunk(&mut png, b"IEND", &[]);
        assert_eq!(decode_rgba(&png), Some((w, h, rgba)));
    }

    #[test]
    fn pick_ids_shift() {
        let mut px = vec![0u8; 4 * 4 * 4];
        px[..4].copy_from_slice(&pick_colour(101));
        px[20..24].copy_from_slice(&pick_colour(102));
        // Not opaque: an edge, left alone.
        px[40..44].copy_from_slice(&[101, 0, 0, 128]);
        let png = shift_pick_ids(&encode_rgba(4, 4, &px), 2 + 0xff).unwrap();
        let (_, _, out) = decode_rgba(&png).unwrap();
        assert_eq!(out[..4], pick_colour(101 + 257));
        assert_eq!(out[20..24], pick_colour(102 + 257));
        assert_eq!(out[40..44], [101, 0, 0, 128]);
        assert_eq!(out[4..8], [0; 4]);
    }
}
