use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;

use crate::codes::{
    ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_SLOT, ABS_MT_TRACKING_ID, ABS_X, ABS_Y, BTN_LEFT, BTN_TOOL_DOUBLETAP,
    BTN_TOOL_FINGER, BTN_TOOL_QUADTAP, BTN_TOOL_QUINTTAP, BTN_TOOL_TRIPLETAP, BTN_TOUCH, BUS_BLUETOOTH, EV_ABS, EV_KEY,
    EV_SYN, INPUT_PROP_BUTTONPAD, INPUT_PROP_POINTER, SYN_REPORT,
};
use crate::mirror::{SURFACE_MM, SurfaceTouch};
use crate::pad::{MAX_SLOTS, encode};
use crate::sys::{self, AxisRange, Capability, DeviceId, O_NONBLOCK};

pub const NODE: &str = "/dev/uinput";
/// Identity of §6.
const NAME: &str = "mt2d surface";
const VENDOR: u16 = 0x4D54;
const PRODUCT: u16 = 0x0001;
const VERSION: u16 = 1;

const UNITS_PER_MM: f64 = 1000.0;
const MAX_UNITS: i32 = (SURFACE_MM * UNITS_PER_MM) as i32;
const MAX_TRACKING_ID: i32 = 65535;
/// The tool key for one to five touches and more.
const TOOLS: [u16; 5] = [BTN_TOOL_FINGER, BTN_TOOL_DOUBLETAP, BTN_TOOL_TRIPLETAP, BTN_TOOL_QUADTAP, BTN_TOOL_QUINTTAP];
/// The axes of §6, in the order they are declared: code, maximum, resolution.
const AXES: [(u16, i32, i32); 6] = [
    (ABS_X, MAX_UNITS, UNITS_PER_MM as i32),
    (ABS_Y, MAX_UNITS, UNITS_PER_MM as i32),
    (ABS_MT_POSITION_X, MAX_UNITS, UNITS_PER_MM as i32),
    (ABS_MT_POSITION_Y, MAX_UNITS, UNITS_PER_MM as i32),
    (ABS_MT_SLOT, MAX_SLOTS as i32 - 1, 0),
    (ABS_MT_TRACKING_ID, MAX_TRACKING_ID, 0),
];

/// §5.6, §6; the only open of the uinput node and the only place that creates the device (SR-5).
pub fn create() -> io::Result<File> {
    let file = File::options().write(true).custom_flags(O_NONBLOCK).open(NODE)?;
    let fd = file.as_fd();
    sys::uinput_enable(fd, Capability::Event, EV_KEY)?;
    sys::uinput_enable(fd, Capability::Event, EV_ABS)?;
    for key in [BTN_LEFT, BTN_TOUCH].into_iter().chain(TOOLS) {
        sys::uinput_enable(fd, Capability::Key, key)?;
    }
    for (axis, ..) in AXES {
        sys::uinput_enable(fd, Capability::Absolute, axis)?;
    }
    for prop in [INPUT_PROP_POINTER, INPUT_PROP_BUTTONPAD] {
        sys::uinput_enable(fd, Capability::Property, prop)?;
    }
    for (axis, maximum, resolution) in AXES {
        sys::uinput_axis(fd, axis, AxisRange { maximum, resolution, ..AxisRange::default() })?;
    }
    let id = DeviceId { bustype: BUS_BLUETOOTH, vendor: VENDOR, product: PRODUCT, version: VERSION };
    sys::uinput_identity(fd, id, NAME)?;
    sys::uinput_create(fd)?;
    Ok(file)
}

/// A touch as last written to its slot: life and position (x, y) in device units.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Contact {
    life: u32,
    at: [i32; 2],
}

/// mm on the surface → device units: round half away from zero, clamped to the axis.
fn units(mm: f64) -> i32 {
    (mm * UNITS_PER_MM).round().clamp(0.0, f64::from(MAX_UNITS)) as i32
}

/// §6: turns surface frames into reports, each written in one `write`.
#[derive(Default)]
pub struct Encoder {
    slots: [Option<Contact>; MAX_SLOTS],
    last_id: i32,
    button: bool,
    /// ABS_X, ABS_Y as last written.
    abs: [Option<i32>; 2],
    time: f64,
    /// The records of the report being built.
    report: Vec<u8>,
    /// §12.4: the first failed write, until taken; nothing is written after it.
    pub fault: Option<io::Error>,
    failed: bool,
}

