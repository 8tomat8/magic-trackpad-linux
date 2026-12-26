use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::coast::Coast;
use crate::codes::{
    ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_PRESSURE, ABS_MT_SLOT, ABS_MT_TOUCH_MAJOR, ABS_MT_TOUCH_MINOR,
    ABS_MT_TRACKING_ID, BTN_LEFT, EV_ABS, EV_KEY, EV_SYN, SYN_DROPPED, SYN_REPORT,
};
use crate::mirror::{Mirror, SurfaceFrame};
use crate::sys::{self, AxisRange, EBADF, EIO, ENODEV, O_NONBLOCK};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    pub time: f64,
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

pub const EVENT_BYTES: usize = 24;

/// §5.1
pub fn decode(record: &[u8; EVENT_BYTES]) -> Event {
    let i64_at = |at: usize| i64::from_ne_bytes(record[at..at + 8].try_into().unwrap());
    let u16_at = |at: usize| u16::from_ne_bytes([record[at], record[at + 1]]);
    Event {
        // Division by an exact 1e6 keeps whole microsecond fractions exact.
        time: i64_at(0) as f64 + i64_at(8) as f64 / 1e6,
        kind: u16_at(16),
        code: u16_at(18),
        value: i32::from_ne_bytes(record[20..24].try_into().unwrap()),
    }
}

/// §5.1; time 0.0 = both fields zero
pub fn encode(time: f64, kind: u16, code: u16, value: i32) -> [u8; EVENT_BYTES] {
    // Zero, negative and NaN times all leave the stamping to the kernel.
    let (mut seconds, mut micros) = (0i64, 0i64);
    if time > 0.0 {
        seconds = time.floor() as i64;
        micros = ((time - time.floor()) * 1e6).round() as i64;
        if micros >= 1_000_000 {
            seconds += 1;
            micros -= 1_000_000;
        }
    }
    let mut record = [0u8; EVENT_BYTES];
    record[0..8].copy_from_slice(&seconds.to_ne_bytes());
    record[8..16].copy_from_slice(&micros.to_ne_bytes());
    record[16..18].copy_from_slice(&kind.to_ne_bytes());
    record[18..20].copy_from_slice(&code.to_ne_bytes());
    record[20..24].copy_from_slice(&value.to_ne_bytes());
    record
}

/// The slot cap of §7.2.
pub const MAX_SLOTS: usize = 16;
/// The axes a slot carries (§5.5), in the order of a `Slot`.
const SLOT_AXES: [u16; 6] =
    [ABS_MT_TRACKING_ID, ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_PRESSURE, ABS_MT_TOUCH_MAJOR, ABS_MT_TOUCH_MINOR];
/// Kernel-side state of one slot, raw: tracking id (negative = empty), x, y, pressure, touch major, touch minor.
pub type Slot = [i32; 6];
const EMPTY: Slot = [-1, 0, 0, 0, 0, 0];

/// Complete kernel-side touch state (§5.5).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub selected: i32,
    pub button: bool,
    pub slots: Vec<Slot>,
}

/// What the service needs from the trackpad. `Pad` is the real one; tests supply their own.
pub trait PadSource {
    fn axis(&self, axis: u16) -> io::Result<AxisRange>;
    fn snapshot(&self, slots: usize) -> io::Result<Snapshot>;
    fn set_grab(&mut self, on: bool) -> io::Result<()>;
    /// Appends pending events (bounded as in §12.1); "nothing pending" is Ok.
    fn read(&mut self, into: &mut Vec<Event>) -> io::Result<()>;
}

/// Bounds of one `read` call (§12.1, SR-10).
const READS: usize = 16;
const RECORDS: usize = 64;

pub struct Pad {
    file: File,
}

impl Pad {
    /// Read-only, non-blocking, monotonic clock.
    pub fn open(node: &Path) -> io::Result<Pad> {
        let file = File::options().read(true).custom_flags(O_NONBLOCK).open(node)?;
        // If the clock cannot be switched the node is not used; dropping `file` closes it.
        sys::select_monotonic(file.as_fd())?;
        Ok(Pad { file })
    }

    pub fn wait(&self, timeout_ms: i32) -> io::Result<bool> {
        sys::wait_readable(self.file.as_fd(), timeout_ms)
    }
}

impl PadSource for Pad {
    fn axis(&self, axis: u16) -> io::Result<AxisRange> {
        sys::axis_range(self.file.as_fd(), axis)
    }

    /// The selected slot, then each axis of `SLOT_AXES` in order, then the button.
    fn snapshot(&self, slots: usize) -> io::Result<Snapshot> {
        let fd = self.file.as_fd();
        let selected = sys::axis_range(fd, ABS_MT_SLOT)?.value;
        let mut rows = vec![EMPTY; slots];
        for (k, &axis) in SLOT_AXES.iter().enumerate() {
            for (row, value) in rows.iter_mut().zip(sys::slot_values(fd, axis, slots)?) {
                row[k] = value;
            }
        }
        Ok(Snapshot { selected, button: sys::key_is_down(fd, BTN_LEFT)?, slots: rows })
    }

