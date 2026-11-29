//! `nudl bridge`: the daemon that keeps the printers connected
//! (`nudl-bridge`), and `nudl remote`: a client of it, through its API, on
//! this PC or over iroh like the phone.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use nudl_bridge::peers::Peers;
use nudl_bridge::protocol::{
    Axis, Confirmation, ControlCommand, Event, Fan, FilesOp, Link, PrintOptions, PrintStage, PrinterInfo,
    PrinterState, SessionKind,
};
use nudl_bridge::remote::{self, DeviceKey, PairedDaemon, Ticket};
use nudl_bridge::{Client, ClientError, LocalClient, ReadTimeout, RemoteOptions, RunOptions, Settings, autostart};
use serde::{Deserialize, Serialize};

pub(crate) const USAGE: &str = "\
THE BRIDGE (one connection per printer, for every client):
  nudl bridge [--port N] [--relay URL|none] [--no-remote] [--start-separately] [--no-tray]
                               Run the daemon in this console (Ctrl+C stops it),
                               with its icon in the tray (as at login) unless --no-tray
  nudl bridge install          Start it at every Windows login (and now)
  nudl bridge uninstall        Stop starting it at login, and stop it
  nudl bridge stop | status
  nudl bridge pair [--png FILE] [--no-wait]
                               Show a QR code a phone scans to pair (once, 10 min)
  nudl bridge devices          The paired devices
  nudl bridge revoke <name|key>
  nudl bridge relay [URL|default|none]   The relay phones reach it through
  nudl bridge remote on|off    Remote access (iroh) at all

CLIENTS (on this PC; --via iroh: over iroh, as the phone):
  nudl remote [--via iroh] status | watch [--printer NAME]
  nudl remote [--via iroh] send <file.gcode.3mf> [--printer NAME] [--timelapse]
                   [--flow-cali] [--no-leveling] [--no-vibration-cali] [--force]
  nudl remote [--via iroh] pause | resume | stop [--printer NAME]
  nudl remote [--via iroh] control <what> [--printer NAME]
      speed 1-4 | light on|off | fan part|aux|chamber <0-100> | nozzle <C> | bed <C>
      home | move x|y|z|e <mm> [--speed MM/MIN] | load [--ams N --slot N] [--temp C]
      unload [--ams N] | gcode \"<lines>\"
  nudl remote [--via iroh] files [DIR] | download <path> [-o FILE] | delete <path>
                   | reprint <path> [--printer NAME]
  nudl remote [--via iroh] camera [--seconds N] [--fps F] [--save DIR] [--printer NAME]
  nudl remote pair --local | <nudl://pair?...> [--name NAME]   Pair this PC as a device
  nudl remote unpair
  The daemon reads the saved printers (nudl printers add ...) and keeps the
  access codes to itself; local clients talk to it on 127.0.0.1 only, phones
  through iroh after pairing. Its log is %APPDATA%\\nudl\\bridge.log.
";

const CLIENT: &str = "nudl-cli";

pub(crate) fn bridge_cmd(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        None | Some("run") => run(args),
        Some(a) if a.starts_with("--") => run(args),
        Some("install") => install(),
        Some("uninstall") => {
            autostart::uninstall()?;
            outln!("It no longer starts at login.");
            stop_running()
        }
        Some("stop") => stop_running(),
        Some("status") => status(),
        Some("pair") => pair(&args[1..]),
        Some("devices") => devices(),
        Some("revoke") => revoke(&args[1..]),
        Some("relay") => relay(&args[1..]),
        Some("remote") => remote_switch(&args[1..]),
        _ => {
            out!("{USAGE}");
            Ok(())
        }
    }
}

fn run(args: &[String]) -> Result<()> {
    let port = match flag_value(args, "--port") {
        Some(p) => p.parse().context("--port")?,
        None => nudl_bridge::DEFAULT_PORT,
    };
    let mut opts = RunOptions {
        port,
        ..RunOptions::default()
    };
    apply_flags(&mut opts, args);
    let log = std::sync::Arc::new(nudl_bridge::log::Log::new(Some(nudl_bridge::default_log_path()), true));
    opts.log_handle = Some(std::sync::Arc::clone(&log));
    outln!("nudl bridge on 127.0.0.1:{port}; log in {}", nudl_bridge::default_log_path().display());
    let tray = if args.iter().any(|a| a == "--no-tray") { None } else { nudl_tray::start(log) };
    let result = nudl_bridge::run(opts);
    if let Some(t) = tray {
        t.stop();
    }
    result?;
    Ok(())
}