impl Encoder {
    /// Writes one frame to `out` as no report, one, or two (a replaced contact). Returns its device time and whether
    /// it made a report (§10.1 "What counts"); after a fault the state goes on and nothing is written.
    pub fn put(&mut self, out: &mut impl Write, time: f64, button: bool, touches: &[SurfaceTouch]) -> (f64, bool) {
        let time = time.max(self.time);
        let mut next = [None; MAX_SLOTS];
        for t in touches {
            next[usize::from(t.slot)] = Some(Contact { life: t.life, at: t.at.map(units) });
        }
        // Replaced contact: first the previous frame without the replaced touches, as a report of its own.
        let mut kept = self.slots;
        let mut replaced = false;
        for (k, n) in kept.iter_mut().zip(&next) {
            if let (Some(a), Some(b)) = (*k, n)
                && a.life != b.life
            {
                *k = None;
                replaced = true;
            }
        }
        let mut reported = replaced && self.report(out, time, &kept, self.button);
        reported |= self.report(out, time, &next, button);
        if reported {
            self.time = time;
        }
        (time, reported)
    }

    /// Steps 1–6 of §6: one report comparing `next` with the state last written; false when nothing is due.
    fn report(&mut self, out: &mut impl Write, time: f64, next: &[Option<Contact>; MAX_SLOTS], button: bool) -> bool {
        self.report.clear();
        let mut event = |kind, code, value| self.report.extend_from_slice(&encode(time, kind, code, value));
        for (slot, (old, new)) in self.slots.iter().zip(next).enumerate() {
            if old.is_some() && new.is_none() {
                event(EV_ABS, ABS_MT_SLOT, slot as i32);
                event(EV_ABS, ABS_MT_TRACKING_ID, -1);
            }
        }
        for (slot, (old, new)) in self.slots.iter().zip(next).enumerate() {
            let Some(new) = new else { continue };
            let due = old.map_or([true; 2], |old| [old.at[0] != new.at[0], old.at[1] != new.at[1]]);
            if old.is_some() && due == [false; 2] {
                continue;
            }
            event(EV_ABS, ABS_MT_SLOT, slot as i32);
            if old.is_none() {
                self.last_id = if self.last_id >= MAX_TRACKING_ID { 1 } else { self.last_id + 1 };
                event(EV_ABS, ABS_MT_TRACKING_ID, self.last_id);
            }
            for ((code, due), value) in [ABS_MT_POSITION_X, ABS_MT_POSITION_Y].into_iter().zip(due).zip(new.at) {
                if due {
                    event(EV_ABS, code, value);
                }
            }
        }
        let before = self.slots.iter().flatten().count();
        let after = next.iter().flatten().count();
        if before != after {
            if let Some(i) = before.checked_sub(1) {
                event(EV_KEY, TOOLS[i.min(4)], 0);
            }
            if let Some(i) = after.checked_sub(1) {
                event(EV_KEY, TOOLS[i.min(4)], 1);
            }
            if (before == 0) != (after == 0) {
                event(EV_KEY, BTN_TOUCH, i32::from(after != 0));
            }
        }
        if let Some(first) = next.iter().flatten().next() {
            for ((code, abs), value) in [ABS_X, ABS_Y].into_iter().zip(&mut self.abs).zip(first.at) {
                if *abs != Some(value) {
                    event(EV_ABS, code, value);
                    *abs = Some(value);
                }
            }
        }
        if button != self.button {
            event(EV_KEY, BTN_LEFT, i32::from(button));
        }
        self.slots = *next;
        self.button = button;
        if self.report.is_empty() {
            return false;
        }
        self.report.extend_from_slice(&encode(time, EV_SYN, SYN_REPORT, 0));
        if !self.failed {
            // An interrupted write is repeated; a short one delivered only part of the report: an error too, never
            // retried. Every error is the fault (§12.4).
            let written = loop {
                match out.write(&self.report) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    written => break written,
                }
            };
            let length = self.report.len();
            let result = written.and_then(|n| {
                if n == length { Ok(()) } else { Err(io::Error::other(format!("short write: {n} of {length} bytes"))) }
            });
            // Reached only while there is no fault.
            self.fault = result.err();
            self.failed = self.fault.is_some();
        }
        true
    }
}
