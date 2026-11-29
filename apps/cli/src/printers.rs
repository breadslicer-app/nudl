//! `nudl printers`, `nudl send`, `nudl status`: printing over the LAN
//! (`nudl-send`).

use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use nudl_send::store::default_path;
use nudl_send::{Confirmation, GcodeState, JobOptions, Monitor, Printer, PrinterStore, Status};

pub(crate) const USAGE: &str = "\
PRINTING OVER THE LAN:
  nudl printers discover [--seconds N]   Printers announcing themselves on the LAN
  nudl printers add <ip> <serial> <access code> [--name NAME]
  nudl printers list
  nudl printers remove <name|serial|ip>
  nudl send <file.gcode.3mf> [--printer NAME] [--timelapse] [--flow-cali] [--no-leveling]
            [--no-vibration-cali] [--dir FOLDER] [--plate N] [--force]
      Checks the file (refuses one that fails `nudl check` unless --force),
      uploads it to the printer's SD card and starts it.
  nudl send <file.gcode.3mf> --connect
      Checks the file and opens it in Bambu Connect (Bambu's own sender, for a
      printer that is not in Developer Mode): pick the printer, press Print.
  nudl status [--printer NAME] [--watch]
  The A1 shows its IP and access code in Settings > WLAN, the serial in
  Settings > Device. Third-party printing needs LAN Only mode with Developer
  Mode on (A1 firmware 01.05 or later). Printers are saved in
  %APPDATA%\\nudl\\printers.json (the access code too, as Bambu Studio does).
";

pub(crate) fn printers_cmd(args: &[String]) -> Result<()> {
    let path = default_path();
    match args.first().map(String::as_str) {
        Some("discover") => {
            let secs: u64 = flag_value(args, "--seconds").map_or(Ok(6), |s| s.parse()).context("--seconds")?;
            outln!("Listening for printers for {secs} s...");
            let found = nudl_send::discover(Duration::from_secs(secs))?;
            if found.is_empty() {
                outln!("None found. Is the printer on the same network, and UDP 2021 open in the firewall?");
            }
            for f in &found {
                outln!(
                    "  {}  {}  ip {}  serial {}  ({} mode, firmware {})",
                    f.name,
                    f.model_name(),
                    f.ip,
                    f.serial,
                    if f.connect.is_empty() { "?" } else { &f.connect },
                    if f.firmware.is_empty() { "?" } else { &f.firmware }
                );
            }
            if let Some(f) = found.first() {
                outln!("\nSave one with: nudl printers add {} {} <access code> --name \"{}\"", f.ip, f.serial, f.name);
            }
            Ok(())
        }
        Some("add") => {
            let pos: Vec<&String> = positional(&args[1..], &["--name"]);
            let [ip, serial, code] = pos.as_slice() else {
                bail!("usage: nudl printers add <ip> <serial> <access code> [--name NAME]");
            };
            if code.len() != 8 {
                eprintln!("warning: Bambu access codes have 8 characters");
            }
            let name = flag_value(args, "--name").unwrap_or(serial.as_str());
            let mut store = PrinterStore::load(&path)?;
            store.upsert(Printer::new(name, ip, serial, code));
            store.save(&path)?;
            outln!("Saved {name} ({ip}) in {}", path.display());
            Ok(())
        }
        Some("list") => {
            let store = PrinterStore::load(&path)?;
            if store.printers.is_empty() {
                outln!("No printers saved. Find one with `nudl printers discover`.");
            }
            for p in &store.printers {
                outln!(
                    "  {}  ip {}  serial {}{}{}",
                    p.name,
                    p.ip,
                    p.serial,
                    if p.model.is_empty() { String::new() } else { format!("  {}", nudl_send::model_name(&p.model)) },
                    if p.pins.ftps.is_some() || p.pins.mqtt.is_some() { "  (certificate pinned)" } else { "" }
                );
            }
            Ok(())
        }
        Some("remove") => {
            let Some(key) = args.get(1) else {
                bail!("usage: nudl printers remove <name|serial|ip>");
            };
            let mut store = PrinterStore::load(&path)?;
            if !store.remove(key) {
                bail!("no saved printer {key:?}");
            }
            store.save(&path)?;
            outln!("Removed {key}");
            Ok(())
        }
        _ => {
            out!("{USAGE}");
            Ok(())
        }
    }
}

