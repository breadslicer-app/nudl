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
/// `progress(sent, total)` follows the upload, in bytes.
///
/// # Errors
///
/// See [`Error`]. [`Error::Rejected`] when the printer refuses the job.
pub fn send(
    printer: &Printer,
    package: &[u8],
    file_name: &str,
    opts: &JobOptions,
    mut progress: impl FnMut(u64, u64),
) -> Result<Sent, Error> {
    let info = package::plate_info(package)?;
    // A plate of several filaments can only print from the AMS: feed it,
    // slot `i` for filament `i`, unless the caller mapped it.
    let auto;
    let opts = if info.filament_ids.len() > 1 && !opts.use_ams {
        auto = JobOptions {
            use_ams: true,
            ams_mapping: info.ams_mapping(),
            ..opts.clone()
        };
        &auto
    } else {
        opts
    };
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
    let mut pins = Pins {
        ftps: ftp.fingerprint(),
        mqtt: None,
    };
    ftp.store(&remote, package, &mut progress)?;
    ftp.quit();
    let upload_time = started.elapsed();
    std::thread::sleep(opts.after_upload);

    let mut session = Session::open(printer, opts.step_timeout)?;
    pins.mqtt = session.fingerprint.clone();
    let seq = session.next_seq();
    let md5 = if opts.send_md5 { md5_upper(package) } else { String::new() };
    session.request(&commands::project_file(seq, &remote, info.plate, &info.bed_type, &md5, opts), true)?;
    let task = opts.task_name.clone().unwrap_or_else(|| commands::task_name(&remote));
    let confirmation = session.wait_confirmation(seq, &task, &remote, opts.confirm_timeout)?;
    session.close();
    Ok(Sent {
        file: remote,
        plate: info.plate,
        bed_type: info.bed_type,
        confirmation,
        pins,
        upload_time,
    })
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

    fn wait_confirmation(&mut self, seq: u64, task: &str, file: &str, timeout: Duration) -> Result<Confirmation, Error> {
        let mut deadline = Instant::now() + timeout;
        let mut accepted = false;
        let mut status = Status::default();
        while let Some(left) = remaining(deadline) {
            let Some(report) = self.next_report(left)? else {
                break;
            };
            let Some(print) = report.get("print") else {
                continue;
            };
            if print.get("command").and_then(Value::as_str) == Some("project_file")
                && same_seq(print.get("sequence_id"), seq)
            {
                match print.get("result").and_then(Value::as_str).map(str::to_ascii_lowercase).as_deref() {
                    Some("fail" | "failed" | "error") => {
                        return Err(Error::Rejected {
                            reason: print
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or("no reason given")
                                .to_owned(),
                            code: print.get("err_code").and_then(Value::as_i64),
                        });
                    }
                    Some(_) if !accepted => {
                        accepted = true;
                        // Accepted: give it a moment to report the job
                        // starting, which says more.
                        deadline = deadline.min(Instant::now() + ACCEPTED_GRACE);
                    }
                    _ => {}
                }
            }
            status.apply(&report);
            let ours = status.task_name.as_deref() == Some(task)
                || status.gcode_file.as_deref().is_some_and(|g| g.ends_with(file));
            if ours && status.state.is_active() {
                return Ok(Confirmation::Started(status.state));
            }
        }
        Ok(if accepted { Confirmation::Accepted } else { Confirmation::Unconfirmed })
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
    latest: Status,
    pins: Pins,
    seq: u64,
    thread: Option<JoinHandle<()>>,
}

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
            ftps: None,
            mqtt: session.fingerprint.clone(),
        };
        let seq = session.next_seq();
        session.request(&commands::pushall(seq), false)?;
        let (cmd_tx, cmd_rx) = mpsc::channel::<Value>();
        let (up_tx, up_rx) = mpsc::channel();
        let (ping_every, silence_limit) = (opts.ping_every, opts.silence_limit);
        let thread = std::thread::Builder::new()
            .name("nudl-printer-monitor".into())
            .spawn(move || watch(session, &cmd_rx, &up_tx, ping_every, silence_limit))?;
        Ok(Self {
            commands: cmd_tx,
            updates: up_rx,
            latest: Status::default(),
            pins,
            seq: seq + 1000,
            thread: Some(thread),
        })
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

/// The monitor's thread: forwards commands, merges reports, keeps the
/// connection alive and gives up on it after `silence_limit` without a word.
fn watch(
    mut session: Session,
    commands: &Receiver<Value>,
    updates: &Sender<Result<Status, Error>>,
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
