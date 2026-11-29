//! Sending a print, reading the status, and watching the printer.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use md5::{Digest as _, Md5};
use serde_json::Value;

use crate::ftps::Ftps;
use crate::mqtt::{Client, Packet};
use crate::status::{GcodeState, Status};
use crate::tls::{TlsClient, TlsStream, close};
use crate::{Error, Pins, Printer, USER, commands, package};

/// After the printer accepts the job, how long to wait for it to report the
/// job running.
const ACCEPTED_GRACE: Duration = Duration::from_secs(3);

/// How the printer should run the job (the switches of Bambu Studio's send
/// dialog), and where the file goes.
#[derive(Clone, Debug)]
pub struct JobOptions {
    /// Record a timelapse on the SD card.
    pub timelapse: bool,
    /// Level the bed before printing.
    pub bed_leveling: bool,
    /// Flow dynamics calibration before printing.
    pub flow_calibration: bool,
    /// Vibration compensation before printing.
    pub vibration_calibration: bool,
    /// First layer inspection (lidar printers; the A1 has none).
    pub layer_inspect: bool,
    /// Feed from the AMS, with `ams_mapping` (filament `i` of the package
    /// from AMS slot `ams_mapping[i]`).
    pub use_ams: bool,
    pub ams_mapping: Vec<i32>,
    /// The name the printer shows; default: the file name without
    /// `.gcode.3mf`.
    pub task_name: Option<String>,
    /// Folder for the upload, relative to the FTP root (the SD card); empty
    /// for the root, where Bambu Studio puts it.
    pub remote_dir: String,
    /// What `url` starts with: `file:///sdcard/` for the A1, P1 and X1
    /// (ha-bambulab's `LEGACY_SDCARD_PRINTERS`), `ftp:///` for newer models.
    pub url_prefix: String,
    /// Send the package's MD5 in the command (community clients send it
    /// empty, which the printers accept).
    pub send_md5: bool,
    /// Pause between the upload and the start command.
    pub after_upload: Duration,
    /// How long to wait for the printer to take the job.
    pub confirm_timeout: Duration,
    /// Time allowed for each network step.
    pub step_timeout: Duration,
    /// Which plate of a package of several to print (1-based); `None`: its
    /// first.
    pub plate: Option<u32>,
}

impl Default for JobOptions {
    fn default() -> Self {
        Self {
            timelapse: false,
            bed_leveling: true,
            flow_calibration: false,
            vibration_calibration: true,
            layer_inspect: false,
            use_ams: false,
            ams_mapping: vec![0],
            task_name: None,
            remote_dir: String::new(),
            url_prefix: "file:///sdcard/".to_owned(),
            send_md5: false,
            after_upload: Duration::from_secs(1),
            confirm_timeout: Duration::from_secs(30),
            step_timeout: crate::STEP_TIMEOUT,
            plate: None,
        }
    }
}

/// How far the printer confirmed the job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confirmation {
    /// It answered `project_file` with `result: success`.
    Accepted,
    /// It reported the job running (preparing, printing).
    Started(GcodeState),
    /// The command went out but nothing came back in time: look at the
    /// printer.
    Unconfirmed,
}

/// What [`send`] did.
#[derive(Clone, Debug)]
pub struct Sent {
    /// The path on the SD card.
    pub file: String,
    pub plate: u32,
    pub bed_type: String,
    pub confirmation: Confirmation,
    /// The certificate fingerprints seen: save them into the printer.
    pub pins: Pins,
    pub upload_time: Duration,
}

/// Uploads `package` (a sliced `.gcode.3mf`) as `file_name` and starts it.
/// `progress(sent, total)` follows the upload, in bytes. The start goes on
/// a short MQTT session of its own ([`upload`], then [`start`]); a caller
/// that keeps a [`Monitor`] open starts on it instead
/// ([`Monitor::start_print`]).
///
/// # Errors
///
/// See [`Error`]. [`Error::Rejected`] when the printer refuses the job.
pub fn send(
    printer: &Printer,
    package: &[u8],
    file_name: &str,
    opts: &JobOptions,
    progress: impl FnMut(u64, u64),
) -> Result<Sent, Error> {
    let up = upload(printer, package, file_name, opts, progress)?;
    std::thread::sleep(up.opts.after_upload);
    start(printer, &up)
}

