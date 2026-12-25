//! Bench reader for the PeakTech P 4390 multimeter.
//!
//! Windows reads the meter natively on its COM port; no usbipd attach is
//! needed. See docs/hardware/peaktech-p4390.md.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use bench_dmm::p4390::{FRAME_LEN, Framer, Reading, decode, hex};
use chrono::{SecondsFormat, Utc};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};

const VID: u16 = 0x10c4;
const PID: u16 = 0xea60;
const BACKEND: &str = "peaktech-p4390-usb";
/// The meter sends about two frames a second; three seconds without a valid
/// one means it is off, unplugged, its USB output is off or it is not a P 4390.
const FRAME_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Parser)]
#[command(about = "PeakTech P 4390 multimeter reader (not the P 4390A)")]
struct Cli {
    /// Serial port. Without it, only CP210x ports with --usb-serial are tried.
    #[arg(long, global = true, env = "P4390_PORT")]
    port: Option<String>,
    /// USB serial number of the meter's cable. CP2102N bridges on ESP32 boards
    /// carry unique serials; the PeakTech cable reports this generic one.
    #[arg(long, global = true, default_value = "0001", env = "P4390_USB_SERIAL")]
    usb_serial: String,
    /// JSON output.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List serial ports without opening any.
    Ports,
    /// Open the candidate port and confirm a P 4390 by its frames.
    Probe,
    /// Print one fresh reading.
    Read,
    /// Print decoded readings as they change.
    Watch {
        #[arg(long, default_value_t = 60.0)]
        seconds: f64,
    },
    /// Hex dump of changed raw frames (protocol work).
    Raw {
        #[arg(long, default_value_t = 10.0)]
        seconds: f64,
    },
    /// Record a series into an evidence folder.
    Record {
        #[arg(long, default_value_t = 10.0)]
        seconds: f64,
        /// Short name of the experiment, e.g. b5-dfr0457-vout.
        #[arg(long)]
        label: String,
        /// Red lead contact as confirmed by the person at the bench.
        #[arg(long)]
        from: Option<String>,
        /// Black lead (COM) contact as confirmed by the person at the bench.
        #[arg(long)]
        to: Option<String>,
        /// Acceptance criterion as text, e.g. "VOUT < 0.2 V".
        #[arg(long)]
        criterion: Option<String>,
        /// Walkthrough slug and one-based step, e.g. m11-pump-first-dose:5.
        #[arg(long)]
        step: Option<String>,
        /// Output folder (default local/evidence/p4390/<UTC>-<label>).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Markdown summary of an evidence folder for the docs.
    Report { dir: PathBuf },
    /// Stream readings to Bench Wiring, reconnecting as needed.
    Bridge {
        #[arg(
            long,
            default_value = "http://localhost:8765",
            env = "BENCH_WIRING_URL"
        )]
        url: String,
    },
}

/// Wall-clock time of a frame. This bench tool is its own clock boundary.
fn utc() -> chrono::DateTime<Utc> {
    #[allow(
        clippy::disallowed_methods,
        reason = "a bench tool stamps frames with the host clock"
    )]
    Utc::now()
}