/// `--no-remote`, `--relay URL|none`, `--start-separately` (as
/// `nudl-bridge.exe`; the caller reads `--no-tray`).
pub(crate) fn apply_flags(opts: &mut RunOptions, args: &[String]) {
    let mut settings = Settings::load_default();
    if let Some(r) = flag_value(args, "--relay") {
        settings.relay = Some(r.to_owned());
    }
    opts.remote = if args.iter().any(|a| a == "--no-remote") || settings.remote == Some(false) {
        None
    } else {
        Some(RemoteOptions::from_settings(&settings))
    };
    if args.iter().any(|a| a == "--start-separately") {
        opts.config.start_on_link = false;
    }
}

fn status() -> Result<()> {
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
            match c.remote_status() {
                Ok(r) if r.enabled => {
                    outln!("Remote access: id {}", r.endpoint_id);
                    match &r.relay {
                        Some(relay) => outln!(
                            "  relay {relay} ({})",
                            if r.relay_connected { "connected: reachable from outside" } else { "not connected" }
                        ),
                        None => outln!("  no relay: only direct connections"),
                    }
                    if r.connected.is_empty() {
                        outln!("  no device connected");
                    } else {
                        outln!("  connected: {}", r.connected.join(", "));
                    }
                }
                Ok(r) => outln!("Remote access: off{}", r.error.map(|e| format!(" ({e})")).unwrap_or_default()),
                Err(e) => outln!("Remote access: ? ({e})"),
            }
            // An older daemon does not know `sessions`.
            if let Ok(sessions) = c.sessions() {
                outln!("Connected now:");
                for s in sessions.iter().filter(|s| s.client != CLIENT) {
                    match s.kind {
                        SessionKind::Local => outln!("  {} (this PC), {} s", s.client, s.connected_s),
                        _ => outln!(
                            "  {} ({}), {}{}, {} s",
                            s.device.as_deref().unwrap_or("?"),
                            s.client,
                            if s.relayed == Some(true) { "through the relay" } else { "direct" },
                            s.rtt_ms.map(|ms| format!(", rtt {ms} ms")).unwrap_or_default(),
                            s.connected_s
                        ),
                    }
                }
            }
        }
        Err(ClientError::NotRunning) => outln!("Not running."),
        Err(e) => return Err(e.into()),
    }
    outln!("Log: {}", nudl_bridge::default_log_path().display());
    Ok(())
}

fn pair(args: &[String]) -> Result<()> {
    let mut c = LocalClient::connect_local(CLIENT)?;
    let (ticket, ttl) = c.pairing()?;
    let png = flag_value(args, "--png")
        .map(PathBuf::from)
        .unwrap_or_else(|| nudl_bridge::nudl_dir().join("bridge-pair.png"));
    nudl_bridge::qr::png(&ticket, &png, 8)?;
    out!("{}", nudl_bridge::qr::terminal(&ticket)?);
    outln!("Scan it with nudl on the phone (Printers → Scan QR). Good once, for {} minutes.", ttl / 60);
    outln!("The same code as an image: {}", png.display());
    if args.iter().any(|a| a == "--no-wait") {
        return Ok(());
    }
    // The QR code holds the secret: the image goes once it is used or old.
    let deadline = Instant::now() + Duration::from_secs(ttl);
    let result = loop {
        if Instant::now() >= deadline {
            break None;
        }
        match c.next_event(Duration::from_secs(1)) {
            Ok(Some(Event::Paired { device })) => break Some(device),
            Ok(_) => {}
            Err(e) => {
                let _ = std::fs::remove_file(&png);
                return Err(e.into());
            }
        }
    };
    let _ = std::fs::remove_file(&png);
    match result {
        Some(d) => outln!("Paired: {} ({}).", d.name, short(&d.key)),
        None => outln!("The code expired; nothing was paired."),
    }
    Ok(())
}