pub(crate) fn send_cmd(args: &[String]) -> Result<()> {
    let pos = positional(args, &["--printer", "--dir", "--plate"]);
    let [file] = pos.as_slice() else {
        bail!("usage: nudl send <file.gcode.3mf> [--printer NAME] [options]\n\n{USAGE}");
    };
    let has = |f: &str| args.iter().any(|a| a == f);

    let bytes = std::fs::read(file.as_str()).with_context(|| format!("cannot read {file}"))?;
    let report = nudl_check::check_bytes(&bytes).with_context(|| format!("cannot check {file}"))?;
    out!("{}", nudl_check::compare::render_check(file, &report));
    if !report.passes() {
        if has("--force") {
            eprintln!("warning: sending a file that fails the check (--force)");
        } else {
            bail!("not sent: the file fails the check (use --force to send it anyway)");
        }
    }
    if has("--connect") {
        return send_with_connect(Path::new(file.as_str()));
    }

    let path = default_path();
    let mut store = PrinterStore::load(&path)?;
    let printer = pick(&store, flag_value(args, "--printer"))?.clone();

    let opts = JobOptions {
        timelapse: has("--timelapse"),
        bed_leveling: !has("--no-leveling"),
        flow_calibration: has("--flow-cali"),
        vibration_calibration: !has("--no-vibration-cali"),
        remote_dir: flag_value(args, "--dir").unwrap_or("").to_owned(),
        plate: flag_value(args, "--plate").map(|p| p.parse::<u32>().context("--plate takes a plate number, 1 or more")).transpose()?,
        ..JobOptions::default()
    };
    let name = Path::new(file.as_str())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("nudl.gcode.3mf");
    outln!("Sending to {} ({})...", printer.name, printer.ip);
    let t = Instant::now();
    let mut last = 0;
    let sent = nudl_send::send(&printer, &bytes, name, &opts, |sent, total| {
        let pct = (sent * 100).checked_div(total).unwrap_or(100);
        if pct != last || sent == 0 {
            last = pct;
            let mut err = std::io::stderr().lock();
            let _ = write!(err, "\r  upload {pct:3}%");
            if sent == total {
                let _ = writeln!(err);
            }
        }
    })?;
    if store.update_pins(&printer.serial, &sent.pins) {
        store.save(&path)?;
    }
    outln!(
        "  uploaded {} (plate {}, {}) in {:.1} s",
        sent.file,
        sent.plate,
        sent.bed_type,
        sent.upload_time.as_secs_f64()
    );
    match sent.confirmation {
        Confirmation::Started(state) => outln!("Printing: the printer reports {state:?}. ({:.1} s)", t.elapsed().as_secs_f64()),
        Confirmation::Accepted => outln!("The printer accepted the job. ({:.1} s)", t.elapsed().as_secs_f64()),
        Confirmation::Unconfirmed => outln!(
            "The job was sent but the printer did not confirm it: look at its screen \
             (is Developer Mode on?)."
        ),
    }
    Ok(())
}

/// `nudl send --connect`: opens the file in Bambu Connect.
fn send_with_connect(file: &Path) -> Result<()> {
    use nudl_send::connect;
    if !connect::is_installed() {
        bail!("Bambu Connect is not installed: download it from {}", connect::DOWNLOAD_URL);
    }
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .map_or("nudl", |n| n.trim_end_matches(".3mf").trim_end_matches(".gcode"));
    connect::open(file, name)?;
    outln!("Opened in Bambu Connect: pick the printer and press Print there.");
    Ok(())
}

pub(crate) fn status_cmd(args: &[String]) -> Result<()> {
    let path = default_path();
    let mut store = PrinterStore::load(&path)?;
    let printer = pick(&store, flag_value(args, "--printer"))?.clone();
    if !args.iter().any(|a| a == "--watch") {
        let s = nudl_send::status(&printer, Duration::from_secs(10))?;
        outln!("{}: {}", printer.name, describe(&s));
        return Ok(());
    }
    let mut m = Monitor::connect(&printer, Duration::from_secs(10))?;
    if store.update_pins(&printer.serial, m.pins()) {
        store.save(&path)?;
    }
    loop {
        if let Some(s) = m.wait(Duration::from_secs(60))? {
            outln!("{}", describe(s));
            if matches!(s.state, GcodeState::Finish | GcodeState::Failed) {
                return Ok(());
            }
        }
    }
}

/// One line: state, progress, temperatures, errors.
fn describe(s: &Status) -> String {
    let mut out = format!("{:?}", s.state);
    if let Some(stage) = s.stage.filter(|&st| st != 255 && st != -1) {
        out.push_str(&format!(" ({})", nudl_send::stage_name(stage)));
    }
    if s.state.is_active() {
        if let Some(p) = s.percent {
            out.push_str(&format!("  {p}%"));
        }
        if let (Some(l), Some(t)) = (s.layer, s.total_layers) {
            out.push_str(&format!("  layer {l}/{t}"));
        }
        if let Some(m) = s.remaining_minutes {
            out.push_str(&format!("  {}h{:02}m left", m / 60, m % 60));
        }
    }
    if let (Some(n), Some(b)) = (s.nozzle_temp, s.bed_temp) {
        out.push_str(&format!(
            "  nozzle {n:.0}/{:.0} °C  bed {b:.0}/{:.0} °C",
            s.nozzle_target.unwrap_or(0.0),
            s.bed_target.unwrap_or(0.0)
        ));
    }
    if let Some(task) = &s.task_name {
        out.push_str(&format!("  [{task}]"));
    }
    if let Some(code) = s.print_error_code() {
        out.push_str(&format!("  error {code}"));
    }
    for h in &s.hms {
        out.push_str(&format!("  HMS {}", h.wiki_code()));
    }
    out
}

fn pick<'a>(store: &'a PrinterStore, key: Option<&str>) -> Result<&'a Printer> {
    match store.find(key) {
        Some(p) => Ok(p),
        None if store.printers.is_empty() => {
            bail!("no printers saved: find yours with `nudl printers discover`, then `nudl printers add`")
        }
        None if key.is_none() => bail!("several printers saved: choose one with --printer NAME"),
        None => bail!("no saved printer {:?} (see `nudl printers list`)", key.unwrap_or_default()),
    }
}

/// The value after `flag`.
fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str)
}

/// The arguments that are not flags nor the values of `valued` flags.
fn positional<'a>(args: &'a [String], valued: &[&str]) -> Vec<&'a String> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
        } else if valued.contains(&a.as_str()) {
            skip = true;
        } else if !a.starts_with("--") {
            out.push(a);
        }
    }
    out
}