/// A package on the SD card, ready to start.
#[derive(Clone, Debug)]
pub struct Uploaded {
    /// The path on the SD card.
    pub file: String,
    pub plate: u32,
    pub bed_type: String,
    /// The package's MD5 (upper-case hex) when `send_md5`, else empty.
    pub md5: String,
    /// The options to start it with (AMS feeding turned on for a plate of
    /// several filaments).
    pub opts: JobOptions,
    /// The FTPS fingerprint seen (none when nothing was uploaded).
    pub pins: Pins,
    pub upload_time: Duration,
}

/// Uploads `package` to the SD card (the first half of [`send`]).
///
/// # Errors
///
/// See [`Error`].
pub fn upload(
    printer: &Printer,
    package: &[u8],
    file_name: &str,
    opts: &JobOptions,
    mut progress: impl FnMut(u64, u64),
) -> Result<Uploaded, Error> {
    let info = package::plate_info_of(package, opts.plate)?;
    printer.check_package(&info)?;
    let opts = with_ams(&info, opts);
    let file = clean_file_name(file_name);
    let remote = match opts.remote_dir.trim_matches('/') {
        "" => file,
        dir => format!("{dir}/{file}"),
    };
    let started = Instant::now();
    let mut ftp = Ftps::login(
        TlsClient::new("ftps", printer.pins.ftps.as_deref()),
        &printer.ip,
        printer.ftps_port(),
        USER,
        &printer.access_code,
        opts.step_timeout,
    )?;
    let pins = Pins {
        ftps: ftp.fingerprint(),
        ..Pins::default()
    };
    ftp.store(&remote, package, &mut progress)?;
    ftp.quit();
    Ok(Uploaded {
        file: remote,
        plate: info.plate,
        bed_type: info.bed_type,
        md5: if opts.send_md5 { md5_upper(package) } else { String::new() },
        opts,
        pins,
        upload_time: started.elapsed(),
    })
}

/// A plate of several filaments can only print from the AMS: feed it, slot
/// `i` for filament `i`, unless the caller mapped it.
fn with_ams(info: &package::PlateInfo, opts: &JobOptions) -> JobOptions {
    if info.filament_ids.len() > 1 && !opts.use_ams {
        JobOptions {
            use_ams: true,
            ams_mapping: info.ams_mapping(),
            ..opts.clone()
        }
    } else {
        opts.clone()
    }
}

/// A package already on the card (`path` relative to its root), read back
/// for its plate and bed type, ready to start again (#19's reprint).
///
/// # Errors
///
/// See [`Error`]; [`Error::Package`] when it is not a sliced package.
pub fn prepare_sd_print(printer: &Printer, path: &str, opts: &JobOptions) -> Result<Uploaded, Error> {
    let mut sd = crate::sd::Sd::open(printer)?;
    let fingerprint = sd.fingerprint();
    let mut bytes = Vec::new();
    sd.retrieve(path, &mut |chunk| {
        bytes.extend_from_slice(chunk);
        Ok(())
    })?;
    sd.close();
    let info = package::plate_info(&bytes)?;
    printer.check_package(&info)?;
    let opts = with_ams(&info, opts);
    Ok(Uploaded {
        file: path.trim_matches('/').to_owned(),
        plate: info.plate,
        bed_type: info.bed_type,
        md5: if opts.send_md5 { md5_upper(&bytes) } else { String::new() },
        opts,
        pins: Pins {
            ftps: fingerprint,
            ..Pins::default()
        },
        upload_time: Duration::ZERO,
    })
}