fn devices() -> Result<()> {
    // The daemon knows who is connected; without it, the file says who is paired.
    let list = match LocalClient::connect_local(CLIENT).map(|mut c| c.devices()) {
        Ok(Ok(d)) => d,
        _ => Peers::load(&nudl_bridge::peers::default_path())?
            .devices
            .iter()
            .map(|d| d.info(false))
            .collect(),
    };
    if list.is_empty() {
        outln!("No paired devices (nudl bridge pair).");
    }
    for d in &list {
        outln!(
            "{}  {}  paired {}{}",
            d.name,
            short(&d.key),
            d.paired_at,
            if d.connected { "  (connected)" } else { "" }
        );
    }
    Ok(())
}

fn revoke(args: &[String]) -> Result<()> {
    let Some(which) = args.first() else {
        bail!("usage: nudl bridge revoke <name|key>");
    };
    let path = nudl_bridge::peers::default_path();
    let mut peers = Peers::load(&path)?;
    let gone = peers.remove(which).map_err(anyhow::Error::msg)?;
    peers.save(&path)?;
    outln!("Removed {} ({}): it can no longer connect (a running bridge closes it now).", gone.name, short(&gone.key));
    Ok(())
}

fn relay(args: &[String]) -> Result<()> {
    let path = Settings::default_path();
    let mut s = Settings::load_default();
    if let Some(r) = args.first() {
        if !matches!(r.as_str(), "default" | "none" | "off") && !r.starts_with("https://") {
            bail!("the relay is an https:// URL, `default` (n0's) or `none`");
        }
        s.relay = (r != "default").then(|| r.clone());
        s.save(&path)?;
        outln!("Saved. Restart the bridge (nudl bridge stop, then start it) and pair the phones again if the relay changed.");
    }
    match s.relay_url() {
        Some(u) => outln!("Relay: {u}"),
        None => outln!("Relay: none (only direct connections: the phone must reach this PC's network)"),
    }
    Ok(())
}