    fn set_grab(&mut self, on: bool) -> io::Result<()> {
        sys::grab(self.file.as_fd(), on)
    }

    fn read(&mut self, into: &mut Vec<Event>) -> io::Result<()> {
        let mut buf = [0u8; RECORDS * EVENT_BYTES];
        for _ in 0..READS {
            let n = match self.file.read(&mut buf) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            // A trailing partial record cannot come from evdev; it is ignored (SR-9).
            into.extend(buf[..n].as_chunks::<EVENT_BYTES>().0.iter().map(decode));
            if n < buf.len() {
                return Ok(());
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum LinkError {
    Unplugged,
    Fatal(io::Error),
}

/// A linked pad and the kernel-side state its events build (§5.4, §5.5).
pub struct Link<P: PadSource> {
    pub pad: P,
    /// x, y
    axes: [AxisRange; 2],
    button: bool,
    /// One per slot of §7.2.
    slots: Vec<Slot>,
    /// As the device sent it; may lie outside the slots (§7.2).
    selected: i32,
    dropping: bool,
    events: Vec<Event>,
    frame: SurfaceFrame,
}

impl<P: PadSource> Link<P> {
    /// §12.3
    pub fn open(mut pad: P) -> io::Result<Link<P>> {
        let axes = [pad.axis(ABS_MT_POSITION_X)?, pad.axis(ABS_MT_POSITION_Y)?];
        let slots = (i64::from(pad.axis(ABS_MT_SLOT)?.maximum) + 1).clamp(0, MAX_SLOTS as i64) as usize;
        if axes[0].resolution <= 0 || axes[1].resolution <= 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "resolution 0"));
        }
        pad.set_grab(true)?;
        let mut link = Link {
            pad,
            axes,
            button: false,
            slots: vec![EMPTY; slots],
            selected: 0,
            dropping: false,
            events: Vec::new(),
            frame: SurfaceFrame::default(),
        };
        if let Err(e) = link.adopt() {
            let _ = link.pad.set_grab(false);
            return Err(e);
        }
        Ok(link)
    }

    /// §5.5: the read-back replaces the selected slot, the button and the slots.
    fn adopt(&mut self) -> io::Result<()> {
        let count = self.slots.len();
        let snapshot = self.pad.snapshot(count)?;
        (self.selected, self.button, self.slots) = (snapshot.selected, snapshot.button, snapshot.slots);
        self.slots.resize(count, EMPTY);
        Ok(())
    }

    /// §5.4, §5.5: a complete frame goes through the mirror to the coast stage.
    pub fn feed<W: Write>(
        &mut self,
        event: &Event,
        mirror: &mut Mirror,
        coast: &mut Coast<W>,
    ) -> Result<(), LinkError> {
        let report = event.kind == EV_SYN && event.code == SYN_REPORT;
        if self.dropping {
            self.dropping = !report;
            if !report {
                return Ok(());
            }
            self.adopt().map_err(|e| self.fail(e))?;
        } else if !report {
            match (event.kind, event.code) {
                (EV_SYN, SYN_DROPPED) => self.dropping = true,
                (EV_KEY, BTN_LEFT) => self.button = event.value != 0,
                (EV_ABS, ABS_MT_SLOT) => self.selected = event.value,
                (EV_ABS, code) => {
                    let slot = usize::try_from(self.selected).ok().and_then(|s| self.slots.get_mut(s));
                    if let (Some(slot), Some(k)) = (slot, SLOT_AXES.iter().position(|&axis| axis == code)) {
                        slot[k] = event.value;
                    }
                }
                _ => {}
            }
            return Ok(());
        }
        mirror.on_frame(event.time, &self.axes, &self.slots, self.button, &mut self.frame);
        coast.put(&self.frame);
        coast.fault().map_err(|e| {
            let _ = self.pad.set_grab(false);
            LinkError::Fatal(e)
        })
    }

    /// Read, feed all.
    pub fn pump<W: Write>(&mut self, mirror: &mut Mirror, coast: &mut Coast<W>) -> Result<(), LinkError> {
        let mut events = std::mem::take(&mut self.events);
        events.clear();
        let result = match self.pad.read(&mut events) {
            Ok(()) => events.iter().try_for_each(|event| self.feed(event, mirror, coast)),
            Err(e) => Err(self.fail(e)),
        };
        self.events = events;
        result
    }

    /// §8.6, in this order: `mirror.clear()`, `coast.reset(now)`, release the grab.
    pub fn close<W: Write>(mut self, now: f64, mirror: &mut Mirror, coast: &mut Coast<W>) {
        mirror.clear();
        coast.reset(now);
        let _ = self.pad.set_grab(false);
    }

    /// §12.4 for an error of the trackpad: release the grab, then unplugged or fatal.
    pub fn fail(&mut self, e: io::Error) -> LinkError {
        let _ = self.pad.set_grab(false);
        match e.raw_os_error() {
            Some(ENODEV | EIO | EBADF) => LinkError::Unplugged,
            _ => LinkError::Fatal(e),
        }
    }
}