/// Starts an uploaded package on a short MQTT session of its own (the
/// second half of [`send`]).
///
/// # Errors
///
/// See [`Error`]. [`Error::Rejected`] when the printer refuses the job.
pub fn start(printer: &Printer, up: &Uploaded) -> Result<Sent, Error> {
    let mut session = Session::open(printer, up.opts.step_timeout)?;
    let seq = session.next_seq();
    session.request(&project_file(seq, up), true)?;
    let mut watch = StartWatch::new(seq, up);
    let confirmation = loop {
        let Some(left) = remaining(watch.deadline) else {
            break watch.timed_out();
        };
        let Some(report) = session.next_report(left)? else {
            break watch.timed_out();
        };
        if let Some(done) = watch.feed(&report) {
            break done?;
        }
    };
    let mqtt = session.fingerprint.clone();
    session.close();
    Ok(Sent {
        file: up.file.clone(),
        plate: up.plate,
        bed_type: up.bed_type.clone(),
        confirmation,
        pins: Pins { mqtt, ..up.pins.clone() },
        upload_time: up.upload_time,
    })
}

fn project_file(seq: u64, up: &Uploaded) -> Value {
    commands::project_file(seq, &up.file, up.plate, &up.bed_type, &up.md5, &up.opts)
}

/// Follows the printer's reports after a `project_file` until it says the
/// job started or was refused: feed it every report.
#[derive(Debug)]
pub struct StartWatch {
    seq: u64,
    task: String,
    file: String,
    /// Moved closer once the printer accepts the job.
    pub deadline: Instant,
    accepted: bool,
    status: Status,
}

impl StartWatch {
    /// For the `project_file` of sequence `seq` starting `up`.
    #[must_use]
    pub fn new(seq: u64, up: &Uploaded) -> Self {
        Self {
            seq,
            task: up.opts.task_name.clone().unwrap_or_else(|| commands::task_name(&up.file)),
            file: up.file.clone(),
            deadline: Instant::now() + up.opts.confirm_timeout,
            accepted: false,
            status: Status::default(),
        }
    }

    /// One report (the whole MQTT payload); `Some` once it is settled.
    pub fn feed(&mut self, report: &Value) -> Option<Result<Confirmation, Error>> {
        let print = report.get("print")?;
        if print.get("command").and_then(Value::as_str) == Some("project_file")
            && same_seq(print.get("sequence_id"), self.seq)
        {
            match print.get("result").and_then(Value::as_str).map(str::to_ascii_lowercase).as_deref() {
                Some("fail" | "failed" | "error") => {
                    return Some(Err(Error::Rejected {
                        reason: print
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("no reason given")
                            .to_owned(),
                        code: print.get("err_code").and_then(Value::as_i64),
                    }));
                }
                Some(_) if !self.accepted => {
                    self.accepted = true;
                    // Accepted: give it a moment to report the job
                    // starting, which says more.
                    self.deadline = self.deadline.min(Instant::now() + ACCEPTED_GRACE);
                }
                _ => {}
            }
        }
        self.status.apply(report);
        let ours = self.status.task_name.as_deref() == Some(self.task.as_str())
            || self.status.gcode_file.as_deref().is_some_and(|g| g.ends_with(&self.file));
        (ours && self.status.state.is_active()).then(|| Ok(Confirmation::Started(self.status.state.clone())))
    }

    /// What it got when the time is up.
    #[must_use]
    pub fn timed_out(&self) -> Confirmation {
        if self.accepted { Confirmation::Accepted } else { Confirmation::Unconfirmed }
    }