fn remote_switch(args: &[String]) -> Result<()> {
    let path = Settings::default_path();
    let mut s = Settings::load_default();
    match args.first().map(String::as_str) {
        Some("on") => s.remote = None,
        Some("off") => s.remote = Some(false),
        _ => bail!("usage: nudl bridge remote on|off"),
    }
    s.save(&path)?;
    outln!(
        "Remote access {} at the next start of the bridge.",
        if s.remote == Some(false) { "off" } else { "on" }
    );
    Ok(())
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

/// This PC as a remote device: `%APPDATA%\nudl\remote-device.json` (its key
/// and the daemon it paired with; user-only, as the phone keeps it).
#[derive(Serialize, Deserialize)]
struct RemoteDevice {
    key: String,
    daemon: Option<PairedDaemon>,
}

fn device_path() -> PathBuf {
    nudl_bridge::nudl_dir().join("remote-device.json")
}

fn load_device() -> Result<(DeviceKey, Option<PairedDaemon>)> {
    match std::fs::read(device_path()) {
        Ok(b) => {
            let d: RemoteDevice = serde_json::from_slice(&b)?;
            Ok((DeviceKey::from_hex(&d.key).map_err(anyhow::Error::msg)?, d.daemon))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((DeviceKey::generate(), None)),
        Err(e) => Err(e.into()),
    }
}

fn save_device(key: &DeviceKey, daemon: Option<&PairedDaemon>) -> Result<()> {
    let d = RemoteDevice {
        key: key.to_hex(),
        daemon: daemon.cloned(),
    };
    nudl_bridge::secret_file::write_private(&device_path(), &serde_json::to_vec_pretty(&d)?)?;
    Ok(())
}

pub(crate) fn remote_cmd(args: &[String]) -> Result<()> {
    let via_iroh = match flag_value(args, "--via") {
        None | Some("local") => false,
        Some("iroh") => true,
        Some(other) => bail!("--via takes local or iroh, not {other:?}"),
    };
    let args: Vec<String> = strip_flag(args, "--via");
    let Some(cmd) = args.first().map(String::as_str) else {
        out!("{USAGE}");
        return Ok(());
    };
    let rest = &args[1..];
    match cmd {
        "pair" => return remote_pair(rest),
        "unpair" => {
            let _ = std::fs::remove_file(device_path());
            outln!("This PC forgot its pairing (revoke it on the bridge with `nudl bridge revoke`).");
            return Ok(());
        }
        _ => {}
    }
    if via_iroh {
        let (key, daemon) = load_device()?;
        let Some(mut daemon) = daemon else {
            bail!("this PC is not paired as a remote device: `nudl remote pair --local` (or a ticket)");
        };
        let t = Instant::now();
        let mut c = remote::connect(&key, &daemon, &format!("{CLIENT} (iroh)"))?;
        let via = if c.transport().relayed() { "through the relay" } else { "direct" };
        let rtt = c.transport().rtt().map(|d| format!(", rtt {} ms", d.as_millis())).unwrap_or_default();
        eprintln!("(iroh: connected to {} in {} ms, {via}{rtt})", daemon.name, t.elapsed().as_millis());
        // Keep the relay the daemon reports.
        if let Ok(w) = c.hello(&format!("{CLIENT} (iroh)"), None) {
            let before = daemon.clone();
            daemon.update_from(&w);
            if daemon != before {
                save_device(&key, Some(&daemon))?;
            }
        }
        run_client(&mut c, cmd, rest)
    } else {
        let mut c = LocalClient::connect_local(CLIENT)?;
        run_client(&mut c, cmd, rest)
    }
}

/// Pairs this PC like a phone: with a ticket, or `--local` (asks the
/// running bridge for one: a test of the whole pairing path).
fn remote_pair(args: &[String]) -> Result<()> {
    let (key, _) = load_device()?;
    let ticket = if args.iter().any(|a| a == "--local") {
        let mut c = LocalClient::connect_local(CLIENT)?;
        c.pairing()?.0
    } else {
        match positional(args, &["--name"]).first() {
            Some(t) => (*t).clone(),
            None => bail!("usage: nudl remote pair --local | <nudl://pair?...> [--name NAME]"),
        }
    };
    let ticket = Ticket::parse(&ticket).map_err(anyhow::Error::msg)?;
    let name = flag_value(args, "--name").map_or_else(
        || format!("nudl CLI on {}", std::env::var("COMPUTERNAME").unwrap_or_else(|_| "this PC".into())),
        str::to_owned,
    );
    let t = Instant::now();
    let daemon = remote::pair(&key, &ticket, &name)?;
    save_device(&key, Some(&daemon))?;
    outln!(
        "Paired with {} as {name:?} in {} ms ({}). Now: nudl remote --via iroh status",
        daemon.name,
        t.elapsed().as_millis(),
        short(&key.id())
    );
    Ok(())
}

fn run_client<R: Read + ReadTimeout, W: Write>(c: &mut Client<R, W>, cmd: &str, rest: &[String]) -> Result<()> {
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
                Some(key) => vec![pick(c, Some(key))?.id],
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
            let p = pick(c, flag_value(rest, "--printer"))?;
            match cmd {
                "pause" => c.pause(&p.id)?,
                "resume" => c.resume(&p.id)?,
                _ => c.stop(&p.id)?,
            }
            outln!("{}: {cmd} sent.", p.name);
            Ok(())
        }
        "send" => send(c, rest),
        "control" => control(c, rest),
        "files" => {
            let p = pick(c, flag_value(rest, "--printer"))?;
            let dir = positional(rest, &["--printer"]).first().map_or(String::new(), |d| (*d).clone());
            let entries = c.list_files(&p.id, &dir)?;
            if entries.is_empty() {
                outln!("(empty)");
            }
            for e in entries {
                if e.is_dir {
                    outln!("{:>12}  {:<14} {}/", "", e.modified, e.path);
                } else {
                    outln!("{:>12}  {:<14} {}", e.size, e.modified, e.path);
                }
            }
            Ok(())
        }
        "download" => {
            let p = pick(c, flag_value(rest, "--printer"))?;
            let pos = positional(rest, &["--printer", "-o"]);
            let [path] = pos.as_slice() else { bail!("usage: nudl remote download <path> [-o FILE]") };
            let out = flag_value(rest, "-o").map_or_else(
                || PathBuf::from(Path::new(path.as_str()).file_name().unwrap_or_default()),
                PathBuf::from,
            );
            let t = Instant::now();
            let bytes = c.download(&p.id, path, |n| eprint!("\r  {} KB", n / 1024))?;
            eprintln!();
            std::fs::write(&out, &bytes)?;
            outln!("{} ({} bytes in {:.1} s)", out.display(), bytes.len(), t.elapsed().as_secs_f64());
            Ok(())
        }
        "delete" => {
            let p = pick(c, flag_value(rest, "--printer"))?;
            let pos = positional(rest, &["--printer"]);
            let [path] = pos.as_slice() else { bail!("usage: nudl remote delete <path>") };
            c.files(&p.id, FilesOp::Delete { path: (*path).clone() })?;
            outln!("{}: deleted {path}.", p.name);
            Ok(())
        }
        "reprint" => {
            let p = pick(c, flag_value(rest, "--printer"))?;
            let pos = positional(rest, &["--printer"]);
            let [path] = pos.as_slice() else { bail!("usage: nudl remote reprint <path>") };
            let a = c.files(
                &p.id,
                FilesOp::Print {
                    path: (*path).clone(),
                    options: PrintOptions::default(),
                },
            )?;
            outln!("{}: {a:?}", p.name);
            Ok(())
        }
        "camera" => camera(c, rest),
        other => bail!("unknown command {other:?}\n\n{USAGE}"),
    }
}