fn now() -> String {
    utc().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Ports that may be opened. An explicit --port is honoured; otherwise only
/// CP210x ports with the cable's USB serial. Nothing else is ever opened, so
/// an ESP32 on its own CP2102N is not reset by DTR/RTS.
fn candidates(cli: &Cli) -> Result<Vec<String>> {
    if let Some(p) = &cli.port {
        return Ok(vec![p.clone()]);
    }
    Ok(serialport::available_ports()?
        .into_iter()
        .filter(|p| matches!(&p.port_type, serialport::SerialPortType::UsbPort(u)
            if u.vid == VID && u.pid == PID && u.serial_number.as_deref() == Some(cli.usb_serial.as_str())))
        .map(|p| p.port_name)
        .collect())
}

/// One open meter connection.
struct Meter {
    port: Box<dyn serialport::SerialPort>,
    name: String,
    framer: Framer,
    last_valid: Instant,
    pending: Vec<[u8; FRAME_LEN]>,
}

/// One received frame with its decode result.
struct Frame {
    at: String,
    raw: [u8; FRAME_LEN],
    reading: Result<Reading, String>,
}

impl Meter {
    fn open(name: &str) -> Result<Self> {
        let mut port = serialport::new(name, 4800)
            .data_bits(serialport::DataBits::Eight)
            .parity(serialport::Parity::None)
            .stop_bits(serialport::StopBits::One)
            .timeout(Duration::from_millis(200))
            .open()
            .with_context(|| format!("cannot open {name} (in use by another program?)"))?;
        // DTR powers the receiver in the cable; RTS is not needed.
        port.write_data_terminal_ready(true)?;
        port.write_request_to_send(false)?;
        Ok(Self {
            port,
            name: name.into(),
            framer: Framer::default(),
            last_valid: Instant::now(),
            pending: Vec::new(),
        })
    }

    /// Next frame, or an error after FRAME_TIMEOUT without a valid one.
    fn next(&mut self) -> Result<Frame> {
        let mut buf = [0u8; 64];
        loop {
            if !self.pending.is_empty() {
                let raw = self.pending.remove(0);
                let reading = decode(&raw).map_err(|e| e.to_string());
                if reading.as_ref().is_ok_and(|r| r.flags.usb) {
                    self.last_valid = Instant::now();
                }
                return Ok(Frame {
                    at: now(),
                    raw,
                    reading,
                });
            }
            if self.last_valid.elapsed() > FRAME_TIMEOUT {
                bail!(
                    "no valid P 4390 frame on {} for {} s",
                    self.name,
                    FRAME_TIMEOUT.as_secs()
                );
            }
            match self.port.read(&mut buf) {
                Ok(n) => self.pending = self.framer.push(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => return Err(e).context("serial read failed (unplugged?)"),
            }
        }
    }

    /// Two consecutive valid frames with the USB flag: this is a P 4390.
    fn confirm(&mut self) -> Result<Reading> {
        let start = Instant::now();
        let mut prev_ok = false;
        while start.elapsed() < FRAME_TIMEOUT * 2 {
            let f = self.next()?;
            match f.reading {
                Ok(r) if r.flags.usb && prev_ok => return Ok(r),
                Ok(r) if r.flags.usb => prev_ok = true,
                _ => prev_ok = false,
            }
        }
        bail!("{} sends no consistent P 4390 frames", self.name)
    }
}

/// Exit code when another bench-dmm already holds the meter.
const BUSY: i32 = 17;

/// One process at a time may own the meter: a second bridge would fight for
/// the port and report it disconnected. The lock is per user, released when
/// the process ends however it ends.
fn lock_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("HOME"))
        .map_or_else(std::env::temp_dir, PathBuf::from);
    base.join("rhizo").join("bench-dmm.lock")
}

fn hold_meter() -> Result<Option<fs::File>> {
    let path = lock_path();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e).context("cannot lock the meter"),
    }
}

/// Finds and confirms the meter.
fn connect(cli: &Cli) -> Result<(Meter, Reading)> {
    let list = candidates(cli)?;
    if list.is_empty() {
        bail!(
            "NOT CONNECTED: no CP210x port with USB serial {} (plug the USB cable into the meter and PC, \
             and switch the meter on; pass --port COMx to name another port)",
            cli.usb_serial
        );
    }
    let mut errors = Vec::new();
    for name in &list {
        match Meter::open(name).and_then(|mut m| m.confirm().map(|r| (m, r))) {
            Ok(found) => return Ok(found),
            Err(e) => errors.push(format!("{name}: {e:#}")),
        }
    }
    bail!(
        "P 4390 not confirmed. {}. Is the meter on and its USB output active?",
        errors.join("; ")
    )
}

fn reading_json(f: &Frame) -> Value {
    json!({
        "at": f.at,
        "frame": hex(&f.raw),
        "reading": f.reading.as_ref().ok(),
        "error": f.reading.as_ref().err(),
    })
}

/// What makes a reading unfit as evidence. Empty means fit.
fn qualifiers(r: &Reading) -> Vec<&'static str> {
    let f = r.flags;
    [
        (f.hold, "HOLD"),
        (f.rel, "REL"),
        (f.min, "MIN"),
        (f.max, "MAX"),
        (f.low_battery, "low battery"),
    ]
    .into_iter()
    .filter_map(|(on, s)| on.then_some(s))
    .collect()
}

fn line(r: &Reading) -> String {
    let q = qualifiers(r);
    format!(
        "{:?} {} {} (derived range {}{}){}",
        r.function,
        r.display,
        r.unit,
        r.derived_range.as_deref().unwrap_or("-"),
        if r.flags.auto { ", AUTO" } else { ", manual" },
        if q.is_empty() {
            String::new()
        } else {
            format!(" [{}]", q.join(", "))
        }
    )
}