    /// The deadline passed.
    #[must_use]
    pub fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

/// One of #18's commands (Bambu Studio's device panel), for
/// [`Monitor::control`]. Each picks the payload Bambu Studio picks for the
/// printer: MQTT commands where the printer's `fun` bits offer them, else
/// G-code lines (`gcode_line`).
#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    /// 1 silent, 2 standard, 3 sport, 4 ludicrous.
    Speed(u8),
    /// The work light (`chamber_light`).
    Light(bool),
    /// `fan`: 1 part cooling, 2 auxiliary, 3 chamber; 0–100 %.
    Fan { fan: u8, percent: u8 },
    NozzleTemp(u16),
    BedTemp(u16),
    /// Home (only X while printing, as Bambu Studio).
    Home,
    /// Jog `axis` (`X`, `Y`, `Z`, `E`) by `mm` at `speed` mm/min (default
    /// Bambu Studio's: 3000 for X/Y, 900 for Z/E).
    Jog { axis: char, mm: f64, speed: Option<u32> },
    /// From the external spool (`ams: None`) or AMS `ams` slot `slot`;
    /// `temp`: the nozzle temperature to load at.
    LoadFilament { ams: Option<u8>, slot: u8, temp: Option<u16> },
    UnloadFilament { ams: Option<u8> },
    /// Raw G-code (Developer Mode).
    Gcode(String),
}

/// Reads the printer's whole status once.
///
/// # Errors
///
/// See [`Error`].
pub fn status(printer: &Printer, timeout: Duration) -> Result<Status, Error> {
    let mut session = Session::open(printer, timeout)?;
    let seq = session.next_seq();
    session.request(&commands::pushall(seq), false)?;
    let deadline = Instant::now() + timeout;
    let mut status = Status::default();
    while let Some(left) = remaining(deadline) {
        if let Some(report) = session.next_report(left)?
            && status.apply(&report)
            && status.raw.get("gcode_state").is_some()
        {
            session.close();
            return Ok(status);
        }
    }
    session.close();
    Err(Error::Timeout("the printer's status"))
}

/// An open MQTT session with the printer.
#[derive(Debug)]
struct Session {
    client: Client<TlsStream>,
    request_topic: String,
    report_topic: String,
    seq: u64,
    fingerprint: Option<String>,
    /// When the broker last sent anything (a report, a PINGRESP...).
    last_heard: Instant,
}

impl Session {
    fn open(printer: &Printer, timeout: Duration) -> Result<Self, Error> {
        let tls = TlsClient::new("mqtt", printer.pins.mqtt.as_deref());
        let stream = tls.connect(&printer.ip, printer.mqtt_port(), timeout)?;
        let fingerprint = tls.seen();
        let mut client = Client::connect(
            stream,
            &client_id(),
            USER,
            &printer.access_code,
            Duration::from_secs(60),
            timeout,
        )?;
        let report_topic = printer.report_topic();
        client.subscribe(&report_topic, timeout)?;
        Ok(Self {
            client,
            request_topic: printer.request_topic(),
            report_topic,
            seq: u64::from(now_nanos() % 10_000) + 1,
            fingerprint,
            last_heard: Instant::now(),
        })
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    fn request(&mut self, command: &Value, qos1: bool) -> Result<(), Error> {
        let payload = serde_json::to_vec(command).map_err(|e| Error::Mqtt(e.to_string()))?;
        self.client.publish(&self.request_topic, &payload, qos1)
    }

    /// The next report (parsed JSON), or `None` after `timeout`.
    fn next_report(&mut self, timeout: Duration) -> Result<Option<Value>, Error> {
        let deadline = Instant::now() + timeout;
        while let Some(left) = remaining(deadline) {
            let packet = self.client.poll(left)?;
            if packet.is_some() {
                self.last_heard = Instant::now();
            }
            match packet {
                Some(Packet::Publish { topic, payload }) if topic == self.report_topic => {
                    if let Ok(v) = serde_json::from_slice::<Value>(&payload) {
                        return Ok(Some(v));
                    }
                }
                Some(_) => {}
                None => return Ok(None),
            }
        }
        Ok(None)
    }

    fn close(self) {
        close(self.client.disconnect());
    }
}

/// How a [`Monitor`] keeps its connection and tells it is dead.
#[derive(Clone, Debug)]
pub struct MonitorOptions {
    /// Time allowed to connect and for each reply.
    pub timeout: Duration,
    /// A PINGREQ this often (the broker answers PINGRESP).
    pub ping_every: Duration,
    /// Nothing at all from the printer for this long (not even a PINGRESP):
    /// the connection is dead. A printer switched off or a Wi-Fi drop leaves
    /// the TCP connection open with nobody behind it; without this the
    /// monitor would wait forever.
    pub silence_limit: Duration,
}

impl Default for MonitorOptions {
    fn default() -> Self {
        Self {
            timeout: crate::STEP_TIMEOUT,
            ping_every: Duration::from_secs(20),
            silence_limit: Duration::from_secs(60),
        }
    }
}

/// Watches the printer over one open MQTT connection, on its own thread.
#[derive(Debug)]
pub struct Monitor {
    commands: Sender<Value>,
    updates: Receiver<Result<Status, Error>>,
    /// Every report as it came (command answers among them).
    raw: Receiver<Value>,
    latest: Status,
    pins: Pins,
    seq: u64,
    /// Y and Z jog the other way (Bambu's `printer_arch: i3`).
    bed_slinger: bool,
    thread: Option<JoinHandle<()>>,
}

/// Raw reports kept for [`Monitor::take_reports`] (an idle A1 sends one
/// every ~2 s; older ones go).
const RAW_KEPT: usize = 256;

impl Monitor {
    /// Connects and asks for the whole status.
    ///
    /// # Errors
    ///
    /// When the connection cannot be made.
    pub fn connect(printer: &Printer, timeout: Duration) -> Result<Self, Error> {
        Self::connect_with(
            printer,
            &MonitorOptions {
                timeout,
                ..MonitorOptions::default()
            },
        )
    }

