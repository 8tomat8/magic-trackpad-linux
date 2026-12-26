use std::fs;
use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::coast::Coast;
use crate::codes::{ABS_MT_POSITION_X, BUS_USB};
use crate::mirror::Mirror;
use crate::pad::{Link, LinkError, Pad};
use crate::settings::{self, Settings};
use crate::sys::{block_urgent, monotonic, take_urgent};
use crate::uinput;

pub const VENDOR_USB: u16 = 0x05AC;
pub const VENDOR_BLUETOOTH: u16 = 0x004C;
pub const PRODUCT: u16 = 0x0265;

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub node: PathBuf,
    pub name: String,
    pub bus: u16,
    pub vendor: u16,
    pub product: u16,
    pub interface_protocol: Option<u8>,
    pub usable: bool,
}

/// Every matching event node below `sysfs` ("/sys" in production), ascending; `usable` per §12.2.
pub fn candidates(sysfs: &Path) -> Vec<Candidate> {
    let class = sysfs.join("class/input");
    let Ok(entries) = fs::read_dir(&class) else {
        return Vec::new();
    };
    let mut numbers: Vec<u32> = entries
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.strip_prefix("event")?.parse().ok())
        .collect();
    numbers.sort_unstable();
    numbers
        .into_iter()
        .filter_map(|n| candidate(&class.join(format!("event{n}/device")), n))
        .collect()
}

/// §5.7: `None` for an unreadable or malformed entry and for one that does not match.
fn candidate(base: &Path, n: u32) -> Option<Candidate> {
    let text = |name: &str| fs::read_to_string(base.join(name)).ok();
    let hex16 = |name: &str| u16::from_str_radix(text(name)?.trim_end_matches('\n'), 16).ok();
    let vendor = hex16("id/vendor")?;
    let product = hex16("id/product")?;
    if !matches!(vendor, VENDOR_USB | VENDOR_BLUETOOTH) || product != PRODUCT {
        return None;
    }
    let bus = hex16("id/bustype")?;
    let abs = text("capabilities/abs")?;
    let low = u64::from_str_radix(abs.split_ascii_whitespace().last()?, 16).ok()?;
    if low & 1 << ABS_MT_POSITION_X == 0 {
        return None;
    }
    let name = text("name")?.trim_end_matches('\n').to_owned();
    let interface_protocol = text("device/../bInterfaceProtocol")
        .and_then(|p| u8::from_str_radix(p.trim_end_matches('\n'), 16).ok());
    Some(Candidate {
        node: PathBuf::from(format!("/dev/input/event{n}")),
        name,
        bus,
        vendor,
        product,
        interface_protocol,
        usable: bus != BUS_USB || interface_protocol == Some(2),
    })
}

/// §12.5
pub fn notify(text: &str) {
    let Some(value) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let target = match value.as_bytes() {
        [b'/', ..] => SocketAddr::from_pathname(&value),
        [b'@', name @ ..] => SocketAddr::from_abstract_name(name),
        _ => return,
    };
    // Non-blocking: a receiver that stopped reading must not stall the loop that holds the grab (§12.1, SR-13).
    if let (Ok(target), Ok(socket)) = (target, UnixDatagram::unbound())
        && socket.set_nonblocking(true).is_ok()
    {
        let _ = socket.send_to_addr(text.as_bytes(), &target);
    }
}

/// One diagnostic line (§12.6).
pub fn log(text: &str) {
    eprintln!("mt2d: {}", printable(text));
}

/// `text` with its control characters escaped: untrusted text (paths, device names) stays on its line and cannot
/// steer the terminal (§12.6).
fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// Reads the settings file, logging each warning or the read error; with the number of warnings.
pub fn load(config: &Path) -> Option<(Settings, usize)> {
    match settings::read_file(config) {
        Ok((loaded, warnings)) => {
            for warning in &warnings {
                log(&format!("{}: {warning}", config.display()));
            }
            Some((loaded, warnings.len()))
        }
        Err(e) => {
            log(&format!("cannot read {}: {e}", config.display()));
            None
        }
    }
}

/// What §11.3 compares: modification time and length; `None` = missing.
fn stamp(config: &Path) -> Option<(Option<SystemTime>, u64)> {
    fs::metadata(config).ok().map(|m| (m.modified().ok(), m.len()))
}

/// §12.2, §12.3: a link to the first usable node, or `None`; each distinct failure is logged once.
fn connect(failures: &mut Vec<String>) -> Option<(Link<Pad>, PathBuf)> {
    let node = candidates(Path::new("/sys")).into_iter().find(|c| c.usable)?.node;
    match Pad::open(&node).and_then(Link::open) {
        Ok(link) => Some((link, node)),
        Err(e) => {
            let message = format!("cannot link {}: {e}", node.display());
            if !failures.contains(&message) {
                log(&message);
                failures.push(message);
            }
            None
        }
    }
}