fn control<R: Read + ReadTimeout, W: Write>(c: &mut Client<R, W>, args: &[String]) -> Result<()> {
    let p = pick(c, flag_value(args, "--printer"))?;
    let pos = positional(args, &["--printer", "--speed", "--ams", "--slot", "--temp"]);
    let words: Vec<&str> = pos.iter().map(|s| s.as_str()).collect();
    let num = |s: Option<&&str>, what: &str| -> Result<f64> {
        s.with_context(|| format!("{what}?"))?.parse::<f64>().with_context(|| what.to_owned())
    };
    let opt_u8 = |f: &str| -> Result<Option<u8>> { flag_value(args, f).map(str::parse).transpose().context(f.to_owned()) };
    let command = match words.as_slice() {
        ["speed", l] => ControlCommand::Speed { level: l.parse()? },
        ["light", "on"] => ControlCommand::Light { on: true },
        ["light", "off"] => ControlCommand::Light { on: false },
        ["fan", which, pct] => ControlCommand::Fan {
            fan: match *which {
                "part" => Fan::Part,
                "aux" => Fan::Aux,
                "chamber" => Fan::Chamber,
                _ => bail!("fan part, aux or chamber"),
            },
            percent: pct.parse()?,
        },
        ["nozzle", t] => ControlCommand::NozzleTemp { celsius: t.parse()? },
        ["bed", t] => ControlCommand::BedTemp { celsius: t.parse()? },
        ["home"] => ControlCommand::Home,
        ["move", axis, rest @ ..] => ControlCommand::Move {
            axis: match axis.to_ascii_lowercase().as_str() {
                "x" => Axis::X,
                "y" => Axis::Y,
                "z" => Axis::Z,
                "e" => Axis::E,
                _ => bail!("move x, y, z or e"),
            },
            mm: num(rest.first(), "mm")?,
            speed: flag_value(args, "--speed").map(str::parse).transpose()?,
        },
        ["load"] => ControlCommand::LoadFilament {
            ams: opt_u8("--ams")?,
            slot: opt_u8("--slot")?.unwrap_or(0),
            temp: flag_value(args, "--temp").map(str::parse).transpose()?,
        },
        ["unload"] => ControlCommand::UnloadFilament { ams: opt_u8("--ams")? },
        ["gcode", text] => ControlCommand::GcodeLine {
            line: text.replace("\\n", "\n"),
        },
        _ => bail!("usage: nudl remote control <what> (nudl bridge help)"),
    };
    c.control(&p.id, command)?;
    outln!("{}: sent.", p.name);
    Ok(())
}

