//! Packs model files into as few A1 plates as they take, and compares with
//! Bambu's arrange (convex hulls, no turn) over plates:
//! `cargo run --profile quick-release -p nudl-model --example pack_bench --
//! [--gap MM] [--turns N] [--cell MM] [--png out.png] <model>...`.

use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::time::Instant;

use nudl_model::{ArrangeParams, OnPlate, PackSettings, PlateItem, PlatePlan, arrange_plates, load_objects, pack};

fn main() {
    let mut settings = PackSettings::default();
    let mut png = None;
    let mut files = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().expect("a value after the flag");
        match a.as_str() {
            "--gap" => settings.gap = value().parse().expect("mm"),
            "--turns" => settings.turns = value().parse().expect("count"),
            "--cell" => settings.cell = value().parse().expect("mm"),
            "--png" => png = Some(std::path::PathBuf::from(value())),
            "--prefer-y" => settings.prefer_y = true,
            "--work" => settings.work = value().parse().expect("count"),
            "--moves" => settings.squeeze_moves = value().parse().expect("count"),
            _ => files.push(std::path::PathBuf::from(a)),
        }
    }
    let t = Instant::now();
    let objects: Vec<nudl_model::Object> =
        files.iter().flat_map(|f| load_objects(f, [128.0, 128.0]).unwrap_or_else(|e| panic!("{}: {e}", f.display()))).collect();
    let worlds: Vec<nudl_model::WorldMesh> = objects.iter().map(nudl_model::Object::world_mesh).collect();
    println!("{} objects loaded in {:.0} ms", objects.len(), t.elapsed().as_secs_f64() * 1000.0);

    // Bambu's arrange over plates, as nudl's "Arrange all plates" did.
    for gap in [6.0, settings.gap] {
        let mut turned = objects.clone();
        for o in &mut turned {
            o.align_to_y_axis();
        }
        let items: Vec<PlateItem> = turned.iter().map(|o| PlateItem { footprint: o.footprint(), fixed: None }).collect();
        let t = Instant::now();
        let plan = PlatePlan { order: vec![0], new_from: 1, max_plates: 36 };
        let res = arrange_plates(
            &items,
            |i| ArrangeParams {
                bed_min: [i as f64 * 296.0, 0.0],
                bed_max: [i as f64 * 296.0 + settings.plate[0], settings.plate[1]],
                spacing: gap,
                edge: 0.0,
            },
            &plan,
            true,
        );
        let plates = res.iter().filter_map(|p| if let OnPlate::Moved { plate, .. } = p { Some(plate + 1) } else { None }).max().unwrap_or(0);
        println!("bambu arrange (hulls, along Y), gap {gap}: {plates} plates in {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
    }

    let meshes: Vec<&sc_mesh_core::IndexedMesh> = worlds.iter().map(|w| &w.mesh).collect();
    let t = Instant::now();
    let out = pack(&meshes, &settings, &AtomicBool::new(false), &AtomicUsize::new(0)).expect("not cancelled");
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    let mut per = vec![0; out.plates];
    for p in out.placed.iter().flatten() {
        per[p.plate] += 1;
    }
    println!(
        "nudl pack, gap {} turns {} cell {}: {} plates {per:?} (at least {}), {} left off, in {ms:.0} ms (footprints {:.0} ms, {} variants)",
        settings.gap,
        settings.turns,
        settings.cell,
        out.plates,
        out.at_least,
        out.placed.iter().filter(|p| p.is_none()).count(),
        out.footprints.as_secs_f64() * 1000.0,
        out.variants
    );
    if let Some(png) = png {
        draw(&worlds, &out, &settings, &png);
    }
}

/// The plates from above, 2 px a mm, side by side.
fn draw(worlds: &[nudl_model::WorldMesh], out: &nudl_model::PackOutcome, s: &PackSettings, path: &std::path::Path) {
    let k = 2.0;
    let pitch = s.plate[0] + 20.0;
    let (w, h) = (((pitch * out.plates.max(1) as f64) * k) as usize, (s.plate[1] * k) as usize + 1);
    let mut img = vec![25u8; w * h * 3];
    for p in 0..out.plates {
        for y in 0..(s.plate[1] * k) as usize {
            for x in (p as f64 * pitch * k) as usize..((p as f64 * pitch + s.plate[0]) * k) as usize {
                img[(y * w + x) * 3..(y * w + x) * 3 + 3].copy_from_slice(&[55, 55, 55]);
            }
        }
    }
    for (i, (wm, placed)) in worlds.iter().zip(&out.placed).enumerate() {
        let Some(pl) = placed else { continue };
        let colour = [(90 + i * 53 % 160) as u8, (90 + i * 97 % 160) as u8, (90 + i * 31 % 160) as u8];
        let c = [(wm.min[0] + wm.max[0]) / 2.0, (wm.min[1] + wm.max[1]) / 2.0];
        let (sn, cs) = pl.turn.sin_cos();
        let pts: Vec<[f64; 2]> = wm
            .mesh
            .vertices()
            .iter()
            .map(|v| {
                let a = v.as_array();
                let (x, y) = (f64::from(a[0]) - c[0], f64::from(a[1]) - c[1]);
                [cs * x - sn * y, sn * x + cs * y]
            })
            .collect();
        let lo = pts.iter().fold([f64::MAX; 2], |m, p| [m[0].min(p[0]), m[1].min(p[1])]);
        let hi = pts.iter().fold([f64::MIN; 2], |m, p| [m[0].max(p[0]), m[1].max(p[1])]);
        let off = [pl.centre[0] - (lo[0] + hi[0]) / 2.0 + pl.plate as f64 * pitch, pl.centre[1] - (lo[1] + hi[1]) / 2.0];
        for f in wm.mesh.faces() {
            let t: Vec<[f64; 2]> = f.vertices.iter().map(|&v| {
                let p = pts[usize::from(v)];
                [(p[0] + off[0]) * k, (p[1] + off[1]) * k]
            }).collect();
            fill(&mut img, w, h, &t, colour);
        }
    }
    let file = std::fs::File::create(path).expect("png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().expect("header").write_image_data(&img).expect("png");
}

fn fill(img: &mut [u8], w: usize, h: usize, p: &[[f64; 2]], c: [u8; 3]) {
    let x0 = p.iter().map(|q| q[0]).fold(f64::MAX, f64::min).floor().max(0.0) as usize;
    let x1 = (p.iter().map(|q| q[0]).fold(f64::MIN, f64::max).ceil() as usize).min(w - 1);
    let y0 = p.iter().map(|q| q[1]).fold(f64::MAX, f64::min).floor().max(0.0) as usize;
    let y1 = (p.iter().map(|q| q[1]).fold(f64::MIN, f64::max).ceil() as usize).min(h - 1);
    let e = |a: [f64; 2], b: [f64; 2], q: [f64; 2]| (b[0] - a[0]) * (q[1] - a[1]) - (b[1] - a[1]) * (q[0] - a[0]);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let q = [x as f64 + 0.5, y as f64 + 0.5];
            let (a, b, d) = (e(p[0], p[1], q), e(p[1], p[2], q), e(p[2], p[0], q));
            if (a >= 0.0 && b >= 0.0 && d >= 0.0) || (a <= 0.0 && b <= 0.0 && d <= 0.0) {
                let i = ((h - 1 - y) * w + x) * 3;
                img[i..i + 3].copy_from_slice(&c);
            }
        }
    }
}
