use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::sys::O_NONBLOCK;

/// The value of every row of `TABLE`, in its order; a switch holds 1.0 for on and 0.0 for off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings(pub [f64; 20]);

/// The rows of `TABLE`, by setting name.
pub const POINTER_TRACKING: usize = 0;
pub const POINTER_RATE_RATIO: usize = 1;
pub const POINTER_DPI: usize = 2;
pub const POINTER_SCALE: usize = 3;
pub const POINTER_FLAT_FACTOR: usize = 4;
pub const FRESH_GUARD_MS: usize = 5;
pub const FRESH_GUARD_MM: usize = 6;
pub const CONTACT_DOWN_SIZE: usize = 7;
pub const CONTACT_UP_SIZE: usize = 8;
pub const REJECT_PALM_SIZE: usize = 9;
pub const LIFT_HOLD_SIZE: usize = 10;
pub const LIFT_HOLD_PRESSURE: usize = 11;
pub const BUTTON_FREEZE_FINGERS: usize = 12;
pub const PAD_FLIP: usize = 13;
pub const COAST_USE: usize = 14;
pub const COAST_TIME_CONSTANT_MS: usize = 15;
pub const COAST_LAUNCH_SPEED: usize = 16;
pub const COAST_END_SPEED: usize = 17;
pub const COAST_PAUSE_MS: usize = 18;
pub const COAST_REST_MS: usize = 19;

/// Name, default, range (None for a switch: on or off), meaning.
pub type Row = (&'static str, &'static str, Option<(f64, f64)>, &'static str);

/// The rows of §11.2, in order.
pub const TABLE: [Row; 20] = [
    ("pointer.tracking", "0.6875", Some((0.125, 3.0)), "Apple acceleration index (§9.1)"),
    ("pointer.rate_ratio", "1.0", Some((0.25, 2.0)), "`k` of §9.2"),
    ("pointer.dpi", "96", Some((48.0, 384.0)), "output pixels per inch of accelerated motion"),
    ("pointer.scale", "1.0", Some((0.2, 4.0)), "overall pointer speed factor"),
    (
        "pointer.flat_factor",
        "1.0",
        Some((0.005, 2.0)),
        "the compositor's flat-profile factor for `mt2d surface`: 1 + its pointer-speed setting (§8.4)",
    ),
    (
        "fresh.guard_ms",
        "200",
        Some((0.0, 2000.0)),
        "a new touch moves exactly as the finger does for this long (§8.7); 0 = off",
    ),
    ("fresh.guard_mm", "1.6", Some((0.5, 10.0)), "… or until it has moved this far from where it landed"),
    (
        "contact.down_size",
        "20",
        Some((0.0, 1020.0)),
        "size at which a contact becomes a touch (§7.3); 0 = every contact is a touch",
    ),
    ("contact.up_size", "10", Some((0.0, 1020.0)), "size below which a touch ends"),
    ("reject.palm_size", "900", Some((0.0, 1020.0)), "size above which a contact is a palm; 0 = none"),
    ("lift.hold_size", "0", Some((0.0, 1020.0)), "hold a contact still while its size is below this (§7.4); 0 = off"),
    ("lift.hold_pressure", "0", Some((0.0, 253.0)), "hold a contact still while its pressure is below this; 0 = off"),
    (
        "button.freeze_fingers",
        "off",
        None,
        "hold the fingers that were down when the button was pressed, while it is held (§7.4)",
    ),
    ("pad.flip", "off", None, "the trackpad lies turned by 180° (§7.1)"),
    ("coast.use", "on", None, "coast after a two-finger scroll"),
    ("coast.time_constant_ms", "500", Some((100.0, 2000.0)), "`τ`"),
    ("coast.launch_speed", "40", Some((10.0, 300.0)), "slowest speed (mm/s) that starts a coast"),
    ("coast.end_speed", "3", Some((1.0, 30.0)), "a coast ends below this speed (mm/s)"),
    (
        "coast.pause_ms",
        "60",
        Some((20.0, 250.0)),
        "longest pause before lift that still coasts; longest time one finger may trail the other",
    ),
    ("coast.rest_ms", "120", Some((0.0, 500.0)), "rest before the ghosts lift"),
];

/// At most this many bytes and lines of a settings file are read (§11.1).
const MAX_BYTES: usize = 64 * 1024;
const MAX_LINES: usize = 1000;

/// Built by assigning every default of `TABLE`.
impl Default for Settings {
    fn default() -> Settings {
        let mut settings = Settings([0.0; 20]);
        for (name, default, ..) in TABLE {
            if let Err(error) = settings.assign(name, default) {
                panic!("settings table row {name}: {error}");
            }
        }
        settings
    }
}

impl Settings {
    /// Ok(Some(warning)) when the value was clamped.
    pub fn assign(&mut self, name: &str, value: &str) -> Result<Option<String>, String> {
        let Some(row) = TABLE.iter().position(|row| row.0 == name) else {
            return Err(format!("unknown setting {name:?}"));
        };
        let Some((low, high)) = TABLE[row].2 else {
            self.0[row] = match value {
                "on" => 1.0,
                "off" => 0.0,
                _ => return Err(format!("{name} takes on or off, not {value:?}")),
            };
            return Ok(None);
        };
        let Some(number) = parse_number(value) else {
            return Err(format!("{name} takes a decimal number, not {value:?}"));
        };
        let clamped = number.clamp(low, high);
        self.0[row] = clamped;
        Ok((clamped != number).then(|| format!("{name} = {value} is outside {low} – {high}; set to {clamped}")))
    }
}

/// Optional sign, digits, optional fraction (§11.1).
fn parse_number(text: &str) -> Option<f64> {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (unsigned, None),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || fraction.is_some_and(|part| !digits(part)) {
        return None;
    }
    text.parse().ok()
}

/// Settings and warnings (§11.1). Bytes beyond `MAX_BYTES` are cut after the last complete line within the limit;
/// invalid UTF-8 becomes U+FFFD, so the line holding it draws a warning instead of stopping the read.
pub fn read_bytes(mut bytes: &[u8]) -> (Settings, Vec<String>) {
    let cut = bytes.len() > MAX_BYTES;
    if cut {
        bytes = &bytes[..bytes[..MAX_BYTES].iter().rposition(|&b| b == b'\n').map_or(0, |at| at + 1)];
    }
    let text = String::from_utf8_lossy(bytes);
    let mut settings = Settings::default();
    let mut warnings = Vec::new();
    for (index, line) in text.lines().take(MAX_LINES).enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let number = index + 1;
        let Some((name, value)) = line.split_once('=') else {
            warnings.push(format!("line {number}: expected \"name = value\""));
            continue;
        };
        let value = value.split('#').next().unwrap_or_default().trim();
        match settings.assign(name.trim(), value) {
            Ok(None) => {}
            Ok(Some(warning)) | Err(warning) => warnings.push(format!("line {number}: {warning}")),
        }
    }
    if cut || text.lines().nth(MAX_LINES).is_some() {
        warnings.push(format!(
            "the file is longer than {} KiB or {MAX_LINES} lines; the rest is ignored",
            MAX_BYTES / 1024
        ));
    }
    let down = settings.0[CONTACT_DOWN_SIZE];
    if settings.0[CONTACT_UP_SIZE] > down {
        settings.0[CONTACT_UP_SIZE] = down;
        warnings.push(format!("contact.up_size is larger than contact.down_size; set to {down}"));
    }
    (settings, warnings)
}

