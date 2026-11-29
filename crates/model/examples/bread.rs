//! Lists what nudl takes from a `.bread` file (Breadslicer's format): each
//! object with its size and painted supports, and the notes the app and the
//! CLI show: `cargo run -p nudl-model --example bread -- <file.bread>`.

use nudl_paint::State;

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: bread <file.bread>");
        std::process::exit(2);
    };
    let t = std::time::Instant::now();
    match nudl_model::bread::load_bread(std::path::Path::new(&path), [128.0, 128.0]) {
        Ok(l) => {
            println!("{} object(s) in {:.0} ms", l.objects.len(), t.elapsed().as_secs_f64() * 1000.0);
            for o in &l.objects {
                let s = o.size();
                let (lo, hi) = o.world_bounds();
                let p = &o.support_paint;
                let count = |state: &str| p.strings().iter().filter(|(_, s)| s == state).count();
                println!(
                    "  {:?}: {:.2} x {:.2} x {:.2} mm at x {:.1}..{:.1} y {:.1}..{:.1}, {} faces, painted: {} enforcer / {} blocker triangles{}",
                    o.name,
                    s[0],
                    s[1],
                    s[2],
                    lo[0],
                    hi[0],
                    lo[1],
                    hi[1],
                    o.mesh.faces().len(),
                    count("4"),
                    count("8"),
                    if p.has_state(State::ENFORCER) || p.has_state(State::BLOCKER) { "" } else { " (none)" }
                );
            }
            for n in &l.notes {
                println!("note: {n}");
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