fn stats(frames: &[Frame]) -> Value {
    let ok: Vec<&Reading> = frames
        .iter()
        .filter_map(|f| f.reading.as_ref().ok())
        .collect();
    let invalid = frames.len() - ok.len();
    let mut kinds: Vec<(String, String)> = ok
        .iter()
        .map(|r| (format!("{:?}", r.function), r.base_unit.to_string()))
        .collect();
    kinds.sort();
    kinds.dedup();
    let nums: Vec<f64> = ok.iter().filter_map(|r| r.base_value).collect();
    let overload = ok.iter().filter(|r| r.overload).count();
    let mut q: Vec<&str> = ok.iter().flat_map(|r| qualifiers(r)).collect();
    q.sort_unstable();
    q.dedup();
    let one = kinds.len() == 1;
    let mut problems: Vec<String> = q.iter().map(|s| format!("{s} shown")).collect();
    if !one {
        problems.push(format!("{} functions/units in the series", kinds.len()));
    }
    if invalid > 0 {
        problems.push(format!("{invalid} invalid frames"));
    }
    if ok.iter().any(|r| r.flags.auto) && ok.iter().any(|r| !r.flags.auto) {
        problems.push("range mode changed".into());
    }
    let n = nums.len();
    #[allow(clippy::cast_precision_loss)]
    let avg = (n > 0).then(|| nums.iter().sum::<f64>() / n as f64);
    json!({
        "frames": frames.len(),
        "valid": ok.len(),
        "invalid": invalid,
        "overload": overload,
        "numeric": n,
        "function": if one { Some(&kinds[0].0) } else { None },
        "base_unit": if one { Some(&kinds[0].1) } else { None },
        "min": if one { nums.iter().copied().reduce(f64::min) } else { None },
        "max": if one { nums.iter().copied().reduce(f64::max) } else { None },
        "avg": if one { avg } else { None },
        "first": frames.first().map(|f| &f.at),
        "last": frames.last().map(|f| &f.at),
        "qualifiers": q,
        // Fit only as a consistent, unqualified series. Not a pass: the
        // contacts and the physical setup are confirmed by a person.
        "evidence_ok": problems.is_empty() && !ok.is_empty(),
        "problems": problems,
    })
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.into()
    }
}

fn write_csv(path: &Path, frames: &[Frame]) -> Result<()> {
    let mut w = fs::File::create(path)?;
    writeln!(
        w,
        "at_utc,frame_hex,valid,error,function,display,value,unit,base_value,base_unit,overload,derived_range,auto,hold,rel,min,max,low_battery"
    )?;
    for f in frames {
        let opt = |v: Option<f64>| v.map(|x| x.to_string()).unwrap_or_default();
        match &f.reading {
            Ok(r) => writeln!(
                w,
                "{},{},true,,{:?},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                f.at,
                hex(&f.raw),
                r.function,
                csv_field(&r.display),
                opt(r.value),
                r.unit,
                opt(r.base_value),
                r.base_unit,
                r.overload,
                csv_field(r.derived_range.as_deref().unwrap_or("")),
                r.flags.auto,
                r.flags.hold,
                r.flags.rel,
                r.flags.min,
                r.flags.max,
                r.flags.low_battery
            )?,
            Err(e) => writeln!(
                w,
                "{},{},false,{},,,,,,,,,,,,,,",
                f.at,
                hex(&f.raw),
                csv_field(e)
            )?,
        }
    }
    Ok(())
}

fn record(cli: &Cli, seconds: f64, label: &str, meta: &Value, out: Option<PathBuf>) -> Result<i32> {
    if label.is_empty()
        || !label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("--label: letters, digits, - and _ only");
    }
    let (mut m, _) = connect(cli)?;
    let started = now();
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    let mut frames = Vec::new();
    let mut lost = None;
    while Instant::now() < end {
        match m.next() {
            Ok(f) => frames.push(f),
            Err(e) => {
                lost = Some(format!("{e:#}"));
                break;
            }
        }
    }
    // A new folder for every series: an existing one is never written into.
    let dir = match out {
        Some(d) => d,
        None => {
            let base = PathBuf::from("local/evidence/p4390");
            let stem = format!("{}-{label}", utc().format("%Y%m%dT%H%M%SZ"));
            (1..)
                .map(|n| {
                    base.join(if n == 1 {
                        stem.clone()
                    } else {
                        format!("{stem}-{n}")
                    })
                })
                .find(|d| !d.exists())
                .unwrap_or_else(|| base.join(stem))
        }
    };
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir(&dir).with_context(|| {
        format!(
            "{} exists or cannot be created; records are never overwritten",
            dir.display()
        )
    })?;
    write_csv(&dir.join("readings.csv"), &frames)?;
    let mut st = stats(&frames);
    if let Some(e) = &lost {
        st["evidence_ok"] = json!(false);
        if let Some(p) = st["problems"].as_array_mut() {
            p.push(json!(format!("connection lost: {e}")));
        }
    }
    let metadata = json!({
        "schema": "rhizo-p4390-series/1",
        "backend": BACKEND,
        "instrument": {"model": "PeakTech P 4390", "interface": "USB (CP2102, 4800 8N1, DTR high)", "port": m.name},
        "label": label,
        "started_at": started,
        "finished_at": now(),
        "requested_seconds": seconds,
        "points": {"from": meta["from"], "to": meta["to"], "confirmed_by": "person at the bench (CLI arguments)"},
        "walkthrough_step": meta["step"],
        "criterion": meta["criterion"],
        // complete: ran for the requested time; interrupted: the meter was lost.
        "status": if lost.is_some() { "interrupted" } else { "complete" },
        "end": lost.as_deref().unwrap_or("requested duration reached"),
        "stats": st,
        "verdict": "not evaluated: a person compares the series with the criterion and the confirmed setup",
        "files": ["readings.csv"],
    });
    fs::write(
        dir.join("metadata.json"),
        serde_json::to_string_pretty(&metadata)? + "\n",
    )?;
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &json!({"evidence_directory": dir, "metadata": metadata})
            )?
        );
    } else {
        println!("{} frames, stats {st}", frames.len());
        println!("Evidence: {}", dir.display());
    }
    Ok(if lost.is_some() { 22 } else { 0 })
}