/// §12.1 step 5: seconds from a fresh clock reading until `next`, at most 500 ms.
pub fn wait_until(next: f64) -> f64 {
    (next - monotonic()).clamp(0.0, 0.5)
}

/// §12.1; returns only with the fatal error.
pub fn run(config: &Path) -> io::Result<()> {
    block_urgent();
    let (tuned, warnings) = load(config).unwrap_or_else(|| (Settings::default(), 0));
    let mut seen = stamp(config);
    let device = uinput::create()
        .map_err(|e| io::Error::new(e.kind(), format!("cannot create the virtual device: {e}")))?;
    let mut sink = Coast::new(&tuned, device);
    let mut mirror = Mirror::new(&tuned);
    log(&format!("virtual device created; settings file {}; {warnings} warnings", config.display()));
    notify("READY=1");

    let mut link: Option<(Link<Pad>, PathBuf)> = None;
    let mut failures = Vec::new();
    let start = monotonic();
    let (mut last_watchdog, mut last_check, mut last_scan) = (start, start, f64::NEG_INFINITY);
    loop {
        let now = monotonic();
        if now - last_watchdog >= 1.0 {
            notify("WATCHDOG=1");
            last_watchdog = now;
        }
        if now - last_check >= 0.5 {
            last_check = now;
            let current = stamp(config);
            if current != seen {
                seen = current;
                if let Some((loaded, _)) = load(config) {
                    mirror.retune(&loaded);
                    sink.retune(&loaded);
                }
            }
        }
        if link.is_none() && now - last_scan >= 1.0 {
            last_scan = now;
            link = connect(&mut failures);
            if let Some((_, node)) = &link {
                log(&format!("linked {}", node.display()));
            }
        }

        let mut next = (last_watchdog + 1.0).min(last_check + 0.5);
        if link.is_none() {
            next = next.min(last_scan + 1.0);
        }
        if let Some(wake) = sink.wake_at() {
            next = next.min(wake);
        }
        let wait = wait_until(next);
        let readable = match &link {
            Some((l, _)) => l.pad.wait((wait * 1000.0).ceil() as i32),
            None => {
                std::thread::sleep(Duration::from_secs_f64(wait));
                Ok(false)
            }
        };
        // §12.7: taken after the wait, whatever it returned, and before the pad is read.
        if take_urgent() {
            sink.halt(monotonic());
            sink.fault()?;
        }
        let outcome = match (&mut link, readable) {
            (Some((l, _)), Ok(true)) => l.pump(&mut mirror, &mut sink),
            (Some((l, _)), Err(e)) => Err(l.fail(e)),
            _ => Ok(()),
        };
        match outcome {
            Ok(()) => {}
            Err(LinkError::Fatal(e)) => return Err(e),
            Err(LinkError::Unplugged) => {
                if let Some((l, node)) = link.take() {
                    log(&format!("unlinked {}", node.display()));
                    l.close(monotonic(), &mut mirror, &mut sink);
                    sink.fault()?;
                }
            }
        }

        let now = monotonic();
        if sink.wake_at().is_some_and(|wake| wake <= now) {
            sink.on_timer(now);
            sink.fault()?;
        }
    }
}

/// §13
pub fn check(sysfs: &Path, config: &Path) -> bool {
    let mut all = true;
    let mut line = |ok: bool, text: &str| {
        println!("{} {}", if ok { "ok  " } else { "FAIL" }, printable(text));
        all &= ok;
    };
    line(sysfs.join("module/hid_magicmouse").exists(), "kernel module hid_magicmouse present");
    let found = candidates(sysfs);
    let used = found.iter().find(|c| c.usable).map(|c| c.node.as_path());
    for c in &found {
        let protocol = c.interface_protocol.map_or_else(|| "none".to_owned(), |p| format!("{p:02x}"));
        let role = if Some(c.node.as_path()) == used { "used" } else { "not used" };
        line(true, &format!("node {} ({}), interface protocol {protocol}: {role}", c.node.display(), c.name));
    }
    match used {
        None => line(false, "no usable trackpad node"),
        Some(node) => match Pad::open(node) {
            Ok(_) => line(true, &format!("{} opens for reading", node.display())),
            Err(e) => line(false, &format!("{} cannot be opened for reading: {e}", node.display())),
        },
    }
    line(Path::new(uinput::NODE).exists(), "uinput node exists");
    match settings::read_file(config) {
        Ok((_, warnings)) => {
            for warning in &warnings {
                println!("     {}", printable(warning));
            }
            line(warnings.is_empty(), &format!("settings file {}: {} warnings", config.display(), warnings.len()));
        }
        Err(e) => line(false, &format!("settings file {}: {e}", config.display())),
    }
    all
}
