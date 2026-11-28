//! Estimates the print time of a G-code file (or the G-code inside a
//! `.gcode.3mf`) with nudl's planner and the bundled A1 limits.
//!
//! `cargo run -p nudl-gcode --example estimate -- file.gcode [project_settings.config]`

use std::io::Read;

fn main() {
    let path = std::env::args().nth(1).expect("usage: estimate <file.gcode|file.gcode.3mf>");
    let mut text = String::new();
    if path.ends_with(".3mf") {
        let f = std::fs::File::open(&path).expect("open");
        let mut z = zip::ZipArchive::new(f).expect("zip");
        z.by_name("Metadata/plate_1.gcode").expect("plate_1.gcode").read_to_string(&mut text).expect("read");
    } else {
        text = std::fs::read_to_string(&path).expect("read");
    }
    // Machine limits: a Bambu project_settings.config when given, else the bundled A1.
    let raw = match std::env::args().nth(2) {
        Some(cfg) => nudl_profile::RawConfig::read(std::path::Path::new(&cfg)).expect("config"),
        None => nudl_profile::bundled::a1_standard_pla().expect("profile").merged(),
    };
    let t0 = std::time::Instant::now();
    let total = nudl_gcode::estimate_gcode_time(&text, &raw);
    // The custom start block alone, when the markers are there.
    let start = text
        .find("; FEATURE: Custom")
        .zip(text.find("; MACHINE_START_GCODE_END"))
        .map_or(0.0, |(a, b)| nudl_gcode::estimate_gcode_time(&text[a..b], &raw));
    let end = text
        .find("; MACHINE_END_GCODE_START")
        .map_or(0.0, |a| nudl_gcode::estimate_gcode_time(&text[a..], &raw));
    if std::env::var_os("ESTIMATE_PROGRESS").is_some() {
        // Debug: our time at each of the file's own `M73 P` progress marks.
        let mut last = -1i64;
        let mut at = 0usize;
        for line in text.split_inclusive('\n') {
            if let Some(p) = line.strip_prefix("M73 P").and_then(|r| r.split_whitespace().next()?.parse::<i64>().ok())
                && p != last
            {
                last = p;
                println!("{p} {:.0}", nudl_gcode::estimate_gcode_time(&text[..at], &raw));
            }
            at += line.len();
        }
    }
    println!(
        "{path}: {total:.4} s total ({:.1} min), start block {start:.0} s, end block {end:.0} s  [{:.1?}]",
        total / 60.0,
        t0.elapsed()
    );
}