fn report(dir: &Path) -> Result<()> {
    let m: Value = serde_json::from_str(&fs::read_to_string(dir.join("metadata.json"))?)?;
    let csv = fs::read_to_string(dir.join("readings.csv"))?;
    let s = &m["stats"];
    let v = |x: &Value| {
        if x.is_null() {
            "-".to_string()
        } else {
            x.to_string().trim_matches('"').to_string()
        }
    };
    let unit = v(&s["base_unit"]);
    println!("#### {} ({})\n", v(&m["label"]), v(&m["started_at"]));
    println!("| Field | Value |\n| --- | --- |");
    for (k, x) in [
        ("Instrument", m["instrument"]["model"].clone()),
        ("Interface", m["instrument"]["interface"].clone()),
        (
            "Time (UTC)",
            json!(format!(
                "{} - {}",
                v(&m["started_at"]),
                v(&m["finished_at"])
            )),
        ),
        ("Function", s["function"].clone()),
        ("Red lead", m["points"]["from"].clone()),
        ("COM", m["points"]["to"].clone()),
        ("Walkthrough step", m["walkthrough_step"].clone()),
        ("Criterion", m["criterion"].clone()),
        (
            "Frames (valid / invalid / OL)",
            json!(format!(
                "{} / {} / {}",
                v(&s["valid"]),
                v(&s["invalid"]),
                v(&s["overload"])
            )),
        ),
        (
            "Min / avg / max",
            json!(format!(
                "{} / {} / {} {unit}",
                v(&s["min"]),
                v(&s["avg"]),
                v(&s["max"])
            )),
        ),
        ("Qualifiers", s["qualifiers"].clone()),
        (
            "Evidence usable",
            json!(format!("{} {}", v(&s["evidence_ok"]), v(&s["problems"]))),
        ),
        (
            "Series status",
            json!(format!("{} ({})", v(&m["status"]), v(&m["end"]))),
        ),
        ("Verdict", m["verdict"].clone()),
        ("Raw data", json!(format!("`{}`", dir.display()))),
    ] {
        println!("| {k} | {} |", v(&x).replace('|', "\\|"));
    }
    println!("\nFirst raw frames:\n\n```text");
    for l in csv.lines().skip(1).take(3) {
        println!("{l}");
    }
    println!("```");
    Ok(())
}

/// Every post doubles as the bridge's heartbeat for Bench Wiring.
fn post(client: &reqwest::blocking::Client, url: &str, body: &Value) -> bool {
    let mut body = body.clone();
    body["bridge"] = json!({"pid": std::process::id(), "version": env!("CARGO_PKG_VERSION")});
    client
        .post(format!("{url}/api/instruments/p4390/readings"))
        .json(&body)
        .send()
        .is_ok_and(|r| r.status().is_success())
}