    /// [`Monitor::connect`] with the keep-alive settings.
    ///
    /// # Errors
    ///
    /// When the connection cannot be made.
    pub fn connect_with(printer: &Printer, opts: &MonitorOptions) -> Result<Self, Error> {
        let mut session = Session::open(printer, opts.timeout)?;
        let pins = Pins {
            mqtt: session.fingerprint.clone(),
            ..Pins::default()
        };
        let seq = session.next_seq();
        session.request(&commands::pushall(seq), false)?;
        let (cmd_tx, cmd_rx) = mpsc::channel::<Value>();
        let (up_tx, up_rx) = mpsc::channel();
        let (raw_tx, raw_rx) = mpsc::sync_channel(RAW_KEPT);
        let (ping_every, silence_limit) = (opts.ping_every, opts.silence_limit);
        let thread = std::thread::Builder::new()
            .name("nudl-printer-monitor".into())
            .spawn(move || watch(session, &cmd_rx, &up_tx, &raw_tx, ping_every, silence_limit))?;
        Ok(Self {
            commands: cmd_tx,
            updates: up_rx,
            raw: raw_rx,
            latest: Status::default(),
            pins,
            seq: seq + 1000,
            bed_slinger: printer.is_bed_slinger(),
            thread: Some(thread),
        })
    }

    /// The reports received since the last call (whole MQTT payloads, the
    /// answers to commands among them), oldest first. Only the newest
    /// [`RAW_KEPT`] are kept between calls.
    pub fn take_reports(&mut self) -> Vec<Value> {
        self.raw.try_iter().collect()
    }

    /// Starts an uploaded package on this connection (no second MQTT
    /// client): feed the [`StartWatch`] the reports of
    /// [`Monitor::take_reports`].
    ///
    /// # Errors
    ///
    /// When the connection is closed.
    pub fn start_print(&mut self, up: &Uploaded) -> Result<StartWatch, Error> {
        drop(self.take_reports());
        self.seq += 1;
        let seq = self.seq;
        self.send(project_file(seq, up))?;
        Ok(StartWatch::new(seq, up))
    }

