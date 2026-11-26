//! `nudl bridge`: the daemon that keeps the printers connected
//! (`nudl-bridge`), and `nudl remote`: a client of it, through its API.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use nudl_bridge::protocol::{Confirmation, Event, Link, PrintOptions, PrintStage, PrinterInfo, PrinterState};
use nudl_bridge::{ClientError, LocalClient, RunOptions, autostart};

pub(crate) const USAGE: &str = "\
THE BRIDGE (one connection per printer, for every client):
  nudl bridge [--port N]       Run the daemon in this console (Ctrl+C stops it)
  nudl bridge install          Start it at every Windows login (and now)
  nudl bridge uninstall        Stop starting it at login, and stop it
  nudl bridge stop | status
  nudl remote status [--printer NAME]
  nudl remote watch [--printer NAME]
  nudl remote send <file.gcode.3mf> [--printer NAME] [--timelapse] [--flow-cali]
                   [--no-leveling] [--no-vibration-cali] [--force]
  nudl remote pause | resume | stop [--printer NAME]
  The daemon reads the saved printers (nudl printers add ...) and keeps the
  access codes to itself; clients talk to it on 127.0.0.1 only. Its log is
  %APPDATA%\\nudl\\bridge.log.
";

const CLIENT: &str = "nudl-cli";

pub(crate) fn bridge_cmd(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        None | Some("run" | "--port") => {
            let port = match flag_value(args, "--port") {
                Some(p) => p.parse().context("--port")?,
                None => nudl_bridge::DEFAULT_PORT,
            };
            outln!("nudl bridge on 127.0.0.1:{port}; log in {}", nudl_bridge::default_log_path().display());
            nudl_bridge::run(RunOptions {
                port,
                ..RunOptions::default()
            })?;
            Ok(())
        }
        Some("install") => install(),
        Some("uninstall") => {
            autostart::uninstall()?;
            outln!("It no longer starts at login.");
            stop_running()
        }
        Some("stop") => stop_running(),
        Some("status") => {
            match autostart::installed()? {
                Some(cmd) => outln!("Starts at login: {cmd}"),
                None => outln!("Does not start at login (nudl bridge install)."),
            }
            match LocalClient::connect_local(CLIENT) {
                Ok(mut c) => {
                    let printers = c.printers()?;
                    outln!("Running, {} printer(s).", printers.len());
                    for p in &printers {
                        outln!("  {}", line(p));
                    }
                }
                Err(ClientError::NotRunning) => outln!("Not running."),
                Err(e) => return Err(e.into()),
            }
            outln!("Log: {}", nudl_bridge::default_log_path().display());
            Ok(())
        }
        _ => {
            out!("{USAGE}");
            Ok(())
        }
    }
}

/// `nudl-bridge.exe`, beside this executable: the daemon without a console
/// window, what runs at login.
fn daemon_exe() -> Result<PathBuf> {
    let me = std::env::current_exe()?;
    let exe = me.with_file_name(if cfg!(windows) { "nudl-bridge.exe" } else { "nudl-bridge" });
    if !exe.exists() {
        bail!(
            "{} is missing: build it with `cargo build --profile quick-release -p nudl-cli`",
            exe.display()
        );
    }
    Ok(exe)
}

