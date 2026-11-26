//! How many LAN MQTT clients the printer takes at once (read-only: each one
//! connects, asks `pushall` and listens).
//!
//! `cargo run -p nudl-send --example mqtt_clients -- [N] [seconds] [printer]`
//! opens N monitors half a second apart on the saved printer, holds them
//! all for `seconds`, and says which connected, got a status, and lasted.

use std::time::{Duration, Instant};

use nudl_send::{Monitor, PrinterStore, store};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let n: usize = args.first().and_then(|a| a.parse().ok()).unwrap_or(6);
    let hold = Duration::from_secs(args.get(1).and_then(|a| a.parse().ok()).unwrap_or(30));
    let store = PrinterStore::load(&store::default_path()).expect("printers.json");
    let printer = store.find(args.get(2).map(String::as_str)).expect("a saved printer (--printer?)").clone();
    println!("{} clients on {} ({}), held {} s", n, printer.name, printer.ip, hold.as_secs());

    let mut monitors = Vec::new();
    for i in 1..=n {
        let t = Instant::now();
        match Monitor::connect(&printer, Duration::from_secs(10)) {
            Ok(mut m) => {
                let got = m.wait(Duration::from_secs(10)).map(|s| s.is_some());
                println!("client {i}: connected in {:.1} s, status: {got:?}", t.elapsed().as_secs_f64());
                monitors.push((i, m));
            }
            Err(e) => println!("client {i}: refused: {e}"),
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let end = Instant::now() + hold;
    let mut alive = vec![true; monitors.len()];
    while Instant::now() < end {
        for (k, (i, m)) in monitors.iter_mut().enumerate() {
            if alive[k]
                && let Err(e) = m.wait(Duration::from_millis(20))
            {
                println!("client {i}: dropped: {e}");
                alive[k] = false;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let lasted = alive.iter().filter(|a| **a).count();
    println!("{lasted} of {} connected clients lasted {} s", monitors.len(), hold.as_secs());
}