/// Streams the camera for a while: frame count, sizes and rate (read-only).
fn camera<R: Read + ReadTimeout, W: Write>(c: &mut Client<R, W>, args: &[String]) -> Result<()> {
    let p = pick(c, flag_value(args, "--printer"))?;
    let seconds: f64 = flag_value(args, "--seconds").map_or(Ok(10.0), str::parse)?;
    let fps: Option<f32> = flag_value(args, "--fps").map(str::parse).transpose()?;
    let save = flag_value(args, "--save").map(PathBuf::from);
    if let Some(d) = &save {
        std::fs::create_dir_all(d)?;
    }
    let t = Instant::now();
    let (id, cap) = c.camera_start(&p.id, fps)?;
    outln!("{}: camera on (at most {cap} fps)", p.name);
    let mut sizes = Vec::new();
    let mut first = None;
    let mut dims = None;
    while t.elapsed().as_secs_f64() < seconds {
        if let Some((of, jpeg)) = c.next_frame(Duration::from_millis(500))?
            && of == id
        {
            first.get_or_insert_with(|| t.elapsed());
            if dims.is_none() {
                dims = jpeg_size(&jpeg);
            }
            if let Some(d) = &save {
                std::fs::write(d.join(format!("frame-{:04}.jpg", sizes.len())), &jpeg)?;
            }
            sizes.push(jpeg.len());
        }
        while let Ok(Some(e)) = c.next_event(Duration::ZERO) {
            if let Event::CameraStopped { error, .. } = e {
                bail!("the camera stopped: {error}");
            }
        }
    }
    c.camera_stop(&p.id)?;
    if sizes.is_empty() {
        bail!("no frames in {seconds} s");
    }
    let span = t.elapsed().saturating_sub(first.unwrap_or_default()).as_secs_f64();
    let avg = sizes.iter().sum::<usize>() / sizes.len();
    outln!(
        "{} frames; first after {} ms; {:.2} fps; {}; {} KB on average ({}–{} KB)",
        sizes.len(),
        first.unwrap_or_default().as_millis(),
        (sizes.len().saturating_sub(1)) as f64 / span.max(0.001),
        dims.map_or("size ?".to_owned(), |(w, h)| format!("{w}×{h}")),
        avg / 1024,
        sizes.iter().min().unwrap_or(&0) / 1024,
        sizes.iter().max().unwrap_or(&0) / 1024
    );
    Ok(())
}

/// A JPEG's width and height (its SOF marker).
fn jpeg_size(j: &[u8]) -> Option<(u16, u16)> {
    let mut i = 2;
    while i + 9 < j.len() {
        if j[i] != 0xFF {
            return None;
        }
        let marker = j[i + 1];
        let len = usize::from(u16::from_be_bytes([j[i + 2], j[i + 3]]));
        if matches!(marker, 0xC0..=0xC3) {
            return Some((
                u16::from_be_bytes([j[i + 7], j[i + 8]]),
                u16::from_be_bytes([j[i + 5], j[i + 6]]),
            ));
        }
        i += 2 + len;
    }
    None
}

fn send<R: Read + ReadTimeout, W: Write>(c: &mut Client<R, W>, args: &[String]) -> Result<()> {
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
        plate: flag_value(args, "--plate").and_then(|p| p.parse().ok()),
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

fn pick<R: Read + ReadTimeout, W: Write>(c: &mut Client<R, W>, key: Option<&str>) -> Result<PrinterInfo> {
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

fn short(key: &str) -> &str {
    key.get(..10).unwrap_or(key)
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str)
}

/// `args` without `flag` and its value.
fn strip_flag(args: &[String], flag: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
        } else if a == flag {
            skip = true;
        } else {
            out.push(a.clone());
        }
    }
    out
}

fn positional<'a>(args: &'a [String], valued: &[&str]) -> Vec<&'a String> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
        } else if valued.contains(&a.as_str()) {
            skip = true;
        } else if !a.starts_with("--") && a != "-o" {
            out.push(a);
        }
    }
    out
}
