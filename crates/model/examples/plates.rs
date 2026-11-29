//! Lists the plates nudl opens a 3MF with and the objects on each, on an A1's
//! plates (or `--bed WxD`): `cargo run -p nudl-model --example plates --
//! <file.3mf> [--bed 180x180]`.

use nudl_model::plates::{PlateLayout, load_project, read_plates};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.iter().find(|a| !a.starts_with("--") && !a.contains('x') || a.ends_with(".3mf")) else {
        eprintln!("usage: plates <file.3mf> [--bed WxD]");
        std::process::exit(2);
    };
    let bed = args
        .iter()
        .position(|a| a == "--bed")
        .and_then(|i| args.get(i + 1))
        .and_then(|b| b.split_once('x'))
        .and_then(|(w, d)| Some([w.parse().ok()?, d.parse().ok()?]))
        .unwrap_or([256.0, 256.0]);
    let layout = PlateLayout::new([0.0, 0.0], bed);
    let path = std::path::Path::new(path);
    if let Some(f) = read_plates(path) {
        println!("file: {} plates, bed {:?}", f.plates.len(), f.bed);
    }
    let t = std::time::Instant::now();
    let p = match load_project(path, &layout) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    println!("opened in {:.0} ms, objects kept in place: {}", t.elapsed().as_secs_f64() * 1000.0, p.placed);
    let count = p.plates.len();
    for (i, plate) in p.plates.iter().enumerate() {
        println!("plate {} {:?} {:?}", i + 1, plate.name, plate.settings);
        for o in &p.objects {
            let (lo, hi) = o.world_bounds();
            if layout.plate_of(count, lo, hi) == Some(i) {
                let on = layout.holds(i, lo, hi, f64::MAX);
                println!("  {} at {:.1}, {:.1}{}", o.name, o.placement.position[0], o.placement.position[1], if on { "" } else { " (off the plate)" });
            }
        }
    }
    for o in &p.objects {
        let (lo, hi) = o.world_bounds();
        if layout.plate_of(count, lo, hi).is_none() {
            println!("outside the plates: {}", o.name);
        }
    }
}