    /// Sends one of #18's commands, the way Bambu Studio sends it to this
    /// printer.
    ///
    /// # Errors
    ///
    /// When the connection is closed, or the command makes no sense
    /// ([`Error::Mqtt`] says why).
    pub fn control(&mut self, c: &Control) -> Result<(), Error> {
        let bad = |what: &str| Err(Error::Mqtt(what.to_owned()));
        let fun = |bit: u32| fun_bit(&self.latest, bit);
        let printing = self.latest.state.is_active();
        let mut msgs = Vec::new();
        match c {
            Control::Speed(level) => {
                if !(1..=4).contains(level) {
                    return bad("the speed level goes from 1 (silent) to 4 (ludicrous)");
                }
                msgs.push(Msg::Json(Box::new(|seq| commands::print_speed(seq, *level))));
            }
            Control::Light(on) => {
                // Bambu Studio switches both nodes.
                for node in ["chamber_light", "chamber_light2"] {
                    msgs.push(Msg::Json(Box::new(move |seq| commands::ledctrl(seq, node, *on))));
                }
            }
            Control::Fan { fan, percent } => {
                if !(1..=3).contains(fan) || *percent > 100 {
                    return bad("fan 1–3, 0–100 %");
                }
                msgs.push(Msg::Gcode(commands::fan_gcode(*fan, *percent)));
            }
            Control::NozzleTemp(t) => {
                if *t > 300 {
                    return bad("the nozzle goes up to 300 °C");
                }
                msgs.push(Msg::Gcode(format!("M104 S{t}\n")));
            }
            Control::BedTemp(t) => {
                if *t > 110 {
                    return bad("the bed goes up to 110 °C");
                }
                if fun(39) {
                    let t = *t;
                    msgs.push(Msg::Json(Box::new(move |seq| commands::set_bed_temp(seq, t))));
                } else {
                    msgs.push(Msg::Gcode(format!("M140 S{t}\n")));
                }
            }
            Control::Home => {
                if fun(32) {
                    msgs.push(Msg::Json(Box::new(commands::back_to_center)));
                } else {
                    msgs.push(Msg::Gcode(if printing { "G28 X\n" } else { "G28 \n" }.to_owned()));
                }
            }
            Control::Jog { axis, mm, speed } => {
                let axis = axis.to_ascii_uppercase();
                if !matches!(axis, 'X' | 'Y' | 'Z' | 'E') || !mm.is_finite() || mm.abs() > 300.0 || *mm == 0.0 {
                    return bad("jog X, Y, Z or E by up to 300 mm");
                }
                let flip = self.bed_slinger && matches!(axis, 'Y' | 'Z');
                if fun(38) {
                    let dir = if (*mm > 0.0) != flip { 1 } else { -1 };
                    let ten = mm.abs() >= 10.0;
                    msgs.push(Msg::Json(Box::new(move |seq| commands::xyz_ctrl(seq, axis, dir, ten))));
                } else {
                    let value = if flip { -mm } else { *mm };
                    let speed = speed.unwrap_or(if matches!(axis, 'X' | 'Y') { 3000 } else { 900 });
                    msgs.push(Msg::Gcode(commands::jog_gcode(axis, value, speed)));
                }
            }
            Control::LoadFilament { ams, slot, temp } => {
                let (ams_id, slot_id) = match ams {
                    Some(a) if *a < 4 && *slot < 4 => (u32::from(*a), u32::from(*slot)),
                    Some(_) => return bad("AMS 0–3, slot 0–3"),
                    None => (254, 0),
                };
                let tray = tray_temp(&self.latest, *ams, *slot);
                let new = temp.map_or(tray, i32::from);
                msgs.push(Msg::Json(Box::new(move |seq| {
                    commands::ams_change_filament(seq, true, ams_id, slot_id, tray, new)
                })));
            }
            Control::UnloadFilament { ams } => {
                let ams_id = ams.map_or(255, u32::from);
                msgs.push(Msg::Json(Box::new(move |seq| {
                    commands::ams_change_filament(seq, false, ams_id, 255, -1, -1)
                })));
            }
            Control::Gcode(text) => {
                if text.trim().is_empty() {
                    return bad("no G-code given");
                }
                msgs.push(Msg::Gcode(text.clone()));
            }
        }
        for m in msgs {
            self.seq += 1;
            let v = match m {
                Msg::Json(f) => f(self.seq),
                Msg::Gcode(g) => commands::gcode_line(self.seq, &g),
            };
            self.send(v)?;
        }
        Ok(())
    }