/// Missing file: defaults, no warning.
pub fn read_file(path: &Path) -> io::Result<(Settings, Vec<String>)> {
    // Nonblocking, and the type checked on the opened descriptor: a FIFO or device must not stall the loop.
    let file = match std::fs::File::options().read(true).custom_flags(O_NONBLOCK).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((Settings::default(), Vec::new())),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    Ok(read_bytes(&bytes))
}

/// §11.4
pub fn template() -> String {
    let mut text = String::from("# mt2d settings (SPEC §11). Every line below shows the default.\n");
    text.push_str("# Change a value, or delete a line to keep its default.\n");
    for (name, default, range, meaning) in TABLE {
        let range = range.map_or_else(|| "on / off".to_owned(), |(low, high)| format!("{low} – {high}"));
        text.push_str(&format!("# {meaning} [{range}]\n{name} = {default}\n"));
    }
    text
}

/// §11.1. With neither variable set the path is empty: it names no file, so reading it gives the defaults.
pub fn file_path() -> PathBuf {
    let set = |value: Option<std::ffi::OsString>| value.filter(|value| !value.is_empty()).map(PathBuf::from);
    if let Some(base) = set(std::env::var_os("XDG_CONFIG_HOME")) {
        base.join("mt2d/mt2d.conf")
    } else if let Some(home) = set(std::env::var_os("HOME")) {
        home.join(".config/mt2d/mt2d.conf")
    } else {
        PathBuf::new()
    }
}