/// Endless: connect, push every frame, push a status on loss, retry.
fn bridge(cli: &Cli, url: &str) -> Result<()> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()?;
    let mut warned = false;
    loop {
        match connect(cli) {
            Ok((mut m, _)) => {
                eprintln!("{} connected on {}", now(), m.name);
                post(
                    &client,
                    url,
                    &json!({"status": "connected", "port": m.name, "at": now()}),
                );
                let mut last = [0u8; FRAME_LEN];
                loop {
                    match m.next() {
                        Ok(f) => {
                            // A log line per change, for protocol checks.
                            if f.raw != last {
                                let text = f
                                    .reading
                                    .as_ref()
                                    .map_or_else(|e| format!("INVALID ({e})"), line);
                                println!("{} {} {text}", f.at, hex(&f.raw));
                                last = f.raw;
                            }
                            let mut body = reading_json(&f);
                            body["port"] = json!(m.name);
                            if !post(&client, url, &body) && !warned {
                                eprintln!(
                                    "{} Bench Wiring at {url} does not accept readings",
                                    now()
                                );
                                warned = true;
                            }
                        }
                        Err(e) => {
                            eprintln!("{} lost: {e:#}", now());
                            post(
                                &client,
                                url,
                                &json!({"status": "disconnected", "reason": format!("{e:#}"), "at": now()}),
                            );
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                post(
                    &client,
                    url,
                    &json!({"status": "disconnected", "reason": format!("{e:#}"), "at": now()}),
                );
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn run(cli: &Cli) -> Result<i32> {
    // Held until run returns; only Ports and Report leave the port alone.
    let _lock = if matches!(cli.cmd, Cmd::Ports | Cmd::Report { .. }) {
        None
    } else if let Some(lock) = hold_meter()? {
        Some(lock)
    } else {
        let msg = format!(
            "BUSY: another bench-dmm holds the meter ({}). While the bridge runs, read through \
             Bench Wiring: GET http://localhost:8765/api/instruments/p4390/current",
            lock_path().display()
        );
        if cli.json {
            println!("{}", json!({"status": "BUSY", "message": msg}));
        } else {
            eprintln!("{msg}");
        }
        return Ok(BUSY);
    };
    match &cli.cmd {
        Cmd::Ports => {
            let mut out = Vec::new();
            for p in serialport::available_ports()? {
                let (usb, candidate) = match &p.port_type {
                    serialport::SerialPortType::UsbPort(u) => (
                        Some(
                            json!({"vid": format!("{:04x}", u.vid), "pid": format!("{:04x}", u.pid),
                            "serial": u.serial_number, "product": u.product}),
                        ),
                        u.vid == VID
                            && u.pid == PID
                            && u.serial_number.as_deref() == Some(cli.usb_serial.as_str()),
                    ),
                    _ => (None, false),
                };
                out.push(json!({"port": p.port_name, "usb": usb, "candidate": candidate}));
            }
            println!("{}", serde_json::to_string_pretty(&out)?);
        }
        Cmd::Probe | Cmd::Read => match connect(cli) {
            Ok((m, r)) => {
                let body = json!({"status": "READY", "backend": BACKEND, "port": m.name, "at": now(),
                    "reading": r, "qualifiers": qualifiers(&r)});
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&body)?);
                } else {
                    println!("READY {}: {}", m.name, line(&r));
                }
            }
            Err(e) => {
                let nc = e.to_string().starts_with("NOT CONNECTED");
                if cli.json {
                    let status = if nc { "NOT CONNECTED" } else { "NO DATA" };
                    println!(
                        "{}",
                        serde_json::to_string_pretty(
                            &json!({"status": status, "message": format!("{e:#}")})
                        )?
                    );
                } else {
                    eprintln!("{e:#}");
                }
                return Ok(if nc { 11 } else { 22 });
            }
        },
        Cmd::Watch { seconds } | Cmd::Raw { seconds } => {
            let raw = matches!(cli.cmd, Cmd::Raw { .. });
            let (mut m, _) = connect(cli)?;
            let end = Instant::now() + Duration::from_secs_f64(*seconds);
            let mut last = String::new();
            while Instant::now() < end {
                let f = m.next()?;
                let text = if raw {
                    hex(&f.raw)
                } else if cli.json {
                    reading_json(&f).to_string()
                } else {
                    f.reading
                        .as_ref()
                        .map_or_else(|e| format!("INVALID {} ({e})", hex(&f.raw)), line)
                };
                if text != last {
                    println!("{} {text}", f.at);
                    last = text;
                }
            }
        }
        Cmd::Record {
            seconds,
            label,
            from,
            to,
            criterion,
            step,
            out,
        } => {
            let meta = json!({"from": from, "to": to, "criterion": criterion, "step": step});
            return record(cli, *seconds, label, &meta, out.clone());
        }
        Cmd::Report { dir } => report(dir)?,
        Cmd::Bridge { url } => bridge(cli, url)?,
    }
    Ok(0)
}

fn main() {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::exit(21);
        }
    }
}
