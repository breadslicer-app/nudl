//! The pairing QR code: in the terminal (half blocks, black on white with
//! ANSI colours, so it scans on dark and light themes) and as a PNG.

use std::io;
use std::path::Path;

use qrcodegen::{QrCode, QrCodeEcc};

/// Light modules around the code (the spec asks for 4; 2 is enough on a
/// screen and keeps it small in a terminal).
const QUIET: i32 = 2;

fn code(text: &str) -> io::Result<QrCode> {
    QrCode::encode_text(text, QrCodeEcc::Medium).map_err(|e| io::Error::other(format!("cannot make the QR code: {e:?}")))
}

/// The code as terminal lines, two modules per character row.
///
/// # Errors
///
/// When the text does not fit in a QR code.
pub fn terminal(text: &str) -> io::Result<String> {
    let qr = code(text)?;
    let size = qr.size();
    let dark = |x: i32, y: i32| (0..size).contains(&x) && (0..size).contains(&y) && qr.get_module(x, y);
    let mut out = String::new();
    let mut y = -QUIET;
    while y < size + QUIET {
        // Black on white, whatever the terminal's theme.
        out.push_str("\x1b[30;47m");
        for x in -QUIET..size + QUIET {
            out.push(match (dark(x, y), dark(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        out.push_str("\x1b[0m\n");
        y += 2;
    }
    Ok(out)
}

/// The code's modules, row by row (`true` = dark), and its side, without a
/// quiet zone: for an app to draw it.
///
/// # Errors
///
/// When the text does not fit in a QR code.
pub fn modules(text: &str) -> io::Result<(usize, Vec<bool>)> {
    let qr = code(text)?;
    let size = qr.size();
    let dark = (0..size).flat_map(|y| (0..size).map(move |x| (x, y))).map(|(x, y)| qr.get_module(x, y));
    Ok((usize::try_from(size).unwrap_or(0), dark.collect()))
}

/// Writes the code as a grayscale PNG, `scale` pixels per module.
///
/// # Errors
///
/// When the text does not fit or the file cannot be written.
pub fn png(text: &str, path: &Path, scale: u32) -> io::Result<()> {
    let qr = code(text)?;
    let quiet = 4;
    let modules = u32::try_from(qr.size()).unwrap_or(0) + 2 * quiet;
    let side = modules * scale;
    let mut pixels = vec![255_u8; (side * side) as usize];
    for py in 0..side {
        for px in 0..side {
            let (mx, my) = ((px / scale) as i32 - quiet as i32, (py / scale) as i32 - quiet as i32);
            if qr.get_module(mx, my) {
                pixels[(py * side + px) as usize] = 0;
            }
        }
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(io::BufWriter::new(file), side, side);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(io::Error::other)?;
    w.write_image_data(&pixels).map_err(io::Error::other)?;
    w.finish().map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_terminal_and_png_codes() {
        let text = format!("nudl://pair?v=1&id={}&s={}", "y".repeat(52), "0".repeat(32));
        let t = terminal(&text).unwrap();
        let rows = t.lines().count();
        assert!((15..60).contains(&rows), "{rows} rows");
        let path = std::env::temp_dir().join(format!("nudl-qr-{}.png", std::process::id()));
        png(&text, &path, 4).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(b"\x89PNG"));
        let (side, dark) = modules(&text).unwrap();
        assert_eq!(dark.len(), side * side);
        assert!(dark[0] && dark[side - 1], "finder patterns in the corners");
        let _ = std::fs::remove_file(&path);
    }
}