    /// The newest status received so far.
    pub fn latest(&mut self) -> &Status {
        while let Ok(Ok(s)) = self.updates.try_recv() {
            self.latest = s;
        }
        &self.latest
    }

    /// Waits up to `timeout` for a change; `None` if nothing changed.
    ///
    /// # Errors
    ///
    /// When the connection was lost (reconnect with [`Monitor::connect`]).
    pub fn wait(&mut self, timeout: Duration) -> Result<Option<&Status>, Error> {
        match self.updates.recv_timeout(timeout) {
            Ok(Ok(s)) => {
                self.latest = s;
                // Skip to the newest one.
                loop {
                    match self.updates.try_recv() {
                        Ok(Ok(s)) => self.latest = s,
                        Ok(Err(e)) => return Err(e),
                        Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                    }
                }
                Ok(Some(&self.latest))
            }
            Ok(Err(e)) => Err(e),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(Error::Mqtt("the connection is closed".into())),
        }
    }

    /// The fingerprint of the MQTT certificate seen.
    #[must_use]
    pub fn pins(&self) -> &Pins {
        &self.pins
    }

    /// Pauses the print.
    ///
    /// # Errors
    ///
    /// When the connection is closed.
    pub fn pause(&mut self) -> Result<(), Error> {
        self.print_command("pause")
    }

    /// Resumes a paused print.
    ///
    /// # Errors
    ///
    /// When the connection is closed.
    pub fn resume(&mut self) -> Result<(), Error> {
        self.print_command("resume")
    }

    /// Stops (cancels) the print.
    ///
    /// # Errors
    ///
    /// When the connection is closed.
    pub fn stop(&mut self) -> Result<(), Error> {
        self.print_command("stop")
    }

    /// Asks for the whole status again.
    ///
    /// # Errors
    ///
    /// When the connection is closed.
    pub fn refresh(&mut self) -> Result<(), Error> {
        self.seq += 1;
        self.send(commands::pushall(self.seq))
    }

    fn print_command(&mut self, command: &str) -> Result<(), Error> {
        self.seq += 1;
        self.send(commands::print_simple(self.seq, command))
    }

