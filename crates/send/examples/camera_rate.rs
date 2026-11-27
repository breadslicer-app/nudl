//! The LAN camera's frame rate and frame sizes, straight from the printer
//! (read-only: it logs in on port 6000 and reads frames).
//!
//! `cargo run -p nudl-send --example camera_rate -- [seconds] [printer]`

use std::time::{Duration, Instant};

use nudl_send::camera::Camera;
use nudl_send::{PrinterStore, store};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let secs: f64 = args.first().and_then(|a| a.parse().ok()).unwrap_or(20.0);
    let store = PrinterStore::load(&store::default_path()).expect("printers.json");
    let printer = store.find(args.get(1).map(String::as_str)).expect("a saved printer").clone();
    let t = Instant::now();
    let mut cam = match Camera::connect(&printer, Duration::from_secs(10)) {
        Ok(c) => c,
        Err(e) => {
            println!("cannot open the camera: {e}");
            return;
        }
    };
    println!("{}: connected in {} ms", printer.name, t.elapsed().as_millis());
    let mut times = Vec::new();
    let mut sizes = Vec::new();
    while t.elapsed().as_secs_f64() < secs {
        match cam.next_frame(Duration::from_secs(5)) {
            Ok(Some(f)) => {
                times.push(t.elapsed());
                sizes.push(f.len());
            }
            Ok(None) => println!("no frame for 5 s"),
            Err(e) => {
                println!("stream ended: {e}");
                break;
            }
        }
    }
    cam.close();
    if times.len() < 2 {
        println!("{} frames", times.len());
        return;
    }
    let gaps: Vec<f64> = times.windows(2).map(|w| (w[1] - w[0]).as_secs_f64() * 1000.0).collect();
    let span = (times[times.len() - 1] - times[0]).as_secs_f64();
    println!(
        "{} frames, first after {} ms, {:.2} fps; gaps {:.0}–{:.0} ms; {}–{} KB, {} KB on average",
        times.len(),
        times[0].as_millis(),
        (times.len() - 1) as f64 / span,
        gaps.iter().copied().fold(f64::MAX, f64::min),
        gaps.iter().copied().fold(0.0, f64::max),
        sizes.iter().min().unwrap_or(&0) / 1024,
        sizes.iter().max().unwrap_or(&0) / 1024,
        sizes.iter().sum::<usize>() / sizes.len() / 1024
    );
}
