//! hid-probe: lists HID devices and records their reports, to add battery support for a
//! new device to Battery Tray. See README.md next to Cargo.toml.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use hidapi::{DeviceInfo, HidApi, HidDevice};

mod windevices;

const USAGE: &str = "\
hid-probe: find out how a HID device reports its battery.

Usage:
  hid-probe                          List all HID devices, then every other USB device
                                     and the paired Bluetooth devices.
  hid-probe <VID>[:<PID>]            List the device's collections and record their
                                     input reports.
  hid-probe <VID>:<PID> --send <N> <bytes>
                                     Write an output report to collection [N], then
                                     record the replies.
  hid-probe <VID>:<PID> --feature <N> <report ID>
                                     Read a feature report from collection [N].

Options:
  --seconds <S>   How long to record reports (default 10).
  --out <file>    Where to save the output (default hid-probe.txt).

IDs and bytes are hexadecimal: 046D:C53F, --send 2 10 FF 00 1A.
The first byte of a report is its report ID (00 if the device doesn't use IDs).";

struct Args {
    vid: Option<u16>,
    pid: Option<u16>,
    send: Option<(usize, Vec<u8>)>,
    feature: Option<(usize, u8)>,
    seconds: u64,
    out: String,
}

fn hex_byte(s: &str) -> Result<u8, String> {
    u8::from_str_radix(s.trim_start_matches("0x"), 16).map_err(|_| format!("not a hex byte: {s}"))
}

fn parse_args(raw: &[String]) -> Result<Args, String> {
    let mut a = Args { vid: None, pid: None, send: None, feature: None, seconds: 10, out: "hid-probe.txt".into() };
    let mut it = raw.iter().peekable();
    let index = |v: Option<&String>| -> Result<usize, String> {
        v.ok_or("missing collection number")?.trim_matches(['[', ']']).parse().map_err(|_| "bad collection number".to_string())
    };
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" | "/?" => return Err(String::new()),
            "--seconds" => a.seconds = it.next().and_then(|v| v.parse().ok()).ok_or("--seconds needs a number")?,
            "--out" => a.out = it.next().ok_or("--out needs a file name")?.clone(),
            "--send" => {
                let n = index(it.next())?;
                let mut bytes = Vec::new();
                while let Some(b) = it.peek().filter(|b| !b.starts_with("--")) {
                    // "10 FF 00" or "10FF00"
                    let b = b.replace([' ', ',', '-'], "");
                    for i in (0..b.len()).step_by(2) {
                        bytes.push(hex_byte(b.get(i..i + 2).ok_or("odd number of hex digits")?)?);
                    }
                    it.next();
                }
                if bytes.is_empty() {
                    return Err("--send needs the report bytes".into());
                }
                a.send = Some((n, bytes));
            }
            "--feature" => {
                let n = index(it.next())?;
                let id = hex_byte(it.next().ok_or("--feature needs a report ID")?)?;
                a.feature = Some((n, id));
            }
            id if a.vid.is_none() => {
                let (v, p) = id.split_once(':').map_or((id, None), |(v, p)| (v, Some(p)));
                a.vid = Some(u16::from_str_radix(v.trim_start_matches("0x"), 16).map_err(|_| format!("bad vendor ID: {v}"))?);
                if let Some(p) = p {
                    a.pid = Some(u16::from_str_radix(p.trim_start_matches("0x"), 16).map_err(|_| format!("bad product ID: {p}"))?);
                }
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if (a.send.is_some() || a.feature.is_some()) && a.pid.is_none() {
        return Err("--send and --feature need VID:PID".into());
    }
    Ok(a)
}

fn describe(i: usize, d: &DeviceInfo) -> String {
    let vendor_specific = if d.usage_page() >= 0xFF00 { "  <- vendor-specific" } else { "" };
    format!(
        "[{i}] {:04X}:{:04X} interface {:>2}  usage page {:04X} usage {:04X}  {:?} {:?}{vendor_specific}",
        d.vendor_id(),
        d.product_id(),
        d.interface_number(),
        d.usage_page(),
        d.usage(),
        d.manufacturer_string().unwrap_or(""),
        d.product_string().unwrap_or(""),
    )
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

/// Every HID device, grouped by vendor and product.
fn list_all(api: &HidApi, out: &mut String) {
    let mut infos: Vec<&DeviceInfo> = api.device_list().collect();
    infos.sort_by_key(|d| (d.vendor_id(), d.product_id(), d.interface_number(), d.usage_page(), d.usage()));
    infos.dedup_by_key(|d| (d.vendor_id(), d.product_id(), d.interface_number(), d.usage_page(), d.usage()));
    let _ = writeln!(out, "HID devices ({} collections):\n", infos.len());
    let mut last = None;
    for d in infos {
        let id = (d.vendor_id(), d.product_id());
        if last != Some(id) {
            let _ = writeln!(
                out,
                "{:04X}:{:04X}  {} {}",
                id.0,
                id.1,
                d.manufacturer_string().unwrap_or(""),
                d.product_string().unwrap_or("")
            );
            last = Some(id);
        }
        let vs = if d.usage_page() >= 0xFF00 { "  <- vendor-specific" } else { "" };
        let _ = writeln!(out, "    interface {:>2}  usage page {:04X} usage {:04X}{vs}", d.interface_number(), d.usage_page(), d.usage());
    }
    out.push_str(
        "\nNext: run hid-probe <VID>:<PID> for your device to record its reports.\n\
         A device whose collections are all standard (no vendor-specific page) usually\n\
         can't report its battery to the PC.\n",
    );
}


/// Reports read from one collection before moving on to the next.
const READS_PER_ROUND: usize = 32;

/// Records input reports from all `devs` for `secs` seconds: the first 6 of each kind
/// (collection, report ID, third byte), with a count of the rest.
fn record(devs: &[(usize, HidDevice)], secs: u64, out: &mut String) {
    let _ = writeln!(out, "\nInput reports over {secs} s (first 6 of each kind, up to 64 bytes):");
    let end = Instant::now() + Duration::from_secs(secs);
    let mut kinds: Vec<((usize, u8, u8), u32)> = Vec::new();
    let mut buf = [0u8; 256];
    while Instant::now() < end {
        for (i, dev) in devs {
            // A controller reports all the time: a bounded number per round, so one
            // collection can't keep the others (and the clock) from being checked.
            for _ in 0..READS_PER_ROUND {
                let Ok(n) = dev.read_timeout(&mut buf, 5) else { break };
                if n == 0 {
                    break;
                }
                let key = (*i, buf[0], buf.get(2).copied().unwrap_or(0));
                let count = match kinds.iter_mut().find(|k| k.0 == key) {
                    Some(k) => {
                        k.1 += 1;
                        k.1
                    }
                    None => {
                        kinds.push((key, 1));
                        1
                    }
                };
                if count <= 6 {
                    let _ = writeln!(out, "[{i}] {n:>3} bytes: {}", hex(&buf[..n.min(64)]));
                }
            }
        }
    }
    if kinds.is_empty() {
        out.push_str("(none: try using the device, plugging it in or unplugging it during the recording)\n");
    } else {
        out.push_str("\nCounts:\n");
        for ((i, id, b2), n) in kinds {
            let _ = writeln!(out, "[{i}] report {id:02X}, byte 2 = {b2:02X}: {n}");
        }
    }
}

/// Writes `bytes` as an output report. Windows only accepts a collection's exact report
/// length, so shorter reports are padded with 00 to common lengths until one is taken.
fn send(dev: &HidDevice, bytes: &[u8]) -> String {
    let mut last = None;
    for len in [bytes.len(), 7, 8, 9, 17, 20, 21, 32, 33, 64, 65] {
        if len < bytes.len() {
            continue;
        }
        let mut msg = bytes.to_vec();
        msg.resize(len, 0);
        match dev.write(&msg) {
            Ok(n) if len == bytes.len() => return format!("written ({n} bytes)\n"),
            Ok(n) => return format!("written ({n} bytes, padded with 00)\n"),
            Err(e) => last = Some(e),
        }
    }
    format!("write failed: {}\n", last.map_or(String::new(), |e| e.to_string()))
}

fn run(a: &Args) -> String {
    let mut out = format!("hid-probe {}\n\n", env!("CARGO_PKG_VERSION"));
    let api = match HidApi::new() {
        Ok(api) => api,
        Err(e) => return out + &format!("Couldn't start HID: {e}\n"),
    };
    let Some(vid) = a.vid else {
        list_all(&api, &mut out);
        let hid: Vec<(u16, u16)> = api.device_list().map(|d| (d.vendor_id(), d.product_id())).collect();
        windevices::list(&hid, &mut out);
        return out;
    };
    let mut infos: Vec<DeviceInfo> = api
        .device_list()
        .filter(|d| d.vendor_id() == vid && a.pid.is_none_or(|p| d.product_id() == p))
        .cloned()
        .collect();
    infos.sort_by_key(|d| (d.product_id(), d.interface_number(), d.usage_page(), d.usage()));
    infos.dedup_by(|x, y| x.path() == y.path());
    if infos.is_empty() {
        return out + "No matching HID device found. Is it plugged in and switched on? Run hid-probe without arguments to list all devices.\n";
    }
    out.push_str("Collections:\n");
    let mut devs = Vec::new();
    for (i, d) in infos.iter().enumerate() {
        out += &describe(i, d);
        match d.open_device(&api) {
            Ok(dev) => {
                out.push('\n');
                devs.push((i, dev));
            }
            // Windows keeps keyboards and mice to itself: their collections can't be read.
            Err(_) => out.push_str("  (can't open: in use by Windows)\n"),
        }
    }
    let dev = |n: usize| devs.iter().find(|(i, _)| *i == n).map(|(_, d)| d);

    if let Some((n, id)) = a.feature {
        let _ = writeln!(out, "\nFeature report {id:02X} from [{n}]:");
        let mut buf = [0u8; 256];
        buf[0] = id;
        match dev(n).map(|d| d.get_feature_report(&mut buf)) {
            None => out.push_str("collection not open\n"),
            Some(Ok(len)) => out += &format!("{len} bytes: {}\n", hex(&buf[..len])),
            Some(Err(e)) => out += &format!("failed: {e}\n"),
        }
    }
    if let Some((n, bytes)) = &a.send {
        let _ = writeln!(out, "\nSent to [{n}]: {}", hex(bytes));
        match dev(*n) {
            None => out.push_str("collection not open\n"),
            Some(d) => out += &send(d, bytes),
        }
    }
    eprintln!("Recording reports for {} s...", a.seconds);
    record(&devs, a.seconds, &mut out);
    out
}

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw) {
        Ok(a) => a,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("{e}\n");
            }
            println!("{USAGE}");
            std::process::exit(if e.is_empty() { 0 } else { 2 });
        }
    };
    let out = run(&args);
    print!("{out}");
    match std::fs::write(&args.out, &out) {
        Ok(()) => {
            let path = std::fs::canonicalize(&args.out).unwrap_or(args.out.clone().into());
            println!("\nSaved to {}", path.display().to_string().trim_start_matches(r"\\?\"));
        }
        Err(e) => eprintln!("\nCouldn't save {}: {e}", args.out),
    }
    // Started by double-click: keep the window open.
    if raw.is_empty() {
        println!("\nPress Enter to close.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}