    fn send(&self, v: Value) -> Result<(), Error> {
        self.commands
            .send(v)
            .map_err(|_| Error::Mqtt("the connection is closed".into()))
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        // An empty object asks the thread to close.
        let _ = self.commands.send(Value::Null);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A payload of [`Monitor::control`], built once its sequence id is known.
enum Msg<'a> {
    Json(Box<dyn FnOnce(u64) -> Value + 'a>),
    Gcode(String),
}

/// Bit `bit` of the printer's `fun` (hex) field, as Bambu Studio's
/// `get_flag_bits`.
fn fun_bit(status: &Status, bit: u32) -> bool {
    status
        .raw
        .get("fun")
        .and_then(Value::as_str)
        .and_then(|s| u64::from_str_radix(s.trim(), 16).ok())
        .is_some_and(|v| bit < 64 && (v >> bit) & 1 == 1)
}

/// The middle of a tray's nozzle range (Bambu Studio's load temperature),
/// or -1: the external spool (`vt_tray`) or AMS `ams` slot `slot`.
fn tray_temp(status: &Status, ams: Option<u8>, slot: u8) -> i32 {
    let tray = match ams {
        None => status.raw.get("vt_tray"),
        Some(a) => status
            .raw
            .pointer("/ams/ams")
            .and_then(Value::as_array)
            .and_then(|list| list.iter().find(|u| u.get("id").and_then(Value::as_str) == Some(&a.to_string())))
            .and_then(|u| u.get("tray"))
            .and_then(Value::as_array)
            .and_then(|t| t.iter().find(|t| t.get("id").and_then(Value::as_str) == Some(&slot.to_string()))),
    };
    let num = |k: &str| -> Option<i32> {
        let v = tray?.get(k)?;
        v.as_str().and_then(|s| s.trim().parse().ok()).or_else(|| v.as_i64().and_then(|n| i32::try_from(n).ok()))
    };
    match (num("nozzle_temp_min"), num("nozzle_temp_max")) {
        (Some(lo), Some(hi)) => (lo + hi) / 2,
        _ => -1,
    }
}

/// The monitor's thread: forwards commands, merges reports, keeps the
/// connection alive and gives up on it after `silence_limit` without a word.
fn watch(
    mut session: Session,
    commands: &Receiver<Value>,
    updates: &Sender<Result<Status, Error>>,
    raw: &mpsc::SyncSender<Value>,
    ping_every: Duration,
    silence_limit: Duration,
) {
    let mut status = Status::default();
    let mut last_ping = Instant::now();
    loop {
        loop {
            match commands.try_recv() {
                Ok(Value::Null) | Err(TryRecvError::Disconnected) => {
                    session.close();
                    return;
                }
                Ok(cmd) => {
                    let qos1 = cmd.get("print").is_some();
                    if let Err(e) = session.request(&cmd, qos1) {
                        let _ = updates.send(Err(e));
                        return;
                    }
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        if session.last_heard.elapsed() > silence_limit {
            let _ = updates.send(Err(Error::Timeout("the printer (it stopped answering)")));
            return;
        }
        if last_ping.elapsed() > ping_every {
            if let Err(e) = session.client.ping() {
                let _ = updates.send(Err(e));
                return;
            }
            last_ping = Instant::now();
        }
        match session.next_report(Duration::from_millis(100)) {
            Ok(Some(report)) => {
                // When nobody takes them the queue fills and later ones
                // are lost; `start_print` empties it first.
                let _ = raw.try_send(report.clone());
                let before = status.raw.clone();
                if status.apply(&report) && status.raw != before && updates.send(Ok(status.clone())).is_err() {
                    session.close();
                    return;
                }
            }
            Ok(None) => {}
            Err(e) => {
                let _ = updates.send(Err(e));
                return;
            }
        }
    }
}

fn remaining(deadline: Instant) -> Option<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    (!left.is_zero()).then_some(left)
}

fn same_seq(v: Option<&Value>, seq: u64) -> bool {
    match v {
        Some(Value::String(s)) => s.trim() == seq.to_string(),
        Some(Value::Number(n)) => n.as_u64() == Some(seq),
        _ => false,
    }
}

fn now_nanos() -> u32 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos())
}

fn client_id() -> String {
    format!("nudl_{}_{:08x}", std::process::id(), now_nanos())
}

fn md5_upper(bytes: &[u8]) -> String {
    Md5::digest(bytes).iter().map(|b| format!("{b:02X}")).collect()
}

/// A file name the printer's FTP server and screen take: ASCII letters,
/// digits, `.`, `-`, `_`; ends in `.gcode.3mf`.
pub(crate) fn clean_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let mut out: String = base
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    out = out.trim_start_matches('.').to_owned();
    if out.is_empty() {
        out = "nudl".to_owned();
    }
    let lower = out.to_ascii_lowercase();
    if !lower.ends_with(".gcode.3mf") {
        if lower.ends_with(".3mf") {
            out.truncate(out.len() - 4);
        }
        out.push_str(".gcode.3mf");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_file_names() {
        assert_eq!(clean_file_name("C:\\x\\Benchy (2).gcode.3mf"), "Benchy__2_.gcode.3mf");
        assert_eq!(clean_file_name("barco.3mf"), "barco.gcode.3mf");
        assert_eq!(clean_file_name("ñandú"), "_and_.gcode.3mf");
        assert_eq!(clean_file_name(".."), "nudl.gcode.3mf");
    }

    #[test]
    fn sequence_ids_match_as_text_or_number() {
        assert!(same_seq(Some(&Value::from("12")), 12));
        assert!(same_seq(Some(&Value::from(12)), 12));
        assert!(!same_seq(None, 12));
    }
}