fn install() -> Result<()> {
    let exe = daemon_exe()?;
    autostart::install(&exe)?;
    outln!("Starts at every login: {}", exe.display());
    if LocalClient::connect_local(CLIENT).is_ok() {
        outln!("Already running.");
        return Ok(());
    }
    std::process::Command::new(&exe)
        .spawn()
        .with_context(|| format!("cannot start {}", exe.display()))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if LocalClient::connect_local(CLIENT).is_ok() {
            outln!("Started.");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("started it, but it does not answer: see {}", nudl_bridge::default_log_path().display())
}

fn stop_running() -> Result<()> {
    match LocalClient::connect_local(CLIENT) {
        Ok(mut c) => {
            c.shutdown()?;
            outln!("Stopped.");
            Ok(())
        }
        Err(ClientError::NotRunning) => {
            outln!("Not running.");
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn remote_cmd(args: &[String]) -> Result<()> {
    let Some(cmd) = args.first().map(String::as_str) else {
        out!("{USAGE}");
        return Ok(());
    };
    let rest = &args[1..];
    let mut c = LocalClient::connect_local(CLIENT)?;
    match cmd {
        "status" => {
            let printers = c.printers()?;
            if printers.is_empty() {
                outln!("The bridge has no printers: save one with `nudl printers add`.");
            }
            for p in printers.iter().filter(|p| wanted(p, flag_value(rest, "--printer"))) {
                outln!("{}", line(p));
            }
            Ok(())
        }
        "watch" => {
            let only = match flag_value(rest, "--printer") {
                Some(key) => vec![pick(&mut c, Some(key))?.id],
                None => Vec::new(),
            };
            c.subscribe(&only)?;
            let mut last = std::collections::HashMap::new();
            loop {
                if let Some(Event::State { printer }) = c.next_event(Duration::from_secs(3600))? {
                    let l = line(&printer);
                    if last.get(&printer.id) != Some(&l) {
                        outln!("{l}");
                        last.insert(printer.id.clone(), l);
                    }
                }
            }
        }
        "pause" | "resume" | "stop" => {
            let p = pick(&mut c, flag_value(rest, "--printer"))?;
            match cmd {
                "pause" => c.pause(&p.id)?,
                "resume" => c.resume(&p.id)?,
                _ => c.stop(&p.id)?,
            }
            outln!("{}: {cmd} sent.", p.name);
            Ok(())
        }
        "send" => send(&mut c, rest),
        other => bail!("unknown command {other:?}\n\n{USAGE}"),
    }
}

fn send(c: &mut LocalClient, args: &[String]) -> Result<()> {
    let pos = positional(args, &["--printer"]);
    let [file] = pos.as_slice() else {
        bail!("usage: nudl remote send <file.gcode.3mf> [--printer NAME] [options]");
    };
    let has = |f: &str| args.iter().any(|a| a == f);
    let bytes = std::fs::read(file.as_str()).with_context(|| format!("cannot read {file}"))?;
    let p = pick(c, flag_value(args, "--printer"))?;
    let options = PrintOptions {
        timelapse: has("--timelapse"),
        bed_leveling: !has("--no-leveling"),
        flow_calibration: has("--flow-cali"),
        vibration_calibration: !has("--no-vibration-cali"),
        task_name: None,
    };
    let name = Path::new(file.as_str())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("nudl.gcode.3mf");
    outln!("Sending to {} through the bridge...", p.name);
    let t = Instant::now();
    let mut shown = (PrintStage::Unknown, u64::MAX);
    let result = c.print(&p.id, name, &bytes, &options, has("--force"), |stage, done, total| {
        let pct = (done * 100).checked_div(total).unwrap_or(0);
        if (stage, pct) == shown {
            return;
        }
        shown = (stage, pct);
        match stage {
            PrintStage::Receiving | PrintStage::Uploading => {
                eprint!("\r  {} {pct:3}%", if stage == PrintStage::Receiving { "to the bridge" } else { "upload" });
                if done == total {
                    eprintln!();
                }
            }
            PrintStage::Checking => eprintln!("  checking..."),
            PrintStage::Starting => eprintln!("  starting..."),
            PrintStage::Unknown => {}
        }
    });
    let printed = match result {
        Ok(p) => p,
        Err(ClientError::Refused(f)) => {
            if let Some(check) = &f.check {
                out!("{}", check.text);
            }
            bail!("not sent: {}", f.message);
        }
        Err(e) => return Err(e.into()),
    };
    if printed.forced {
        out!("{}", printed.check.text);
        eprintln!("warning: sent a file that fails the check (--force)");
    }
    outln!(
        "  uploaded {} (plate {}, {}) in {:.1} s",
        printed.file,
        printed.plate,
        printed.bed_type,
        printed.upload_ms as f64 / 1000.0
    );
    let secs = t.elapsed().as_secs_f64();
    match printed.confirmation {
        Confirmation::Started { state } => outln!("Printing: the printer reports {state}. ({secs:.1} s)"),
        Confirmation::Accepted => outln!("The printer accepted the job. ({secs:.1} s)"),
        Confirmation::Unconfirmed | Confirmation::Unknown => outln!(
            "The job was sent but the printer did not confirm it: look at its screen (is Developer Mode on?)."
        ),
    }
    Ok(())
}

fn wanted(p: &PrinterInfo, key: Option<&str>) -> bool {
    key.is_none_or(|k| p.id == k || p.name.eq_ignore_ascii_case(k))
}

fn pick(c: &mut LocalClient, key: Option<&str>) -> Result<PrinterInfo> {
    let printers = c.printers()?;
    let mut matching: Vec<PrinterInfo> = printers.into_iter().filter(|p| wanted(p, key)).collect();
    match (matching.len(), key) {
        (1, _) => Ok(matching.remove(0)),
        (0, Some(k)) => bail!("the bridge has no printer {k:?}"),
        (0, None) => bail!("the bridge has no printers: save one with `nudl printers add`"),
        _ => bail!("several printers: choose one with --printer NAME"),
    }
}

/// One line: the printer, its connection and what it does.
fn line(p: &PrinterInfo) -> String {
    let link = match &p.link {
        Link::Online => String::new(),
        Link::Connecting => " (connecting)".to_owned(),
        Link::Offline { error, retry_in_ms } => {
            format!(" (offline: {error}; retrying in {:.0} s)", *retry_in_ms as f64 / 1000.0)
        }
        Link::Unknown => " (?)".to_owned(),
    };
    match &p.state {
        Some(s) => format!("{}{link}: {}", p.name, describe(s)),
        None => format!("{}{link}", p.name),
    }
}

fn describe(s: &PrinterState) -> String {
    let mut out = if s.gcode_state.is_empty() { "?".to_owned() } else { s.gcode_state.clone() };
    if let Some(stage) = &s.stage_name {
        out.push_str(&format!(" ({stage})"));
    }
    if s.is_active() {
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
    if let Some(code) = &s.print_error {
        out.push_str(&format!("  error {code}"));
    }
    for h in &s.hms {
        out.push_str(&format!("  HMS {h}"));
    }
    out
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str)
}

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
