//! Golden master: the driver's visible behaviour, recorded from the driver as it is and compared byte for byte.
//!
//! Only `mod adapter` touches the crate. Everything else is plain data: tapes of raw evdev events and the other
//! inputs in, and out what reaches the virtual device (report by report, time in microseconds), the grab calls and
//! the errors; plus settings, command line, discovery, notification and kernel encodings. The records live in
//! `tests/golden/`. They are written only by the ignored test `regenerate`
//! (`./sealed.sh cargo test --offline --locked --test golden -- --ignored regenerate`); a normal run never writes
//! them and, on a difference, leaves the actual text next to the build (`<target>/tmp/golden-actual/`) for `diff`.
//!
//! Not seen here, because it needs a device, a signal, the real clock or a running service:
//! - `mt2d run` itself: its loop timing (watchdog, settings check every 500 ms by mtime and length, scan every 1 s,
//!   the wait), the 16 × 64 read bound, taking SIGURG, its log lines, READY/WATCHDOG in order. The adapter plays the
//!   loop's order (events before timers, halt, reload, unplug), not the loop.
//! - `mt2d check` (never run) and `service::check`.
//! - The virtual device: what `uinput::create` declares (name, ids, bus, keys, axes, properties) and its ioctl
//!   sequence; the short-write and EINTR handling of `uinput::Encoder`. The adapter's device fails at the n-th report
//!   written, but it is a model.
//! - The real pad beyond its open: read-back by ioctl, EVIOCGRAB, partial records, EINTR on read (`src/pad.rs`).
//! - `sys`: the foreign calls, the SIGURG set, `monotonic()`; a stalled notification receiver (tests/cli.rs).
//! - Everything outside the binary: `dist/`, `sealed.sh`, `audit.sh`, release-build properties.

use std::fmt::{self, Write as _};
use std::fs::{self, DirBuilder};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The only part that knows the crate's types. A rewrite of the crate rewrites this module, nothing else.
mod adapter {
    use std::{cell::RefCell, collections::VecDeque, fmt::Write, io, path::Path, rc::Rc};
    use mt2d::{coast::Coast, pad::{self, EVENT_BYTES, Event, Link, LinkError, PadSource, Snapshot}, mirror::Mirror, sys};
    use mt2d::{service, settings::{Row, Settings, TABLE, read_bytes, read_file}};
    use super::{FIXTURE, Op, RECORDS, Snap, report};
    type Log = Rc<RefCell<String>>;
    fn os(errno: i32) -> io::Error { io::Error::from_raw_os_error(errno) }
    #[derive(Clone)]
    struct Pad { axes: [i32; 7], refuse: Option<bool>, snap: Snap, reads: VecDeque<i32>, log: Log }
    impl PadSource for Pad {
        fn axis(&self, axis: u16) -> io::Result<sys::AxisRange> {
            let a = if axis == 0x2f { [0, self.axes[6], 0] } else { self.axes[if axis == 0x36 { 3 } else { 0 }..][..3].try_into().unwrap() };
            Ok(sys::AxisRange { minimum: a[0], maximum: a[1], resolution: a[2], ..Default::default() })
        }
        fn snapshot(&self, _: usize) -> io::Result<Snapshot> {
            let s = &self.snap;
            s.errno.map_or_else(|| Ok(Snapshot { selected: s.sel, button: s.button, slots: s.slots.clone() }), |e| Err(os(e)))
        }
        fn set_grab(&mut self, on: bool) -> io::Result<()> {
            let refused = self.refuse == Some(on);
            writeln!(self.log.borrow_mut(), "grab {}{}", u8::from(on), if refused { " refused" } else { "" }).unwrap();
            if refused { Err(os(16)) } else { Ok(()) }
        }
        fn read(&mut self, _: &mut Vec<Event>) -> io::Result<()> { self.reads.pop_front().map_or(Ok(()), |e| Err(os(e))) }
    }
    /// The device without a device: each write is one report, logged with the time of its records in microseconds.
    /// Write number `fail_at` fails; a report before it in the same frame has been written.
    struct Out { reports: usize, fail_at: usize, log: Log }
    impl io::Write for Out {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.reports += 1;
            if self.reports >= self.fail_at { return Err(os(28)) }
            let events: Vec<_> = buf.as_chunks::<EVENT_BYTES>().0.iter().map(pad::decode).map(|e| (e.kind, e.code, e.value)).collect();
            let word = |at: usize| i64::from_ne_bytes(buf[at..at + 8].try_into().unwrap());
            report(&mut *self.log.borrow_mut(), word(0) * 1_000_000 + word(8), &events);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }
    /// Runs `ops` on a driver started with `settings`; writes everything visible to `out`, each op first if `echo`.
    pub fn drive(settings: &str, ops: &[Op], out: &mut dyn Write, echo: bool) {
        let (log, tuned) = (Log::default(), read_bytes(settings.as_bytes()).0);
        let mut coast = Coast::new(&tuned, Out { reports: 0, fail_at: usize::MAX, log: log.clone() });
        let (mut mirror, mut link, mut late, mut serving) = (Mirror::new(&tuned), None::<Link<Pad>>, 0.0, true);
        let mut pad = Pad { axes: FIXTURE, refuse: None, snap: Snap::default(), reads: VecDeque::new(), log: log.clone() };
        let serve = |coast: &mut Coast<Out>, until: f64, late: f64| (0..100_000).all(|_| coast.wake_at().filter(|t| t + late <= until).map(|t| coast.on_timer(t + late)).is_some()) && panic!("wake_at() stays");
        for (i, op) in ops.iter().enumerate() {
            if echo { super::echo(out, ops, i) }
            let (mut result, mut now) = (Ok(()), 0.0);
            match op {
                Op::Pad(axes, refuse) => (pad.axes, pad.refuse) = (*axes, *refuse),
                Op::Snap(s) => link.as_mut().map_or(&mut pad, |l| &mut l.pad).snap = s.clone(),
                Op::Open => match Link::open(pad.clone()) {
                    Ok(l) => link = Some(l),
                    Err(e) => writeln!(log.borrow_mut(), "open failed: {:?}", e.kind()).unwrap(),
                },
                &Op::Ev(t, kind, code, value) => {
                    if serving { serve(&mut coast, t - 1e-9, late); }
                    if let Some(l) = &mut link { (now, result) = (t, l.feed(&Event { time: t, kind, code, value }, &mut mirror, &mut coast)) }
                }
                &Op::Read(errno, t) => if let Some(l) = &mut link { l.pad.reads.push_back(errno); (now, result) = (t, l.pump(&mut mirror, &mut coast)) },
                &Op::Late(d) => late = d,
                Op::Hold => serving = false,
                &Op::Serve(t) => { serve(&mut coast, t, late); }
                &Op::Timer(t) => { coast.on_timer(t); serving = true }
                &Op::Halt(t) => coast.halt(t),
                Op::Reload(text) => { let s = read_bytes(text.as_bytes()).0; mirror.retune(&s); coast.retune(&s) }
                &Op::Close(t) => if let Some(l) = link.take() { l.close(t, &mut mirror, &mut coast) },
                &Op::Fail(n) => coast.out.fail_at = coast.out.reports + n,
            }
            if let Err(LinkError::Unplugged) = result { writeln!(log.borrow_mut(), "unplugged").unwrap(); link.take().unwrap().close(now, &mut mirror, &mut coast) }
            let fault = match result { Err(LinkError::Fatal(e)) => Some(e), _ => coast.fault().err() };
            if let Some(e) = &fault { writeln!(log.borrow_mut(), "fatal: {:?} {:?}", e.kind(), e.raw_os_error()).unwrap() }
            out.write_str(&log.take()).unwrap();
            if fault.is_some() { return }
        }
    }
    /// Settings from a text or a file: every warning, then the values (or the read error), each named by its row
    /// with '.' as '_', a switch as true or false.
    pub fn settings(text: Option<&str>, path: &Path) -> String {
        let read = text.map_or_else(|| read_file(path), |t| Ok(read_bytes(t.as_bytes())));
        let value = |(row, v): (&Row, f64)| match row.2 { None => format!("{}: {}", row.0.replace('.', "_"), v != 0.0), Some(_) => format!("{}: {v:?}", row.0.replace('.', "_")) };
        let values = |s: Settings| TABLE.iter().zip(s.0).map(value).collect::<Vec<_>>().join(", ");
        read.map_or_else(|e| format!("error: {:?}: {e}\n", e.kind()), |(s, w)| w.iter().map(|w| format!("warning: {w}\n")).collect::<String>() + &format!("Settings {{ {} }}\n", values(s)))
    }
    pub fn discover(root: &Path) -> String { service::candidates(root).iter().map(|c| format!("{c:?}\n")).collect() }
    pub use service::notify;
    pub fn pad_open(path: &Path) -> String { pad::Pad::open(path).map_or_else(|e| format!("{:?} {:?}", e.kind(), e.raw_os_error()), |_| "opened".into()) }
    /// Layout of the kernel structures, request numbers and constants, event records.
    pub fn kernel(out: &mut String) {
        use std::mem::{offset_of as at, size_of as size};
        use sys::{AxisRange as A, DeviceId as D, UinputAxis as X, UinputSetup as U};
        let layout = [size::<A>(), at!(A, value), at!(A, minimum), at!(A, maximum), at!(A, fuzz), at!(A, flat), at!(A, resolution), size::<D>(), at!(D, bustype), at!(D, vendor), at!(D, product), at!(D, version), size::<U>(), at!(U, id), at!(U, name), at!(U, ff_effects_max), size::<X>(), at!(X, code), at!(X, range), pad::EVENT_BYTES];
        let requests: Vec<_> = [sys::EVIOCGRAB, sys::EVIOCSCLOCKID, sys::eviocgkey(sys::KEY_BYTES), sys::UI_DEV_CREATE, sys::UI_DEV_SETUP, sys::UI_ABS_SETUP, sys::UI_SET_EVBIT, sys::UI_SET_KEYBIT, sys::UI_SET_RELBIT, sys::UI_SET_ABSBIT, sys::UI_SET_PROPBIT].into_iter().chain((0..=0x3f).map(sys::eviocgabs)).chain((0..=33).map(|n| sys::eviocgmtslots(4 * n))).collect();
        let constants = [sys::O_NONBLOCK, sys::CLOCK_MONOTONIC, sys::EIO, sys::EBADF, sys::ENODEV, sys::ABS_MAX.into(), sys::KEY_MAX.into(), sys::KEY_BYTES as i32, sys::SIGURG];
        writeln!(out, "layout {layout:?}\nconstants {constants:?}\nrequests {requests:x?}").unwrap();
        for r in RECORDS.iter().map(|&(t, k, c, v)| pad::encode(t, k, c, v)) { let e = pad::decode(&r); writeln!(out, "{r:02x?} = {:?} {} {} {}", e.time, e.kind, e.code, e.value).unwrap() }
    }
}

// ================================================================ plain inputs and their rendering

/// X min, max, resolution; Y min, max, resolution; ABS_MT_SLOT maximum: the trackpad of SPEC §2.
const FIXTURE: [i32; 7] = [-3678, 3934, 47, -2478, 2587, 44, 15];
const START: f64 = 50.0;
const STEP: f64 = 0.008;
const PAD_W: f64 = 7612.0 / 47.0;
const PAD_H: f64 = 5065.0 / 44.0;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const SLOT: u16 = 0x2f;
const TRACKING: u16 = 0x39;
const BUTTON: u16 = 0x110;
const ENODEV: i32 = 19;
const EIO: i32 = 5;
const EBADF: i32 = 9;

/// The kernel's state of the pad as read back after lost events: per slot [id, x, y, pressure, major, minor] in raw units.
#[derive(Clone, Debug, Default)]
struct Snap {
    sel: i32,
    button: bool,
    slots: Vec<[i32; 6]>,
    /// The read-back fails with this error.
    errno: Option<i32>,
}

/// One thing that happens to the driver.
#[derive(Clone, Debug)]
enum Op {
    /// The geometry of the next pad to be opened, and the grab value it refuses.
    Pad([i32; 7], Option<bool>),
    /// What the pad reports when it is read back (at open, and after SYN_DROPPED).
    Snap(Snap),
    /// Link the pad (§12.3).
    Open,
    /// One event read from the pad; timers due before it are served first, unless held.
    Ev(f64, u16, u16, i32),
    /// The pad's next read fails with this errno, at this time (§12.4).
    Read(i32, f64),
    /// Every timer from now on is served this late.
    Late(f64),
    /// No timer is served until the next `Timer`.
    Hold,
    /// Serve every timer due up to this time.
    Serve(f64),
    /// One timer call at exactly this time, whatever is due; serving resumes.
    Timer(f64),
    /// The halt signal is taken at this time (§12.7).
    Halt(f64),
    /// The settings file now reads this.
    Reload(String),
    /// The trackpad disappears at this time (§8.6).
    Close(f64),
    /// The n-th report written to the device from now on fails (§12.4); nothing is written after it.
    Fail(usize),
}

fn name(kind: u16, code: u16) -> Option<&'static str> {
    Some(match (kind, code) {
        (0, 0) => ".",
        (0, 3) => "DROP",
        (1, 0x110) => "L",
        (1, 0x14a) => "T",
        (1, 0x145) => "f1",
        (1, 0x14d) => "f2",
        (1, 0x14e) => "f3",
        (1, 0x14f) => "f4",
        (1, 0x148) => "f5",
        (3, 0) => "X",
        (3, 1) => "Y",
        (3, 0x2f) => "s",
        (3, 0x30) => "maj",
        (3, 0x31) => "min",
        (3, 0x35) => "x",
        (3, 0x36) => "y",
        (3, 0x39) => "id",
        (3, 0x3a) => "p",
        _ => return None,
    })
}

fn event(out: &mut dyn fmt::Write, kind: u16, code: u16, value: i32) {
    match name(kind, code) {
        Some(n @ ("." | "DROP")) if value == 0 => write!(out, " {n}"),
        Some(n) => write!(out, " {n}={value}"),
        None => write!(out, " {kind}:{code}={value}"),
    }
    .unwrap();
}

/// Reports written to the device: one line each, `< seconds.micros events`, the closing SYN_REPORT left out.
fn report(out: &mut dyn fmt::Write, micros: i64, events: &[(u16, u16, i32)]) {
    let mut open = false;
    for &(kind, code, value) in events {
        if !open {
            write!(out, "< {}.{:06}", micros.div_euclid(1_000_000), micros.rem_euclid(1_000_000)).unwrap();
            open = true;
        }
        if (kind, code) == (EV_SYN, 0) {
            out.write_char('\n').unwrap();
            open = false;
        } else {
            event(out, kind, code, value);
        }
    }
    if open {
        out.write_str(" (no SYN_REPORT)\n").unwrap();
    }
}

/// The op before it is done; the events of one time are one line, written at the first of them.
fn echo(out: &mut dyn fmt::Write, ops: &[Op], i: usize) {
    let w = match &ops[i] {
        &Op::Ev(t, ..) => {
            if i > 0 && matches!(ops[i - 1], Op::Ev(p, ..) if p == t) {
                return;
            }
            write!(out, "> {t:.6}").unwrap();
            for op in ops[i..].iter().take_while(|op| matches!(op, Op::Ev(p, ..) if *p == t)) {
                if let &Op::Ev(_, kind, code, value) = op {
                    event(out, kind, code, value);
                }
            }
            writeln!(out)
        }
        Op::Pad(axes, refuse) => writeln!(out, "> pad {axes:?} refuses grab {refuse:?}"),
        Op::Snap(s) => {
            write!(out, "> read-back: slot {}, button {}, error {:?}, slots", s.sel, s.button, s.errno).unwrap();
            for (i, v) in s.slots.iter().enumerate().filter(|(_, v)| **v != [-1, 0, 0, 0, 0, 0]) {
                write!(out, " {i}:{v:?}").unwrap();
            }
            writeln!(out)
        }
        Op::Open => writeln!(out, "> open"),
        Op::Read(errno, t) => writeln!(out, "> read fails with errno {errno} at {t:.6}"),
        Op::Late(d) => writeln!(out, "> timers late by {d}"),
        Op::Hold => writeln!(out, "> timers held"),
        Op::Serve(t) => writeln!(out, "> timers served up to {t:.6}"),
        Op::Timer(t) => writeln!(out, "> timer at {t:.6}"),
        Op::Halt(t) => writeln!(out, "> halt at {t:.6}"),
        Op::Reload(text) => writeln!(out, "> settings reloaded: {text:?}"),
        Op::Close(t) => writeln!(out, "> trackpad gone at {t:.6}"),
        Op::Fail(n) => writeln!(out, "> the device fails at report {n} written from now"),
    };
    w.unwrap();
}

/// FNV-1a, 64 bits.
struct Fnv(u64);

impl fmt::Write for Fnv {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        Ok(())
    }
}

// ================================================================ tapes

fn raw_x(mm: f64) -> i32 {
    FIXTURE[0] + (mm * f64::from(FIXTURE[2])).round() as i32
}

fn raw_y(mm: f64) -> i32 {
    FIXTURE[3] + (mm * f64::from(FIXTURE[5])).round() as i32
}

#[derive(Clone, Copy, Debug)]
struct F {
    slot: u8,
    x: f64,
    y: f64,
    p: i32,
    major: i32,
    minor: i32,
    renew: bool,
}

/// A finger: pressure 95, sizes 400 / 320.
fn f(slot: u8, x: f64, y: f64) -> F {
    F { slot, x, y, p: 95, major: 400, minor: 320, renew: false }
}

impl F {
    fn mv(self, dx: f64, dy: f64) -> F {
        F { x: self.x + dx, y: self.y + dy, ..self }
    }
    fn size(self, major: i32, minor: i32) -> F {
        F { major, minor, ..self }
    }
    fn press(self, p: i32) -> F {
        F { p, ..self }
    }
    fn renewed(self) -> F {
        F { renew: true, ..self }
    }
}

/// Builds the ops of a scenario the way the kernel driver reports contacts (SPEC §16.2 `Tape`).
struct Tape {
    ops: Vec<Op>,
    t: f64,
    down: [Option<(i32, F)>; 16],
    next_id: i32,
    button: bool,
    last: f64,
}

impl Tape {
    fn new() -> Tape {
        Tape { ops: vec![Op::Open], t: START, down: [None; 16], next_id: 1, button: false, last: START }
    }

    fn ev(&mut self, kind: u16, code: u16, value: i32) {
        self.ops.push(Op::Ev(self.t, kind, code, value));
        self.last = self.t;
    }

    fn op(&mut self, op: Op) {
        self.ops.push(op);
    }

    fn put(&mut self, fingers: &[F], button: bool) {
        for slot in 0..16 {
            if self.down[slot].is_some() && !fingers.iter().any(|f| usize::from(f.slot) == slot) {
                self.ev(EV_ABS, SLOT, slot as i32);
                self.ev(EV_ABS, TRACKING, -1);
                self.down[slot] = None;
            }
        }
        for f in fingers {
            let slot = usize::from(f.slot);
            self.ev(EV_ABS, SLOT, slot as i32);
            let id = match self.down[slot] {
                Some((id, _)) if !f.renew => id,
                _ => {
                    let id = self.next_id;
                    self.next_id = id % 65535 + 1;
                    self.ev(EV_ABS, TRACKING, id);
                    id
                }
            };
            self.down[slot] = Some((id, *f));
            self.ev(EV_ABS, 0x30, f.major);
            self.ev(EV_ABS, 0x31, f.minor);
            self.ev(EV_ABS, 0x35, raw_x(f.x));
            self.ev(EV_ABS, 0x36, raw_y(f.y));
            self.ev(EV_ABS, 0x3a, f.p);
        }
        if button != self.button {
            self.ev(EV_KEY, BUTTON, i32::from(button));
            self.button = button;
        }
        self.ev(EV_SYN, 0, 0);
        self.t += STEP;
    }

    fn pause(&mut self, seconds: f64) {
        self.t += seconds;
    }

    /// `frames` frames; frame k puts every finger at its start + k × (dx, dy) / frames. Returns the fingers at their end.
    fn slide(&mut self, start: &[F], dx: f64, dy: f64, frames: usize, button: bool) -> Vec<F> {
        let mut at: Vec<F> = start.iter().map(|f| F { renew: false, ..*f }).collect();
        for k in 1..=frames {
            let (kx, ky) = (dx * k as f64 / frames as f64, dy * k as f64 / frames as f64);
            for (a, f) in at.iter_mut().zip(start) {
                *a = F { renew: false, ..f.mv(kx, ky) };
            }
            self.put(&at, button);
        }
        at
    }

    fn sweep(&mut self, start: &[F], dx: f64, dy: f64, frames: usize) {
        self.put(start, false);
        self.slide(start, dx, dy, frames, false);
        self.put(&[], false);
    }

    /// Moves each finger by its own step, then puts one frame.
    fn step(&mut self, fingers: &mut [F], d: &[(f64, f64)], button: bool) {
        for (f, &(dx, dy)) in fingers.iter_mut().zip(d) {
            *f = F { renew: false, ..f.mv(dx, dy) };
        }
        self.put(fingers, button);
    }

    /// The kernel's state now, as a read-back would give it.
    fn snap(&self) -> Snap {
        let slots = self
            .down
            .iter()
            .map(|d| match d {
                Some((id, f)) => [*id, raw_x(f.x), raw_y(f.y), f.p, f.major, f.minor],
                None => [-1, 0, 0, 0, 0, 0],
            })
            .collect();
        Snap { sel: 0, button: self.button, slots, errno: None }
    }

    /// The ops, with the timers served for `after` seconds after the last event.
    fn done(mut self, after: f64) -> Vec<Op> {
        let end = self.last + after;
        self.ops.push(Op::Serve(end));
        self.ops
    }

    /// Time of the last event.
    fn at(&self) -> f64 {
        self.last
    }
}

// ================================================================ the scenarios of groups M, L and Q

struct Case {
    name: String,
    settings: String,
    ops: Vec<Op>,
}

fn case(name: &str, settings: &str, ops: Vec<Op>) -> Case {
    Case { name: name.to_owned(), settings: settings.to_owned(), ops }
}

/// "Timers run for 4 s after the tape" (SPEC §16.3).
const AFTER: f64 = 4.0;
const GUARD_OFF: &str = "fresh.guard_ms = 0\n";

fn m1_tape() -> Tape {
    let mut t = Tape::new();
    t.sweep(&[f(0, 30.0, 70.0)], 48.0, 0.0, 48);
    t
}

fn m5_tape() -> Tape {
    let mut t = Tape::new();
    let a = f(0, 30.0, 70.0);
    t.put(&[a], false);
    let a = t.slide(&[a], 48.0, 0.0, 48, false)[0];
    let b = f(1, 90.0, 40.0);
    t.put(&[a, b], false);
    t.slide(&[a, b], 0.0, 10.0, 10, false);
    t.put(&[], false);
    t
}

fn m8_tape() -> Tape {
    let mut t = Tape::new();
    let (a, b) = (f(0, 120.0, 90.0), f(1, 30.0, 40.0));
    for i in 0..60 {
        let a = if i < 10 { a.size(950, 700) } else { a };
        if (2..=50).contains(&i) {
            t.put(&[a, b.mv((i - 2) as f64, 0.0)], false);
        } else {
            t.put(&[a], false);
        }
    }
    t.put(&[], false);
    t
}

fn m11_tape(leaving: fn(F) -> F) -> Tape {
    let mut t = Tape::new();
    let a = f(0, 30.0, 70.0);
    t.put(&[a], false);
    let a = t.slide(&[a], 24.0, 0.0, 24, false)[0];
    t.slide(&[leaving(a)], 5.0, 0.0, 5, false);
    t.put(&[], false);
    t
}

fn m13_tape() -> Tape {
    let mut t = Tape::new();
    let (a, b) = (f(0, 40.0, 95.0), f(1, 100.0, 40.0));
    t.put(&[a], false);
    t.put(&[a], true);
    t.put(&[a, b], true);
    let mut ab = [a, b];
    for _ in 0..36 {
        t.step(&mut ab, &[(0.0, 0.0), (1.0, 0.0)], true);
    }
    t.put(&ab, false);
    for _ in 0..5 {
        t.step(&mut ab, &[(0.0, -1.0), (0.0, 0.0)], false);
    }
    t.put(&[], false);
    t
}

fn m18_tape() -> Tape {
    let mut t = Tape::new();
    let a = f(0, 30.0, 70.0);
    t.put(&[a], false);
    for k in 1..=8 {
        t.pause(0.008);
        t.put(&[a.mv(0.0, 0.25 * f64::from(k))], false);
    }
    t.put(&[], false);
    t
}

fn group_m() -> Vec<Case> {
    let mut out = Vec::new();
    let mut add = |name: &str, settings: &str, t: Tape| out.push(case(name, settings, t.done(AFTER)));
    add("M1 one finger at (30, 70), sweep (48, 0) in 48 frames", GUARD_OFF, m1_tape());
    let mut t = Tape::new();
    t.sweep(&[f(0, 30.0, 70.0)], 48.0, 0.0, 480);
    add("M2 the same sweep in 480 frames", GUARD_OFF, t);
    add("M3a M1 with pointer.flat_factor = 2", "fresh.guard_ms = 0\npointer.flat_factor = 2\n", m1_tape());
    add("M3b M1 with pointer.dpi = 120, pointer.scale = 2", "fresh.guard_ms = 0\npointer.dpi = 120\npointer.scale = 2\n", m1_tape());
    let mut t = Tape::new();
    t.sweep(&[f(0, 52.0, 30.0), f(1, 74.0, 30.0)], 0.0, 32.0, 32);
    add("M4 two fingers at (52, 30) and (74, 30), sweep (0, 32) in 32 frames", GUARD_OFF, t);
    add("M5 a second finger takes the shared offset", GUARD_OFF, m5_tape());
    let mut t = m5_tape();
    t.put(&[f(0, 30.0, 70.0)], false);
    t.put(&[], false);
    add("M6 M5, then a finger lands at (30, 70)", GUARD_OFF, t);
    let mut t = Tape::new();
    for (major, minor) in [(8, 8), (24, 16), (12, 12), (9, 9)] {
        for _ in 0..3 {
            t.put(&[f(0, 60.0, 50.0).size(major, minor)], false);
        }
    }
    t.put(&[], false);
    add("M7 touch by size", GUARD_OFF, t);
    add("M8 a palm never appears", GUARD_OFF, m8_tape());
    add("M9 M8 with reject.palm_size = 0", "fresh.guard_ms = 0\nreject.palm_size = 0\n", m8_tape());
    add("M10 M1 with pad.flip = on", "fresh.guard_ms = 0\npad.flip = on\n", m1_tape());
    add("M11 lift.hold_size = 30", "fresh.guard_ms = 0\nlift.hold_size = 30\n", m11_tape(|a| a.size(24, 24)));
    add("M12 lift.hold_pressure = 30", "fresh.guard_ms = 0\nlift.hold_pressure = 30\n", m11_tape(|a| a.press(10)));
    add("M13 button.freeze_fingers = on", "fresh.guard_ms = 0\nbutton.freeze_fingers = on\n", m13_tape());
    add("M14 M13 with the setting off", GUARD_OFF, m13_tape());
    let mut t = Tape::new();
    let a = f(0, 20.0, 60.0);
    t.put(&[a], false);
    t.slide(&[a], 50.0, 0.0, 5, false);
    t.put(&[], false);
    add("M15 the limiter", GUARD_OFF, t);
    let mut t = Tape::new();
    for _ in 0..3 {
        t.put(&[f(0, 60.0, 50.0)], true);
    }
    let now = t.t;
    t.op(Op::Close(now));
    add("M16 a finger down with the button held, then the trackpad is gone", GUARD_OFF, t);
    add("M18 a slow first movement passes the tap distance as the finger does", "", m18_tape());
    add("M19 M18 with fresh.guard_ms = 0", GUARD_OFF, m18_tape());
    let mut t = Tape::new();
    let a = f(0, 30.0, 70.0);
    for _ in 0..27 {
        t.put(&[a], false);
    }
    t.slide(&[a], 0.0, 1.0, 4, false);
    t.put(&[], false);
    add("M20 the guard ends by time", "", t);
    add("M21 M1 with the default settings", "", m1_tape());
    let mut t = Tape::new();
    for k in 1..=7 {
        let a = f(0, 60.0, 50.0);
        t.put(&[if k == 4 { a.renewed() } else { a }], false);
    }
    t.put(&[], false);
    add("M22 a renewed contact gets a new life", GUARD_OFF, t);
    let mut t = Tape::new();
    let mut a = [f(0, 30.0, 70.0)];
    t.put(&a, false);
    for dy in [0.25, 0.25, 0.25, 0.25, 0.25, 3.0, 1.0] {
        t.step(&mut a, &[(0.0, dy)], false);
    }
    t.put(&[], false);
    add("M23 the report that crosses the guard distance passes whole", "", t);
    let mut t = Tape::new();
    let mut a = [f(0, 30.0, 70.0)];
    t.put(&a, false);
    t.put(&a, true);
    for _ in 0..4 {
        t.step(&mut a, &[(0.0, 0.25)], true);
    }
    t.put(&a, false);
    t.put(&[], false);
    add("M24 a press ends freshness", "", t);
    let mut t = Tape::new();
    let (a, b) = (f(0, 40.0, 95.0), f(1, 100.0, 40.0));
    t.put(&[a], false);
    t.put(&[a], true);
    t.put(&[a, b], true);
    let mut ab = [a, b];
    for _ in 0..4 {
        t.step(&mut ab, &[(0.0, 0.0), (0.0, 0.25)], true);
    }
    t.put(&ab, false);
    t.put(&[], false);
    add("M25 a finger that lands after the press is never fresh", "button.freeze_fingers = on\n", t);
    out
}

/// A snapshot of 16 empty slots with these slots set: (slot, id, finger).
fn snap_with(sel: i32, button: bool, set: &[(usize, i32, F)]) -> Snap {
    let mut s = Snap { sel, button, slots: vec![[-1, 0, 0, 0, 0, 0]; 16], errno: None };
    for &(slot, id, f) in set {
        s.slots[slot] = [id, raw_x(f.x), raw_y(f.y), f.p, f.major, f.minor];
    }
    s
}

fn group_l() -> Vec<Case> {
    let mut out = Vec::new();
    let mut add = |name: &str, ops: Vec<Op>| out.push(case(name, "", ops));
    let mut t = Tape::new();
    t.put(&[f(0, 30.0, 70.0), f(1, 90.0, 40.0)], false);
    add("L1 slot 0 and slot 1 down, SYN_REPORT", t.done(AFTER));
    let mut t = Tape::new();
    t.put(&[f(0, 30.0, 70.0)], false);
    t.ev(EV_ABS, SLOT, 40);
    t.ev(EV_ABS, 0x35, raw_x(100.0));
    t.ev(EV_ABS, 0x36, raw_y(10.0));
    t.ev(EV_SYN, 0, 0);
    add("L2 a slot out of range is ignored", t.done(AFTER));
    let mut t = Tape::new();
    for (kind, code, value) in [(EV_SYN, 3, 0), (EV_ABS, SLOT, 1), (EV_ABS, TRACKING, 5), (EV_ABS, 0x35, raw_x(50.0)), (EV_ABS, 0x36, raw_y(50.0)), (EV_KEY, BUTTON, 1), (EV_SYN, 0, 0)] {
        t.ev(kind, code, value);
    }
    add("L3 dropped events are discarded until the report", t.done(AFTER));
    let mut t = Tape::new();
    t.put(&[f(0, 30.0, 50.0), f(1, 60.0, 50.0)], false);
    t.ev(EV_ABS, SLOT, 0);
    t.ev(EV_ABS, 0x35, raw_x(31.0));
    t.ev(EV_SYN, 0, 0);
    t.pause(STEP);
    t.ev(EV_SYN, 3, 0);
    t.op(Op::Snap(snap_with(1, false, &[(0, 1, f(0, 41.0, 50.0)), (1, 2, f(1, 82.0, 50.0))])));
    t.pause(STEP);
    t.ev(EV_SYN, 0, 0);
    t.pause(STEP);
    t.ev(EV_ABS, 0x35, raw_x(90.0));
    t.ev(EV_SYN, 0, 0);
    add("L4 the read-back replaces the selected slot", t.done(AFTER));
    let mut t = Tape::new();
    t.ev(EV_SYN, 3, 0);
    t.op(Op::Snap(snap_with(0, true, &[])));
    t.ev(EV_SYN, 0, 0);
    add("L5 the read-back takes the button", t.done(AFTER));
    let mut ops = vec![Op::Snap(snap_with(0, false, &[(0, 7, f(0, 60.0, 50.0))])), Op::Open];
    ops.extend([Op::Ev(START, EV_SYN, 0, 0), Op::Close(START + STEP), Op::Serve(START + AFTER)]);
    add("L6 open reads back and grabs", ops);
    add("L7 a refused grab fails open", vec![Op::Pad(FIXTURE, Some(true)), Op::Open, Op::Ev(START, EV_SYN, 0, 0)]);
    let mut t = Tape::new();
    t.op(Op::Fail(1));
    t.put(&[f(0, 60.0, 50.0)], false);
    add("L8 a device fault is fatal and releases the grab", t.done(AFTER));
    let mut t = Tape::new();
    t.op(Op::Fail(3));
    for k in 0..3 {
        t.put(&[f(0, 60.0 + f64::from(k), 50.0)], false);
    }
    add("L9 a device fault on the third frame", t.done(AFTER));
    for errno in [ENODEV, EIO] {
        let mut t = Tape::new();
        t.put(&[f(0, 60.0, 50.0)], false);
        let now = t.t;
        t.op(Op::Read(errno, now));
        add(&format!("L10 the next read fails with errno {errno}"), t.done(AFTER));
    }
    let mut t = Tape::new();
    t.put(&[f(0, 60.0, 50.0)], false);
    let now = t.t;
    t.op(Op::Read(22, now));
    add("L11 the next read fails with error 22", t.done(AFTER));
    let snap = snap_with(0, false, &[(3, 10, f(3, 60.0, 50.0)), (4, 11, f(4, 100.0, 50.0).size(9, 9))]);
    add("L12 read-back sizes decide the touches", vec![Op::Snap(snap), Op::Open, Op::Ev(START, EV_SYN, 0, 0), Op::Serve(START + AFTER)]);
    let mut t = Tape::new();
    t.put(&[f(0, 60.0, 50.0)], false);
    t.put(&[f(0, 60.0, 50.0)], false);
    t.ev(EV_SYN, 3, 0);
    t.op(Op::Snap(snap_with(0, false, &[(0, 9, f(0, 60.0, 50.0))])));
    t.ev(EV_SYN, 0, 0);
    add("L13 the read-back holds another tracking id at the same place", t.done(AFTER));
    let mut zero = FIXTURE;
    zero[5] = 0;
    add("L+ a resolution of 0: open fails", vec![Op::Pad(zero, None), Op::Open, Op::Ev(START, EV_SYN, 0, 0)]);
    for max in [40, 3, -1] {
        let mut axes = FIXTURE;
        axes[6] = max;
        let mut t = Tape::new();
        t.ops.insert(0, Op::Pad(axes, None));
        t.put(&[f(0, 30.0, 70.0), f(3, 60.0, 50.0), f(15, 90.0, 40.0)], false);
        t.ev(EV_ABS, SLOT, 20);
        t.ev(EV_ABS, TRACKING, 77);
        t.ev(EV_ABS, 0x35, raw_x(100.0));
        t.ev(EV_ABS, 0x36, raw_y(50.0));
        t.ev(EV_SYN, 0, 0);
        add(&format!("L+ ABS_MT_SLOT maximum {max}: slots beyond the count are ignored"), t.done(AFTER));
    }
    let failing = Snap { errno: Some(EIO), ..Snap::default() };
    add("L+ the read-back fails at open", vec![Op::Snap(failing), Op::Open, Op::Ev(START, EV_SYN, 0, 0)]);
    for errno in [ENODEV, 22] {
        let mut t = Tape::new();
        t.put(&[f(0, 60.0, 50.0)], false);
        t.op(Op::Snap(Snap { errno: Some(errno), ..Snap::default() }));
        t.ev(EV_SYN, 3, 0);
        t.ev(EV_SYN, 0, 0);
        add(&format!("L+ the read-back after lost events fails with errno {errno}"), t.done(AFTER));
    }
    let mut t = Tape::new();
    t.put(&[f(0, 60.0, 50.0)], false);
    let now = t.t;
    t.op(Op::Read(EBADF, now));
    t.op(Op::Open);
    t.put(&[f(0, 60.0, 50.0)], false);
    add("L+ the next read fails with EBADF, then the pad is linked again", t.done(AFTER));
    let mut t = Tape::new();
    t.put(&[f(0, 60.0, 50.0)], false);
    t.op(Op::Fail(2));
    t.put(&[f(0, 60.0, 50.0).renewed()], false);
    add("L+ a fault between the two reports of one frame (a renewed contact)", t.done(AFTER));
    out
}

/// More than 65535 touches, one after another: the device's tracking ids wrap to 1 (SPEC §6).
fn wrap_golden() -> String {
    let mut t = Tape::new();
    for k in 0..65_540 {
        t.put(&[f(0, 30.0 + f64::from(k % 7), 70.0)], false);
        t.put(&[], false);
    }
    let mut out = String::new();
    adapter::drive("", &t.done(AFTER), &mut out, false);
    let mut hash = Fnv(0xcbf2_9ce4_8422_2325);
    hash.write_str(&out).unwrap();
    let mut shown = format!("65540 touches; {} lines written, hash {:016x}; the reports from tracking id 65533 on:\n", out.lines().count(), hash.0);
    let from = out.find(" id=65533 ").and_then(|at| out[..at].rfind('\n')).map_or(0, |at| at + 1);
    shown.push_str(&out[from..]);
    shown
}

/// `Pad::open` on files that are no evdev node: the read-only open, then the clock request (SPEC §5).
fn pad_golden() -> String {
    let dir = Scratch::new("pad");
    let file = dir.file("file", "not an event node");
    std::os::unix::fs::symlink(&file, dir.0.join("link")).unwrap();
    let mut out = String::new();
    for (title, path) in [("missing", dir.0.join("absent")), ("a regular file", file), ("a directory", dir.0.clone()), ("a symbolic link to a file", dir.0.join("link"))] {
        writeln!(out, "{title}: {}", adapter::pad_open(&path)).unwrap();
    }
    out
}

fn m4_fingers() -> [F; 2] {
    [f(0, 52.0, 30.0), f(1, 74.0, 30.0)]
}

/// M4's sweep without its frame with no finger; returns the fingers at their end.
fn m4_open(t: &mut Tape) -> Vec<F> {
    let start = m4_fingers();
    t.put(&start, false);
    t.slide(&start, 0.0, 32.0, 32, false)
}

fn m4() -> Tape {
    let mut t = Tape::new();
    t.sweep(&m4_fingers(), 0.0, 32.0, 32);
    t
}

/// Two fingers land at `a` and `b`, make `steps` together (one frame each), and lift.
fn pair_tape(a: (f64, f64), b: (f64, f64), steps: &[[(f64, f64); 2]]) -> Tape {
    let mut t = Tape::new();
    let mut fs = [f(0, a.0, a.1), f(1, b.0, b.1)];
    t.put(&fs, false);
    for d in steps {
        t.step(&mut fs, d, false);
    }
    t.put(&[], false);
    t
}

fn trailing(skip: usize) -> Tape {
    let steps: Vec<[(f64, f64); 2]> = (1..=32).map(|k| [(0.0, 1.0), (0.0, if k <= skip { 0.0 } else { 1.0 })]).collect();
    pair_tape((52.0, 30.0), (74.0, 30.0), &steps)
}

fn q25_moves(t: &mut Tape, sideways: bool) -> Vec<F> {
    let side = if sideways { 2.0 } else { 0.0 };
    let mut fs = m4_fingers();
    t.put(&fs, false);
    for k in 1..=6 {
        let (a, b) = (if k == 1 { -side } else { 0.0 }, if k == 2 { side } else { 0.0 });
        t.step(&mut fs, &[(a, 2.0), (b, 2.0)], false);
    }
    for _ in 0..8 {
        t.step(&mut fs, &[(0.0, -1.0); 2], false);
    }
    fs.to_vec()
}

fn q35(sideways: bool) -> Tape {
    let mut t = m4();
    t.op(Op::Hold);
    t.pause(0.048 - STEP);
    let land = t.t;
    t.op(Op::Timer(land + 0.400));
    let mut fs = m4_fingers();
    t.put(&fs, false);
    t.step(&mut fs, &[(0.0, 2.0); 2], false);
    for _ in 0..14 {
        t.put(&fs, false);
    }
    t.pause(land + 0.408 - t.t);
    t.step(&mut fs, &[(0.0, 2.0); 2], false);
    for _ in 0..5 {
        t.put(&fs, false);
    }
    let side = if sideways { 2.0 } else { 0.0 };
    t.step(&mut fs, &[(-side, 0.0), (side, 0.0)], false);
    for _ in 0..16 {
        t.step(&mut fs, &[(0.0, 1.0); 2], false);
    }
    t.put(&[], false);
    t
}

fn q36(sideways: bool) -> Tape {
    let mut t = Tape::new();
    let mut fs = m4_fingers();
    for _ in 0..26 {
        t.put(&fs[..1], false);
    }
    for _ in 0..63 {
        t.put(&fs, false);
    }
    t.step(&mut fs, &[(0.0, 2.0); 2], false);
    let side = if sideways { 2.0 } else { 0.0 };
    t.step(&mut fs, &[(-side, 0.0), (side, 0.0)], false);
    for _ in 0..16 {
        t.step(&mut fs, &[(0.0, 1.0); 2], false);
    }
    t.put(&[], false);
    t
}

fn q37(lift: f64) -> Tape {
    let mut t = m4();
    t.op(Op::Hold);
    t.pause(0.048 - STEP);
    let land = t.t;
    t.op(Op::Timer(land + 0.016 + lift));
    let mut fs = m4_fingers();
    t.put(&fs, false);
    for _ in 0..5 {
        t.step(&mut fs, &[(0.0, 2.5); 2], false);
    }
    t.pause(land + lift - t.t);
    t.put(&[], false);
    t
}

fn group_q() -> Vec<Case> {
    let mut out = Vec::new();
    let mut add = |name: &str, settings: &str, t: Tape| out.push(case(name, settings, t.done(AFTER)));
    add("Q1 M4's tape", "", m4());
    let mut t = Tape::new();
    let end = m4_open(&mut t);
    t.put(&[end[1]], false);
    t.put(&[], false);
    add("Q2 the second finger lifts one frame after the first", "", t);
    let mut t = Tape::new();
    let end = m4_open(&mut t);
    for _ in 0..13 {
        t.put(&end, false);
    }
    t.put(&[], false);
    add("Q3 both fingers still for 13 frames before the lift", "", t);
    let mut t = Tape::new();
    let end = m4_open(&mut t);
    for _ in 0..20 {
        t.put(&[end[0]], false);
    }
    t.put(&[], false);
    add("Q4 one finger lifts, the other stays still for 20 frames", "", t);
    let mut t = m4();
    t.pause(0.2 - STEP);
    t.put(&[f(0, 100.0, 80.0)], false);
    add("Q5 Q1, and 200 ms after the lift a finger lands: the catch", "", t);
    add("Q6 two fingers move apart", "", pair_tape((58.0, 64.0), (80.0, 64.0), &[[(-0.5, 0.0), (0.5, 0.0)]; 32]));
    add("Q7 Q1 with coast.use = off", "coast.use = off\n", m4());
    let mut t = Tape::new();
    t.sweep(&m4_fingers(), 0.0, 80.0, 10);
    add("Q8 the initial speed is capped", "", t);
    let mut t = Tape::new();
    let end = m4_open(&mut t);
    t.put(&[end[0]], false);
    add("Q9 the second finger gone, then no frame at all", "", t);
    let mut steps = vec![[(-1.0, 0.0), (1.0, 0.0)]; 16];
    steps.extend([[(0.0, 1.0); 2]; 32]);
    add("Q10 spread, then scroll", "", pair_tape((58.0, 44.0), (80.0, 44.0), &steps));
    add("Q11a the second finger misses the first moving frame", "", trailing(1));
    add("Q11b the second finger misses the first two moving frames", "", trailing(2));
    let mut t = Tape::new();
    let mut fs = m4_fingers();
    t.put(&fs, false);
    for k in 1..=32 {
        t.step(&mut fs, &[(0.0, 1.0); 2], (5..=10).contains(&k));
    }
    t.put(&[], false);
    add("Q12 the button down in moving frames 5 to 10", "", t);
    for (label, kind) in [("a", 0), ("b", 1), ("c", 2), ("d", 3)] {
        let mut t = Tape::new();
        let now = match kind {
            0 => {
                let start = m4_fingers();
                t.put(&start, false);
                t.slide(&start, 0.0, 16.0, 16, false);
                t.at() + 0.004
            }
            1 => {
                let end = m4_open(&mut t);
                t.put(&[end[0]], false);
                t.at() + 0.004
            }
            _ => {
                t.sweep(&m4_fingers(), 0.0, 32.0, 32);
                t.at() + if kind == 2 { 0.1 } else { 1.95 }
            }
        };
        t.op(Op::Serve(now));
        t.op(Op::Close(now));
        t.op(Op::Serve(now + AFTER));
        add(&format!("Q13{label} the trackpad is gone"), "", t);
    }
    let mut t = Tape::new();
    let start = m4_fingers();
    t.put(&start, false);
    t.slide(&start, 0.0, 31.0, 31, false);
    t.put(&[start[0].mv(0.0, 32.0), start[1].mv(0.0, 32.0).renewed()], false);
    t.put(&[], false);
    add("Q14 the second finger renewed in the last moving frame", "", t);
    add("Q15 one-sided", "", trailing(3));
    let mut steps = vec![[(0.0, 2.0); 2]; 12];
    steps.extend([[(0.0, -2.0); 2]; 12]);
    steps.extend([[(-1.0, 0.0), (1.0, 0.0)]; 5]);
    steps.extend([[(0.0, 1.0); 2]; 12]);
    add("Q16 a pinch in the middle", "", pair_tape((52.0, 30.0), (74.0, 30.0), &steps));
    for (label, a, b) in [("a", (40.0, 30.0), (74.0, 30.0)), ("b", (52.0, 30.0), (74.0, 52.0))] {
        let mut t = Tape::new();
        t.sweep(&[f(0, a.0, a.1), f(1, b.0, b.1)], 0.0, 32.0, 32);
        add(&format!("Q17{label} far apart"), "", t);
    }
    let mut t = Tape::new();
    let three = [f(0, 40.0, 30.0), f(1, 60.0, 30.0), f(2, 80.0, 30.0)];
    for _ in 0..3 {
        t.put(&three, false);
    }
    t.sweep(&three[..2], 0.0, 32.0, 32);
    add("Q18 the pair began from three", "", t);
    for (label, gap) in [("a", 0.104), ("b", 0.400)] {
        let mut t = Tape::new();
        for _ in 0..5 {
            t.put(&[f(0, 60.0, 50.0)], false);
        }
        let gone = t.t;
        t.put(&[], false);
        t.pause(gone + gap - t.t);
        t.sweep(&m4_fingers(), 0.0, 32.0, 32);
        add(&format!("Q19{label} a sweep {gap} s after a possible tap"), "", t);
    }
    let mut t = m4();
    t.pause(0.096 - STEP);
    t.sweep(&m4_fingers(), 0.0, 32.0, 32);
    add("Q20 a coast leaves no wake", "", t);
    let steps: Vec<[(f64, f64); 2]> = (1..=80).map(|k| [(0.0, 1.0), (0.0, if k % 10 == 0 && k <= 50 { 0.0 } else { 1.0 })]).collect();
    add("Q21 a long scroll with drift", "", pair_tape((52.0, 20.0), (74.0, 20.0), &steps));
    add("Q22a a quick flick", "", pair_tape((52.0, 30.0), (74.0, 30.0), &[[(0.0, 2.5); 2]; 5]));
    let mut t = Tape::new();
    let mut fs = m4_fingers();
    t.put(&fs[..1], false);
    t.put(&fs, false);
    for _ in 0..5 {
        t.step(&mut fs, &[(0.0, 2.5); 2], false);
    }
    t.put(&[], false);
    add("Q22b a quick flick, the first finger landing one frame before the second", "", t);
    let mut t = Tape::new();
    let start = m4_fingers();
    t.put(&start, false);
    for k in 1..=40 {
        let theta = (f64::from(k) * 2.25).to_radians();
        let (dx, dy) = (30.0 * (1.0 - theta.cos()), 30.0 * theta.sin());
        t.put(&[start[0].mv(dx, dy), start[1].mv(dx, dy)], false);
    }
    t.put(&[], false);
    add("Q23 a scroll in an arc", "", t);
    let mut steps = vec![[(0.0, 1.0); 2]; 40];
    steps.extend((1..=48).map(|k| if (20..=22).contains(&k) { [(-1.0, -1.0), (1.0, -1.0)] } else { [(0.0, -1.0); 2] }));
    add("Q24 there and back, with a late shift", "", pair_tape((52.0, 30.0), (74.0, 30.0), &steps));
    for (label, sideways) in [("a", true), ("b", false)] {
        let mut t = Tape::new();
        q25_moves(&mut t, sideways);
        t.put(&[], false);
        add(&format!("Q25{label} a quick turn back, sideways steps {sideways}"), "", t);
    }
    let mut t = Tape::new();
    let mut fs = q25_moves(&mut t, true);
    t.put(&fs[..1], false);
    for _ in 0..4 {
        t.step(&mut fs[..1], &[(0.0, -1.0)], false);
    }
    add("Q26 the same while one finger still waits", "", t);
    let mut steps = vec![[(-2.0, 3.0), (0.0, 3.0)], [(0.0, 6.5), (2.0, 6.5)]];
    steps.extend([[(0.0, 6.5); 2]; 6]);
    steps.push([(0.0, 6.25); 2]);
    steps.extend([[(0.0, -6.5); 2]; 7]);
    let q27 = || pair_tape((52.0, 30.0), (74.0, 30.0), &steps);
    add("Q27a a late timer: on time", "", q27());
    let mut t = q27();
    t.ops.insert(0, Op::Late(0.004));
    add("Q27b a late timer: 4 ms late", "", t);
    for (label, renew) in [("a", true), ("b", false)] {
        let mut t = Tape::new();
        let mut a = [f(0, 52.0, 30.0)];
        for _ in 0..3 {
            t.put(&a, false);
        }
        t.put(&[if renew { a[0].renewed() } else { a[0] }], false);
        for _ in 0..3 {
            t.step(&mut a, &[(0.0, 1.0)], false);
        }
        t.sweep(&[a[0], f(1, 74.0, 33.0)], 0.0, 32.0, 32);
        add(&format!("Q28{label} a replaced contact before a scroll, renewal {renew}"), "", t);
    }
    add("Q29 a two-finger tap that slides a little", "", pair_tape((52.0, 30.0), (74.0, 30.0), &[[(0.0, 0.4); 2]; 3]));
    let mut t = Tape::new();
    let [a, b] = m4_fingers();
    t.put(&[a, b], false);
    for (ya, yb) in [(30.4, 30.27), (30.8, 30.53), (31.2, 30.8)] {
        t.put(&[F { y: ya, ..a }, F { y: yb, ..b }], false);
    }
    t.put(&[F { y: 30.8, ..b }], false);
    t.put(&[F { y: 31.09, ..b }], false);
    t.put(&[], false);
    add("Q30 the same tap, lifted one finger after the other", "", t);
    for (label, press) in [("a", true), ("b", false)] {
        let mut t = Tape::new();
        let a = f(0, 52.0, 30.0);
        for button in [false, false, false, press, press, false, false, false] {
            t.put(&[a], button);
        }
        t.sweep(&[a, f(1, 74.0, 30.0)], 0.0, 32.0, 32);
        add(&format!("Q31{label} a scroll after a press, press {press}"), "", t);
    }
    let mut t = Tape::new();
    let mut fs = m4_fingers();
    t.put(&fs, false);
    for _ in 0..8 {
        t.step(&mut fs, &[(0.0, 1.0); 2], false);
    }
    for _ in 0..25 {
        t.step(&mut fs[..1], &[(0.0, 1.0)], false);
    }
    fs[0] = fs[0].mv(0.0, 1.0);
    fs[1] = f(1, 74.0, fs[0].y);
    t.put(&fs, false);
    for _ in 0..32 {
        t.step(&mut fs, &[(0.0, 1.0); 2], false);
    }
    t.put(&[], false);
    add("Q32 a finger put back", "", t);
    let q33_head = |t: &mut Tape| {
        let mut a = [f(0, 52.0, 30.0)];
        t.put(&a, false);
        for _ in 0..2 {
            t.step(&mut a, &[(0.0, 1.0)], false);
        }
        let pair = vec![f(1, 60.0, 40.0), f(2, 82.0, 40.0)];
        t.put(&pair[..1], false);
        t.put(&pair, false);
        pair
    };
    for label in ["a", "b", "c"] {
        let mut t = Tape::new();
        let mut g = q33_head(&mut t);
        if label == "b" {
            t.slide(&g, 0.0, 32.0, 32, false);
            t.put(&[], false);
        } else {
            for _ in 0..3 {
                t.step(&mut g, &[(0.0, 0.4); 2], false);
            }
            t.put(&[], false);
        }
        if label == "c" {
            t.pause(0.104 - STEP);
            t.sweep(&m4_fingers(), 0.0, 32.0, 32);
        }
        add(&format!("Q33{label} one contact ends as another begins"), "", t);
    }
    let mut t = Tape::new();
    let mut a = [f(0, 40.0, 30.0)];
    t.put(&a, false);
    for _ in 0..8 {
        t.step(&mut a, &[(0.0, 2.0)], false);
    }
    let mut fs = [a[0].mv(0.0, 2.0), f(1, 80.0, 60.0)];
    t.put(&fs, false);
    for _ in 0..2 {
        t.step(&mut fs, &[(0.0, 2.0), (0.0, 0.0)], false);
    }
    for _ in 0..18 {
        t.put(&fs[1..], false);
    }
    fs[0] = f(0, 58.0, 60.0);
    t.put(&fs, false);
    for _ in 0..3 {
        t.step(&mut fs, &[(0.0, 0.4), (0.0, 0.7)], false);
    }
    t.put(&[], false);
    add("Q34 a contact that outlives another", "", t);
    add("Q35a a late timer, then waiting frames", "", q35(true));
    add("Q35b the same without the sideways step", "", q35(false));
    add("Q36a a quiet pair", "", q36(true));
    add("Q36b the same without the sideways step", "", q36(false));
    add("Q37a a flick that waited, lifted 48 ms after landing", "", q37(0.048));
    add("Q37b a flick that waited, lifted 120 ms after landing", "", q37(0.120));
    for (label, text) in [("a", "coast.use = off\n"), ("b", "coast.time_constant_ms = 100\n")] {
        let mut t = m4();
        let at = t.at() + 0.200;
        t.op(Op::Serve(at));
        t.op(Op::Reload(text.to_owned()));
        t.pause(START + 3.0 - t.t);
        t.sweep(&m4_fingers(), 0.0, 32.0, 32);
        add(&format!("Q38{label} settings changed in mid-coast"), "", t);
    }
    let mut t = m4();
    let at = t.at() + 0.204;
    t.op(Op::Serve(at));
    t.op(Op::Halt(at));
    t.op(Op::Serve(at + 0.1));
    t.op(Op::Halt(at + 0.1));
    add("Q39 a halt in mid-coast, and a second 100 ms later", "", t);
    let mut t = m4();
    let at = t.at() + 1.9;
    t.op(Op::Serve(at));
    t.op(Op::Halt(at));
    add("Q40 a halt in the rest", "", t);
    for (label, halt) in [("a", true), ("b", false)] {
        let mut t = Tape::new();
        let end = m4_open(&mut t);
        t.put(&[end[0]], false);
        let at = t.at() + 0.020;
        if halt {
            t.op(Op::Serve(at));
            t.op(Op::Halt(at));
        }
        t.pause(0.032 - STEP);
        t.put(&[], false);
        add(&format!("Q41{label} a halt in following: halt {halt}"), "", t);
    }
    out.push(case("Q42a a halt with nothing to end", "", vec![Op::Open, Op::Halt(START), Op::Serve(START + AFTER)]));
    let mut add = |name: &str, settings: &str, t: Tape| out.push(case(name, settings, t.done(AFTER)));
    let mut t = Tape::new();
    let start = m4_fingers();
    t.put(&start, false);
    t.slide(&start, 0.0, 16.0, 16, false);
    let at = t.at() + 0.001;
    t.op(Op::Serve(at));
    t.op(Op::Halt(at));
    t.slide(&start.map(|f| f.mv(0.0, 16.0)), 0.0, 16.0, 16, false);
    t.put(&[], false);
    add("Q42b a halt 1 ms after the 17th frame of Q1", "", t);
    let mut t = m4();
    let at = t.at() + 0.204;
    t.op(Op::Serve(at));
    t.op(Op::Halt(at));
    t.pause(0.300 - STEP);
    t.put(&[f(0, 60.0, 40.0)], false);
    add("Q43 a touch in a halted coast", "", t);
    for (label, d) in [("a", 0.004), ("b", 0.0), ("c", -0.001)] {
        let mut t = Tape::new();
        m4_open(&mut t);
        let lift = t.t;
        t.op(Op::Halt(lift + d));
        t.put(&[], false);
        t.pause(START + 3.0 - t.t);
        t.sweep(&m4_fingers(), 0.0, 32.0, 32);
        add(&format!("Q44{label} a lift read after its halt, halt {d:+} s from the lift"), "", t);
    }
    for (label, d) in [("a", 0.004), ("b", -0.001)] {
        let mut t = Tape::new();
        let end = m4_open(&mut t);
        let one = t.t;
        t.op(Op::Halt(one + d));
        t.put(&[end[1]], false);
        t.put(&[], false);
        add(&format!("Q45{label} a first lift read after its halt, halt {d:+} s from it"), "", t);
    }
    for (label, two) in [("a", false), ("b", true)] {
        let mut t = q1_then_landing();
        if two {
            t.put(&[f(0, 60.0, 50.0)], false);
            for _ in 0..13 {
                t.put(&[f(0, 60.0, 50.0), f(1, 82.0, 50.0)], false);
            }
        } else {
            for _ in 0..10 {
                t.put(&[f(0, 100.0, 80.0)], false);
            }
        }
        t.put(&[], false);
        t.pause(START + 3.0 - t.t);
        t.sweep(&m4_fingers(), 0.0, 32.0, 32);
        add(&format!("Q46{label} a tap that catches, two fingers {two}"), "", t);
    }
    let mut t = q1_then_landing();
    let a = f(0, 100.0, 80.0);
    t.put(&[a], false);
    t.slide(&[a], 60.0, 0.0, 60, false);
    t.put(&[], false);
    add("Q47 one finger lands in the coast and moves on", "", t);
    let mut t = q1_then_landing();
    let mut a = [f(0, 52.0, 30.0)];
    t.put(&a, false);
    t.step(&mut a, &[(0.0, 2.0)], false);
    t.step(&mut a, &[(0.0, 2.0)], false);
    let mut fs = [a[0].mv(0.0, 1.0), f(1, 74.0, 31.0)];
    t.put(&fs, false);
    for _ in 0..31 {
        t.step(&mut fs, &[(0.0, 1.0); 2], false);
    }
    t.put(&[], false);
    add("Q48 two fingers land in the coast one after the other and scroll", "", t);
    let mut t = q1_then_landing();
    let a = [f(0, 100.0, 80.0)];
    t.put(&a, false);
    t.put(&a, true);
    t.put(&a, false);
    t.put(&[], false);
    add("Q49 a press in a catch", "", t);
    for (label, two) in [("a", false), ("b", true)] {
        let mut t = q1_then_landing();
        let t_e = START + 0.264;
        let start: Vec<F> = if two { m4_fingers().to_vec() } else { vec![f(0, 100.0, 80.0)] };
        t.put(&start, false);
        t.pause(t_e + 1.0 - t.t);
        if two {
            t.slide(&start, 0.0, 32.0, 32, false);
        } else {
            t.slide(&start, 40.0, 0.0, 10, false);
        }
        t.put(&[], false);
        add(&format!("Q50{label} fingers rest in a catch, then move, two fingers {two}"), "", t);
    }
    let mut t = q1_then_landing();
    t.put(&[f(0, 100.0, 80.0)], false);
    let now = START + 0.264 + 0.300;
    t.op(Op::Serve(now));
    t.op(Op::Close(now));
    t.op(Op::Serve(now + AFTER));
    add("Q51 the trackpad is gone in a catch", "", t);
    for (label, two) in [("a", false), ("b", true)] {
        let mut t = q1_then_landing();
        let mut fs: Vec<F> = if two { m4_fingers().to_vec() } else { vec![f(0, 100.0, 80.0)] };
        t.put(&fs, false);
        t.step(&mut fs, &if two { [(0.0, 2.0); 2] } else { [(2.0, 0.0); 2] }, false);
        t.put(&[], false);
        add(&format!("Q52{label} a short flick in a coast, two fingers {two}"), "", t);
    }
    for (label, two) in [("a", false), ("b", true)] {
        let mut t = q1_then_landing();
        let t_e = START + 0.264;
        let mut a = f(0, 100.0, 80.0);
        t.put(&[a], false);
        for landing in [0.300, 0.500, 0.700] {
            t.pause(t_e + landing - t.t);
            for _ in 0..6 {
                t.put(&[a, f(1, 60.0, 40.0)], false);
            }
            t.put(&[a], false);
        }
        t.pause(t_e + 1.0 - t.t);
        if two {
            let c = f(1, 64.0, 44.0);
            t.put(&[a, c], false);
            for _ in 0..2 {
                a = a.mv(4.0, 0.0);
                t.put(&[a, c], false);
            }
        } else {
            t.slide(&[a], 12.0, 0.0, 3, false);
        }
        t.put(&[], false);
        add(&format!("Q53{label} landings beside a resting finger, then two fingers {two}"), "", t);
    }
    out
}

/// Q1's tape, the next frame to come 200 ms after its lift.
fn q1_then_landing() -> Tape {
    let mut t = m4();
    t.pause(0.2 - STEP);
    t
}

/// A flick that coasts, then fingers that land in its coast or its rest (§10.1 "Catch"): one to three, resting,
/// tapping, moving slowly or at once, one after the other, pressing, renewed, read late; a halt, a reload, late
/// timers or an unplug in between.
fn catch(t: &mut Tape, r: &mut Rng) {
    let speed = r.pick(&[60.0, 125.0, 200.0, 400.0, 700.0]);
    let frames = (8 + r.below(20) as usize).min((90.0 / (speed * STEP)) as usize);
    let up = r.chance(2);
    let (x, y) = (10.0 + 110.0 * r.unit(), if up { 105.0 } else { 10.0 });
    let dy = speed * STEP * frames as f64 * if up { -1.0 } else { 1.0 };
    t.sweep(&[f(0, x, y), f(1, x + 22.0, y)], 0.0, dy, frames);
    t.pause(r.pick(&[0.0, 0.008, 0.03, 0.1, 0.2, 0.5, 1.0, 1.6, 1.9, 2.1]));
    let late = r.chance(6);
    match r.below(10) {
        0 => {
            let at = t.last + r.pick(&[0.004, 0.05, 0.3]);
            t.op(Op::Serve(at));
            t.op(Op::Halt(at));
        }
        1 => t.op(Op::Reload(random_settings(r))),
        2 => t.op(Op::Late(r.pick(&[0.001, 0.004, 0.02]))),
        3 => {
            let at = t.t;
            t.op(Op::Read(r.pick(&[ENODEV, EIO]), at));
            t.op(Op::Snap(Snap::default()));
            t.op(Op::Open);
        }
        _ => {}
    }
    if late {
        t.op(Op::Hold);
        let at = t.t + r.pick(&[0.004, 0.05, 0.4]);
        t.op(Op::Timer(at));
    }
    let n = r.pick(&[1, 1, 1, 2, 2, 3]);
    let mut slots: Vec<u8> = (0..5).collect();
    let mut fs: Vec<F> = (0..n)
        .map(|i| {
            let slot = slots.swap_remove(r.below(slots.len() as u32) as usize);
            f(slot, 20.0 + 20.0 * i as f64 + 30.0 * r.unit(), 20.0 + 70.0 * r.unit())
        })
        .collect();
    fs.sort_by_key(|f| f.slot);
    let stagger = r.chance(3);
    if stagger && n > 1 {
        t.put(&fs[..1], false);
    }
    let press = r.chance(6).then(|| r.below(20));
    let renew = r.chance(6).then(|| r.below(20));
    let rest = r.pick(&[0, 1, 2, 5, 12, 30]);
    let step = r.pick(&[0.0, 0.05, 0.2, 0.5, 1.0, 2.5, 4.0]);
    let moving = r.pick(&[0, 1, 3, 10, 30]);
    let only_one = r.chance(3);
    if r.chance(4) {
        let extra = f(5 + r.below(3) as u8, 20.0 + 120.0 * r.unit(), 20.0 + 70.0 * r.unit());
        for _ in 0..1 + r.below(3) {
            for _ in 0..1 + r.below(6) {
                t.put(&[&fs[..], &[extra]].concat(), false);
            }
            for _ in 0..r.below(12) {
                t.put(&fs, false);
            }
        }
    }
    for k in 0..rest + moving {
        let d = if k < rest { 0.0 } else { step };
        let d: Vec<(f64, f64)> = (0..fs.len()).map(|i| if only_one && i > 0 { (0.0, 0.0) } else { (d * 0.6, d * 0.8) }).collect();
        if renew == Some(k) {
            for (f, &(dx, dy)) in fs.iter_mut().zip(&d) {
                *f = f.mv(dx, dy);
            }
            t.put(&[&[fs[0].renewed()], &fs[1..]].concat(), press == Some(k));
        } else {
            t.step(&mut fs, &d, press == Some(k));
        }
    }
    if r.chance(3) && n > 1 {
        t.put(&fs[1..], false);
    }
    t.put(&[], false);
}

fn render(cases: &[Case]) -> String {
    let mut out = String::new();
    for c in cases {
        writeln!(out, "=== {}\nsettings: {:?}", c.name, c.settings).unwrap();
        adapter::drive(&c.settings, &c.ops, &mut out, true);
        out.push('\n');
    }
    out
}

// ================================================================ random tapes

/// SplitMix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u32) -> u32 {
        (((self.next() >> 32) * u64::from(n)) >> 32) as u32
    }
    fn chance(&mut self, one_in: u32) -> bool {
        self.below(one_in) == 0
    }
    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u32) as usize]
    }
    fn unit(&mut self) -> f64 {
        f64::from(self.below(1 << 20)) / f64::from(1 << 20)
    }
}

/// Settings names with their ranges (SPEC §11.2), for drawing values.
const NUMBERS: &[(&str, f64, f64)] = &[
    ("pointer.tracking", 0.125, 3.0),
    ("pointer.rate_ratio", 0.25, 2.0),
    ("pointer.dpi", 48.0, 384.0),
    ("pointer.scale", 0.2, 4.0),
    ("pointer.flat_factor", 0.005, 2.0),
    ("fresh.guard_ms", 0.0, 2000.0),
    ("fresh.guard_mm", 0.5, 10.0),
    ("contact.down_size", 0.0, 1020.0),
    ("contact.up_size", 0.0, 1020.0),
    ("reject.palm_size", 0.0, 1020.0),
    ("lift.hold_size", 0.0, 1020.0),
    ("lift.hold_pressure", 0.0, 253.0),
    ("coast.time_constant_ms", 100.0, 2000.0),
    ("coast.launch_speed", 10.0, 300.0),
    ("coast.end_speed", 1.0, 30.0),
    ("coast.pause_ms", 20.0, 250.0),
    ("coast.rest_ms", 0.0, 500.0),
];
const SWITCHES: &[&str] = &["button.freeze_fingers", "pad.flip", "coast.use"];
const SIZES: &[i32] = &[0, 9, 10, 11, 20, 21, 400, 900, 901, 1020];
const PRESSURES: &[i32] = &[0, 9, 10, 29, 30, 95, 253];

/// A settings text: defaults; the pointer, guard and coast settings drawn; all at the low or high ends; or every
/// setting drawn on its own.
fn random_settings(r: &mut Rng) -> String {
    let mode = r.pick(&[0, 0, 0, 1, 1, 1, 2, 3, 4, 4]);
    let mut s = String::new();
    for &(name, low, high) in NUMBERS {
        let mild = name.starts_with("pointer.") || name.starts_with("fresh.") || name.starts_with("coast.");
        let value = match (mode, r.below(12)) {
            (2, _) => format!("{low}"),
            (3, _) => format!("{high}"),
            (0, _) | (_, 0..=4) => continue,
            (1, _) if !mild => continue,
            (_, 5) => format!("{low}"),
            (_, 6) => format!("{high}"),
            (_, 7) => format!("{}", low - 1.0 - f64::from(r.below(100))),
            (_, 8) => format!("{}", high + 1.0 + f64::from(r.below(1000))),
            (_, 9) => r.pick(&["x", "1e3", ".5", "-", "", "5.", "+7", "0x10", "nan"]).to_owned(),
            _ => format!("{:.3}", low + (high - low) * r.unit()),
        };
        writeln!(s, "{name} = {value}").unwrap();
    }
    for name in SWITCHES {
        match r.below(5) {
            0 => writeln!(s, "{name} = on").unwrap(),
            1 => writeln!(s, "{name} = off").unwrap(),
            2 if mode == 4 => writeln!(s, "{name} = yes").unwrap(),
            _ => {}
        }
    }
    s
}

fn on_pad(r: &mut Rng) -> (f64, f64) {
    (PAD_W * r.unit(), PAD_H * r.unit())
}

/// Contacts as in M17: 1 to 6, straight lines over the pad in 1 to 125 frames, landing and lifting together or a frame apart.
fn scatter(t: &mut Tape, r: &mut Rng) {
    let n = 1 + r.below(6) as usize;
    let mut slots: Vec<u8> = (0..16).collect();
    let together = r.chance(2);
    let base = 1 + r.below(125) as usize;
    /// A finger, where it ends, the frame it lands in, its frames of travel, and a change of size (from, major, minor).
    type Contact = (F, (f64, f64), usize, usize, Option<(usize, i32, i32)>);
    let contacts: Vec<Contact> = (0..n)
        .map(|_| {
            let slot = slots.swap_remove(r.below(slots.len() as u32) as usize);
            let (x, y) = on_pad(r);
            let finger = f(slot, x, y).size(r.pick(SIZES), r.pick(SIZES)).press(r.pick(PRESSURES));
            let land = r.below(2) as usize;
            let frames = if together { base + r.below(2) as usize } else { 1 + r.below(125) as usize };
            let resize = r.chance(3).then(|| (r.below(frames as u32 + 1) as usize, r.pick(SIZES), r.pick(SIZES)));
            (finger, on_pad(r), land, frames, resize)
        })
        .collect();
    let length = contacts.iter().map(|c| c.2 + c.3).max().unwrap() + 1;
    let button = r.chance(4).then(|| {
        let a = r.below(length as u32) as usize;
        (a, a + r.below(length as u32) as usize)
    });
    for k in 0..=length {
        let mut down = Vec::new();
        for &(finger, end, land, frames, resize) in &contacts {
            if k < land || k > land + frames {
                continue;
            }
            let u = (k - land) as f64 / frames as f64;
            let mut at = F { x: finger.x + (end.0 - finger.x) * u, y: finger.y + (end.1 - finger.y) * u, ..finger };
            if let Some((from, major, minor)) = resize
                && k - land >= from
            {
                at = at.size(major, minor);
            }
            if r.chance(80) {
                at = at.renewed();
            }
            down.push(at);
        }
        down.sort_by_key(|f| f.slot);
        frame_extras(t, r);
        t.put(&down, button.is_some_and(|(a, b)| (a..=b).contains(&k)));
    }
}

/// Two fingers scrolling, flicking, pausing, trailing or spreading: the paths of the coast stage.
fn scroll(t: &mut Tape, r: &mut Rng) {
    let gap = (10.0 + 24.0 * r.unit(), -2.0 + 24.0 * r.unit());
    let speed = r.pick(&[15.0, 45.0, 80.0, 125.0, 200.0, 300.0, 500.0, 900.0]) * (0.8 + 0.4 * r.unit());
    let free = 360.0 * r.unit();
    let angle = r.pick(&[0.0, 90.0, 180.0, 270.0, free]).to_radians();
    let frames = 4 + r.below(40) as usize;
    let step = (speed * STEP * angle.cos(), speed * STEP * angle.sin());
    let travel = (step.0 * frames as f64, step.1 * frames as f64);
    let fit = |span: f64, room: f64, r: &mut Rng| {
        let low = (-span).max(0.0);
        let high = (room - span.max(0.0)).max(low);
        low + (high - low) * r.unit()
    };
    let x = fit(travel.0, PAD_W - gap.0.abs(), r);
    let y = fit(travel.1, PAD_H - gap.1.abs(), r);
    let (sa, sb) = if r.chance(5) { (r.below(16) as u8, r.below(16) as u8) } else { (0, 1) };
    let sb = if sa == sb { (sb + 1) % 16 } else { sb };
    let mut fs = [f(sa, x, y), f(sb, x + gap.0, y + gap.1.max(0.0))];
    let sizes = r.chance(6);
    let lag = r.pick(&[0, 0, 0, 0, 0, 1, 2, 3]);
    let spread = r.chance(6);
    if r.chance(4) {
        t.put(&fs[..1], false);
    }
    t.put(&fs, false);
    for k in 0..frames {
        let jitter = |r: &mut Rng| if r.chance(3) { 0.2 * (r.unit() - 0.5) } else { 0.0 };
        let b = if (k as u32) < lag || r.chance(40) { (0.0, 0.0) } else { step };
        let side = if spread && k % 7 == 3 { 1.5 } else { 0.0 };
        let d = [(step.0 - side + jitter(r), step.1 + jitter(r)), (b.0 + side, b.1)];
        if sizes {
            fs[1] = fs[1].size(r.pick(SIZES), r.pick(SIZES));
        }
        frame_extras(t, r);
        t.step(&mut fs, &d, r.chance(150));
    }
    for _ in 0..r.pick(&[0, 0, 0, 0, 0, 0, 0, 1, 2, 9]) {
        t.put(&fs, false);
    }
    match r.below(4) {
        0 => {
            let one = [fs[r.below(2) as usize]];
            for _ in 0..1 + r.below(10) {
                t.put(&one, false);
            }
        }
        1 if r.chance(3) => t.put(&[fs[0], f(2, 20.0 + 100.0 * r.unit(), 20.0 + 70.0 * r.unit())], false),
        _ => {}
    }
    t.put(&[], false);
}

/// Now and then, before a frame: lost events with their read-back, or a slot outside the pad's.
fn frame_extras(t: &mut Tape, r: &mut Rng) {
    if r.chance(90) {
        let mut snap = t.snap();
        if r.chance(3) {
            let slot = r.below(16) as usize;
            snap.slots[slot][0] = if snap.slots[slot][0] < 0 { 60000 + r.below(5000) as i32 } else { -1 };
        }
        snap.sel = r.below(18) as i32 - 1;
        snap.button = r.chance(4);
        if r.chance(25) {
            snap.errno = Some(r.pick(&[ENODEV, EIO, 22]));
        }
        t.op(Op::Snap(snap));
        t.ev(EV_SYN, 3, 0);
        t.ev(EV_ABS, 0x35, raw_x(PAD_W * r.unit()));
        t.ev(EV_SYN, 0, 0);
        t.pause(STEP);
    }
    if r.chance(150) {
        t.ev(EV_ABS, SLOT, r.pick(&[-1, 16, 40, 255]));
        t.ev(EV_ABS, 0x35, raw_x(PAD_W * r.unit()));
    }
}

/// Between gestures: a pause, then now and then late timers, a held timer, a halt, a reload, an unplug, a fault.
fn between(t: &mut Tape, r: &mut Rng) {
    t.pause(r.pick(&[0.0, 0.008, 0.03, 0.05, 0.1, 0.2, 0.33, 0.6, 1.0, 2.5]));
    if r.chance(6) {
        t.op(Op::Late(r.pick(&[0.0, 0.001, 0.003, 0.004, 0.0079, 0.008, 0.02, 0.1])));
    }
    if r.chance(8) {
        t.op(Op::Hold);
        let at = t.t + r.pick(&[0.0, 0.004, 0.064, 0.136, 0.4, 1.0]);
        t.op(Op::Timer(at));
    }
    if r.chance(6) {
        let at = t.last + r.pick(&[-0.004, 0.0, 0.001, 0.004, 0.02, 0.1, 0.3, 1.5]);
        if r.chance(2) {
            t.op(Op::Serve(at));
        }
        t.op(Op::Halt(at));
    }
    if r.chance(10) {
        let at = t.last + 0.2 * r.unit();
        t.op(Op::Serve(at));
        t.op(Op::Reload(random_settings(r)));
    }
    if r.chance(25) {
        let at = t.t;
        if r.chance(2) {
            t.op(Op::Read(r.pick(&[ENODEV, EIO, EBADF]), at));
        } else {
            t.op(Op::Close(at));
        }
        t.down = [None; 16];
        t.button = false;
        t.op(Op::Snap(Snap::default()));
        t.op(Op::Open);
    }
    if r.chance(400) {
        let at = t.t;
        t.op(Op::Read(r.pick(&[22, 1, 12]), at));
    }
    if r.chance(300) {
        t.op(Op::Fail(1 + r.below(200) as usize));
    }
}

fn random_case(seed: u64) -> (String, Vec<Op>) {
    let mut r = Rng(seed);
    let settings = random_settings(&mut r);
    let mut t = Tape::new();
    if r.chance(12) {
        let res = r.pick(&[0, 1, 10, 47, 100]);
        let axes = [-1000 * r.below(5) as i32, 3000 + 1000 * r.below(5) as i32, res, -2000, 2000 + 100 * r.below(30) as i32, r.pick(&[1, 44, 70]), r.pick(&[-1, 0, 1, 3, 15, 16, 40])];
        t.ops.insert(0, Op::Pad(axes, r.chance(4).then(|| r.chance(2))));
    }
    if r.chance(10) {
        let slot = r.below(16) as usize;
        let (x, y) = on_pad(&mut r);
        t.ops.insert(0, Op::Snap(snap_with(r.below(16) as i32, r.chance(3), &[(slot, 30000, f(slot as u8, x, y))])));
    }
    for _ in 0..2 + r.below(4) {
        between(&mut t, &mut r);
        match r.below(10) {
            0..=3 => scroll(&mut t, &mut r),
            4..=6 => catch(&mut t, &mut r),
            _ => scatter(&mut t, &mut r),
        }
    }
    t.put(&[], false);
    (settings, t.done(AFTER))
}

/// Seeds per chunk, and chunks: one test each, so that they run side by side.
const SEEDS: u64 = 1500;
const CHUNKS: u64 = 8;

fn random_chunk(chunk: u64) -> String {
    let mut out = String::new();
    for seed in chunk * SEEDS..(chunk + 1) * SEEDS {
        let (settings, ops) = random_case(seed);
        let mut hash = Fnv(0xcbf2_9ce4_8422_2325);
        adapter::drive(&settings, &ops, &mut hash, false);
        writeln!(out, "{seed} {:016x}", hash.0).unwrap();
    }
    out
}

// ================================================================ settings, command line, discovery, notification, kernel

/// A directory this run has just created itself under the system's temporary directory, mode 0700, removed on drop;
/// a path already there is refused (SPEC §3.1), so only the run that made it removes it.
struct Scratch(PathBuf);

impl Scratch {
    fn new(what: &str) -> Scratch {
        let path = std::env::temp_dir().join(format!("mt2d-golden-{}-{what}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Scratch(path)
    }
    fn file(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn settings_texts() -> Vec<(String, String)> {
    let mut texts: Vec<(String, String)> = [
        ("empty", ""),
        ("P2 out of range", "pointer.scale = 99\n"),
        ("P3 bad word, unknown name, no =", "pad.flip = sideways\nnonsense = 1\njust words\n"),
        ("P4 comments and spaces", "  pad.flip   =   on   # comment\n# a comment\n\n\tcoast.use=off\n"),
        ("P5 the same name twice", "pointer.dpi = 100\npointer.dpi = 200\n"),
        ("up_size above down_size", "contact.down_size = 15\ncontact.up_size = 30\n"),
        ("up_size above a clamped down_size", "contact.down_size = -5\ncontact.up_size = 2000\n"),
        ("numbers", "pointer.dpi = +100\npointer.scale = 1.\npointer.tracking = .5\npointer.rate_ratio = 1e0\nfresh.guard_mm = 0x5\ncoast.rest_ms = -0\ncoast.pause_ms = 007\ncoast.end_speed = 1.50000000000000000001\n"),
        ("odd numbers", "pointer.dpi = inf\npointer.scale = NaN\npointer.tracking = ١\nfresh.guard_ms = 1 000\nfresh.guard_mm = 2,5\ncoast.rest_ms = --1\ncoast.use = ON\npad.flip = On \n"),
        ("empty values and names", "pointer.dpi =\n= 5\n=\n # \npointer.dpi = # nothing\n"),
        ("several = and #", "pointer.dpi = 100 = 200\npad.flip = on#off\ncoast.use = off # on = yes\n"),
        ("case and dots", "Pointer.DPI = 100\npointer_dpi = 100\npointer. dpi = 100\n.pointer.dpi = 100\n"),
        ("control characters", "pointer.dpi\u{7} = 100\npad.flip = o\u{1b}[2Jn\ncoast.use = off\r\npointer.scale = 2\u{0}\n\u{feff}pointer.tracking = 1\n"),
        ("CRLF lines", "pointer.dpi = 120\r\ncoast.use = off\r\n"),
        ("no final newline", "pointer.dpi = 130"),
        ("a long line", &format!("pointer.dpi = {}\n", "9".repeat(5000))),
        ("whole-number settings keep fractions", "contact.down_size = 20.75\nlift.hold_pressure = 0.5\n"),
    ]
    .into_iter()
    .map(|(a, b)| (a.to_owned(), b.to_owned()))
    .collect();
    for &(name, low, high) in NUMBERS {
        let mut text = String::new();
        for v in [low - 1.0, low, (low + high) / 2.0, high, high + 1.0, low - 0.001, high + 0.001] {
            writeln!(text, "{name} = {v}").unwrap();
        }
        texts.push((format!("{name} at and beyond its limits"), text));
    }
    for name in SWITCHES {
        texts.push((format!("{name} words"), format!("{name} = on\n{name} = off\n{name} = true\n{name} = 1\n")));
    }
    let lines = |n: usize| (1..=n).map(|i| format!("pointer.dpi = {}\n", 48 + i % 300)).collect::<String>();
    texts.push(("1000 lines".to_owned(), lines(1000)));
    texts.push(("1001 lines".to_owned(), lines(1001)));
    let padded = |n: usize, tail: &str| format!("{}{tail}", "#".repeat(n - 1) + "\n");
    texts.push(("exactly 64 KiB".to_owned(), padded(65536 - 16, "pointer.dpi = 99")));
    texts.push(("64 KiB and one byte".to_owned(), padded(65536 - 15, "pointer.dpi = 99")));
    texts.push(("64 KiB and one line".to_owned(), padded(65536, "pointer.dpi = 99\n")));
    texts.push(("template".to_owned(), run_binary(&["template"], &[]).1));
    texts
}

fn settings_golden() -> String {
    let mut out = String::new();
    for (title, text) in settings_texts() {
        let shown: String = text.chars().take(300).collect();
        writeln!(out, "=== {title}\ntext ({} bytes): {shown:?}", text.len()).unwrap();
        out.push_str(&adapter::settings(Some(&text), Path::new("")));
    }
    let dir = Scratch::new("settings");
    let files: Vec<(&str, PathBuf)> = vec![
        ("missing file", dir.0.join("absent.conf")),
        ("missing directory", dir.0.join("absent/mt2d.conf")),
        ("empty path", PathBuf::new()),
        ("a directory", dir.0.clone()),
        ("invalid UTF-8", dir.file("utf8.conf", b"pointer.dpi = 1\xff0\ncoast.use = off\n\xc3\n")),
        ("a regular file", dir.file("ok.conf", "pointer.dpi = 200\n")),
        ("an unreadable file", {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.file("locked.conf", "pointer.dpi = 200\n");
            fs::set_permissions(&p, fs::Permissions::from_mode(0o000)).unwrap();
            p
        }),
        ("more than 64 KiB", dir.file("big.conf", format!("{}pointer.dpi = 99\n", "# x\n".repeat(17000)))),
        ("a socket", {
            let p = dir.0.join("socket");
            std::mem::forget(std::os::unix::net::UnixListener::bind(&p).unwrap());
            p
        }),
        ("a symbolic link to a file", {
            let p = dir.0.join("link.conf");
            std::os::unix::fs::symlink(dir.0.join("ok.conf"), &p).unwrap();
            p
        }),
        ("a dangling symbolic link", {
            let p = dir.0.join("dangling.conf");
            std::os::unix::fs::symlink(dir.0.join("nowhere"), &p).unwrap();
            p
        }),
    ];
    for (title, path) in files {
        writeln!(out, "=== file: {title}").unwrap();
        out.push_str(&adapter::settings(None, &path));
    }
    out
}

/// Runs the binary with a cleared environment plus `env`; (exit status, stdout, stderr).
fn run_binary(args: &[&str], env: &[(&str, &str)]) -> (Option<i32>, String, String) {
    run_binary_os(&args.iter().map(|a| a.as_bytes().to_vec()).collect::<Vec<_>>(), env, None)
}

fn run_binary_os(args: &[Vec<u8>], env: &[(&str, &str)], dir: Option<&Path>) -> (Option<i32>, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mt2d"));
    command.env_clear().envs(env.iter().copied()).args(args.iter().map(|a| std::ffi::OsStr::from_bytes(a)));
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    let out = command.output().unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

fn cli_golden() -> String {
    let dir = Scratch::new("cli");
    let d = dir.0.to_str().unwrap().to_owned();
    dir.file("warn.conf", "pointer.dpi = 999\nbogus = 1\npad.flip = maybe\u{1b}[31m\nno equals\n");
    dir.file("xdg/mt2d/mt2d.conf", "pointer.tracking = 1\n");
    dir.file("home/.config/mt2d/mt2d.conf", "pointer.tracking = 3\n");
    fs::create_dir_all(dir.0.join("adir")).unwrap();
    let mut curves = Vec::new();
    for (i, text) in ["pointer.tracking = 0.125", "pointer.tracking = 1.25", "pointer.tracking = 3", "pointer.tracking = 0.5\npointer.rate_ratio = 0.25", "pointer.dpi = 384\npointer.scale = 4", "pointer.flat_factor = 0.005", "pointer.flat_factor = 2\npointer.scale = 0.2", "pointer.tracking = 2.2\npointer.dpi = 48"].iter().enumerate() {
        dir.file(&format!("curve{i}.conf"), format!("{text}\n"));
        curves.push(format!("{d}/curve{i}.conf"));
    }
    let xdg = format!("{d}/xdg");
    let home = format!("{d}/home");
    type Run<'a> = (Vec<Vec<u8>>, Vec<(&'a str, &'a str)>);
    let mut cases: Vec<Run> = Vec::new();
    let plain = |args: &[&str]| args.iter().map(|a| a.as_bytes().to_vec()).collect::<Vec<_>>();
    let simple: [&[&str]; 13] = [&[], &["bogus"], &["--version"], &["--version", "x"], &["template"], &["template", "x"], &["TEMPLATE"], &["--help"], &["-h"], &["table", "--config"], &["table", "--conf", "x"], &["table", "--config", "a", "b"], &["table", "x"]];
    for args in simple {
        cases.push((plain(args), vec![]));
    }
    cases.push((vec![vec![0xff, b'x']], vec![]));
    cases.push((vec![b"table".to_vec(), b"--config".to_vec(), [d.as_bytes(), b"/\xffname"].concat()], vec![]));
    for name in ["absent.conf", "warn.conf", "adir"] {
        cases.push((plain(&["table", "--config", &format!("{d}/{name}")]), vec![]));
    }
    for c in &curves {
        cases.push((plain(&["table", "--config", c]), vec![]));
    }
    cases.push((plain(&["table"]), vec![("XDG_CONFIG_HOME", xdg.as_str()), ("HOME", home.as_str())]));
    cases.push((plain(&["table"]), vec![("XDG_CONFIG_HOME", ""), ("HOME", home.as_str())]));
    cases.push((plain(&["table"]), vec![("HOME", home.as_str())]));
    cases.push((plain(&["table"]), vec![]));
    let mut out = String::new();
    for (args, env) in cases {
        let (code, stdout, stderr) = run_binary_os(&args, &env, None);
        let shown: Vec<String> = args.iter().map(|a| String::from_utf8_lossy(a).replace(&d, "<dir>")).collect();
        writeln!(out, "=== mt2d {shown:?} env {env:?}", env = env.iter().map(|(k, v)| (k, v.replace(&d, "<dir>"))).collect::<Vec<_>>()).unwrap();
        writeln!(out, "exit {code:?}\n--- stdout\n{}--- stderr\n{}", stdout.replace(&d, "<dir>"), stderr.replace(&d, "<dir>")).unwrap();
    }
    out
}

fn discovery_golden() -> String {
    let dir = Scratch::new("discovery");
    let mut out = String::new();
    // (case, [(event dir name, bus, vendor, product, caps, name, protocol)])
    type Node = (&'static str, &'static str, &'static str, &'static str, &'static str, Option<&'static str>, Option<&'static str>);
    let good = "673800001000003";
    let cases: Vec<(&str, Vec<Node>)> = vec![
        ("D1 two USB interfaces", vec![("event6", "0003", "05ac", "0265", good, Some("Apple Inc. Magic Trackpad"), Some("00")), ("event7", "0003", "05ac", "0265", good, Some("Apple Inc. Magic Trackpad"), Some("02"))]),
        ("D2 Bluetooth", vec![("event3", "0005", "004c", "0265", good, Some("Magic Trackpad"), None)]),
        ("D3 the virtual device and another vendor", vec![("event1", "0005", "4d54", "0001", good, Some("mt2d surface"), None), ("event2", "0003", "046d", "0265", good, Some("x"), None)]),
        ("D4 no multitouch X", vec![("event4", "0003", "05ac", "0265", "653800001000003", Some("x"), Some("02"))]),
        ("D5 numeric order", vec![("event10", "0005", "004c", "0265", good, Some("ten"), None), ("event9", "0005", "004c", "0265", good, Some("nine"), None), ("event100", "0005", "004c", "0265", good, Some("hundred"), None)]),
        ("odd names", vec![("event", "0005", "004c", "0265", good, Some("a"), None), ("eventX", "0005", "004c", "0265", good, Some("b"), None), ("event007", "0005", "004c", "0265", good, Some("c"), None), ("mouse0", "0005", "004c", "0265", good, Some("d"), None), ("event-1", "0005", "004c", "0265", good, Some("e"), None), ("event+2", "0005", "004c", "0265", good, Some("f"), None)]),
        ("capabilities", vec![("event1", "0005", "004c", "0265", "1 0 673800001000003", Some("words"), None), ("event2", "0005", "004c", "0265", "673800001000003 0", Some("last word"), None), ("event3", "0005", "004c", "0265", "673800001000003\n\n", Some("blank lines"), None), ("event4", "0005", "004c", "0265", "zz", Some("bad hex"), None), ("event5", "0005", "004c", "0265", "", Some("empty"), None), ("event6", "0005", "004c", "0265", "20000000000000", Some("bit 53 only"), None), ("event7", "0005", "004c", "0265", "FFFFFFFFFFFFFFFFF", Some("too long"), None)]),
        ("ids", vec![("event1", "0005", "05AC", "0265", good, Some("upper"), None), ("event2", "0005", "004c ", "0265", good, Some("space"), None), ("event3", "0005", "004c", "0266", good, Some("product"), None), ("event4", "05", "004c", "0265", good, Some("short bus"), None), ("event5", "xx", "004c", "0265", good, Some("bad bus"), None), ("event6", "0003", "004c", "0265", good, Some("Bluetooth vendor on USB"), None), ("event7", "0005", "05ac", "0265", good, Some("USB vendor on Bluetooth"), None)]),
        ("names and protocols", vec![("event1", "0003", "05ac", "0265", good, Some("ctl\u{1b}[2Jname\r"), Some("2")), ("event2", "0003", "05ac", "0265", good, None, Some("02")), ("event3", "0003", "05ac", "0265", good, Some(""), Some("0x02")), ("event4", "0003", "05ac", "0265", good, Some("p"), Some("ff")), ("event5", "0003", "05ac", "0265", good, Some("q"), Some("01")), ("event6", "0003", "05ac", "0265", good, Some("r"), Some(""))]),
    ];
    for (title, nodes) in &cases {
        let root = dir.0.join(title.replace(' ', "_"));
        fs::create_dir_all(root.join("class/input")).unwrap();
        for (i, &(event, bus, vendor, product, caps, name, protocol)) in nodes.iter().enumerate() {
            let base = root.join(format!("class/input/{event}/device"));
            let write = |file: &str, text: &str| {
                let path = base.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, format!("{text}\n")).unwrap();
            };
            write("id/bustype", bus);
            write("id/vendor", vendor);
            write("id/product", product);
            write("capabilities/abs", caps);
            if let Some(name) = name {
                write("name", name);
            }
            if let Some(protocol) = protocol {
                let interface = root.join(format!("devices/usb1/1-1:1.{i}"));
                let hid = interface.join(format!("0003:05AC:0265.{i:04}"));
                fs::create_dir_all(&hid).unwrap();
                fs::write(interface.join("bInterfaceProtocol"), format!("{protocol}\n")).unwrap();
                std::os::unix::fs::symlink(&hid, base.join("device")).unwrap();
            }
        }
        writeln!(out, "=== {title}").unwrap();
        out.push_str(&adapter::discover(&root).replace(dir.0.to_str().unwrap(), "<dir>"));
    }
    for (title, setup) in [("no class/input", 0), ("class/input is a file", 1), ("an event without a device", 2), ("a dangling device link", 3), ("no newline after the ids", 4)] {
        let root = dir.0.join(format!("special{setup}"));
        fs::create_dir_all(&root).unwrap();
        match setup {
            1 => {
                fs::create_dir_all(root.join("class")).unwrap();
                fs::write(root.join("class/input"), "").unwrap();
            }
            2 => fs::create_dir_all(root.join("class/input/event1")).unwrap(),
            3 => {
                fs::create_dir_all(root.join("class/input/event1")).unwrap();
                std::os::unix::fs::symlink(root.join("nowhere"), root.join("class/input/event1/device")).unwrap();
            }
            4 => {
                let base = root.join("class/input/event1/device");
                for (file, text) in [("id/bustype", "0005"), ("id/vendor", "004c"), ("id/product", "0265"), ("capabilities/abs", good), ("name", "bare")] {
                    fs::create_dir_all(base.join(file).parent().unwrap()).unwrap();
                    fs::write(base.join(file), text).unwrap();
                }
            }
            _ => {}
        }
        writeln!(out, "=== {title}").unwrap();
        out.push_str(&adapter::discover(&root));
    }
    out
}

const NOTICES: &[&str] = &["READY=1", "WATCHDOG=1", "STATUS=two\nlines", "", "STATUS=ünïcode"];

/// Run by `notify_golden` as a child process with `NOTIFY_SOCKET` set; does nothing otherwise.
#[test]
#[ignore = "runs only as a child process of notify_golden"]
fn golden_notify_child() {
    if std::env::var_os("GOLDEN_NOTIFY").is_some() {
        for text in NOTICES {
            adapter::notify(text);
        }
    }
}

fn notify_golden() -> String {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    let dir = Scratch::new("notify");
    let abstract_name = format!("mt2d-golden-{}", std::process::id());
    let mut out = String::new();
    for (title, value) in [("a path", format!("{}/sock", dir.0.display())), ("an abstract name", format!("@{abstract_name}")), ("a relative path", "sock".to_owned()), ("empty", String::new())] {
        let receiver = if title == "an abstract name" {
            UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(abstract_name.as_bytes()).unwrap()).unwrap()
        } else {
            let path = dir.0.join("sock");
            let _ = fs::remove_file(&path);
            UnixDatagram::bind(&path).unwrap()
        };
        receiver.set_nonblocking(true).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "golden_notify_child", "--ignored", "--quiet", "--test-threads=1"])
            .env("NOTIFY_SOCKET", &value)
            .env("GOLDEN_NOTIFY", "1")
            .current_dir(&dir.0)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        writeln!(out, "=== NOTIFY_SOCKET is {title}").unwrap();
        let mut buf = [0u8; 4096];
        while let Ok(n) = receiver.recv(&mut buf) {
            writeln!(out, "datagram {:?}", String::from_utf8_lossy(&buf[..n])).unwrap();
        }
    }
    out
}

/// Event records: times on both sides of rounding, zero, negative, large; values at the ends.
const RECORDS: &[(f64, u16, u16, i32)] = &[
    (0.0, 3, 0x35, -3),
    (7.25, 3, 0x35, -12),
    (50.008, 0, 0, 0),
    (50.0000005, 1, 0x110, 1),
    (50.9999996, 1, 0x14a, 0),
    (-1.0, 3, 0x2f, 15),
    (1e9 + 0.123456, 3, 0x39, 65535),
    (123.4567894999, 3, 0x36, i32::MIN),
    (0.000001, 3, 0x00, i32::MAX),
    (f64::NAN, 0, 3, 0),
];

fn kernel_golden() -> String {
    let mut out = String::new();
    adapter::kernel(&mut out);
    out
}

// ================================================================ comparison

fn sections() -> Vec<(String, fn() -> String)> {
    let mut list: Vec<(String, fn() -> String)> = vec![
        ("m.txt".to_owned(), || render(&group_m())),
        ("l.txt".to_owned(), || render(&group_l())),
        ("q.txt".to_owned(), || render(&group_q())),
        ("settings.txt".to_owned(), settings_golden),
        ("cli.txt".to_owned(), cli_golden),
        ("discovery.txt".to_owned(), discovery_golden),
        ("notify.txt".to_owned(), notify_golden),
        ("kernel.txt".to_owned(), kernel_golden),
        ("wrap.txt".to_owned(), wrap_golden),
        ("pad.txt".to_owned(), pad_golden),
    ];
    let chunks: [fn() -> String; CHUNKS as usize] = [|| random_chunk(0), || random_chunk(1), || random_chunk(2), || random_chunk(3), || random_chunk(4), || random_chunk(5), || random_chunk(6), || random_chunk(7)];
    list.extend(chunks.into_iter().enumerate().map(|(i, f)| (format!("random-{i}.txt"), f)));
    list
}

fn record(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(name)
}

fn compare(name: &str) {
    let (_, make) = sections().into_iter().find(|(n, _)| n == name).unwrap();
    let actual = make();
    let path = record(name);
    let expected = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}; record it with the ignored test `regenerate`", path.display()));
    if expected == actual {
        return;
    }
    let dump = Path::new(env!("CARGO_TARGET_TMPDIR")).join("golden-actual").join(name);
    fs::create_dir_all(dump.parent().unwrap()).unwrap();
    fs::write(&dump, &actual).unwrap();
    let (e, a): (Vec<&str>, Vec<&str>) = (expected.lines().collect(), actual.lines().collect());
    let n = e.iter().zip(&a).position(|(x, y)| x != y).unwrap_or(e.len().min(a.len()));
    let heading = e[..n].iter().rev().find(|l| l.starts_with("===")).unwrap_or(&"");
    panic!(
        "{name} differs from the record at line {} (in {heading}):\n  recorded: {:?}\n  now:      {:?}\nwhole output: {}\ndiff it with {}",
        n + 1,
        e.get(n),
        a.get(n),
        dump.display(),
        path.display()
    );
}

#[test]
fn golden_m() {
    compare("m.txt");
}
#[test]
fn golden_l() {
    compare("l.txt");
}
#[test]
fn golden_q() {
    compare("q.txt");
}
#[test]
fn golden_settings() {
    compare("settings.txt");
}
#[test]
fn golden_cli() {
    compare("cli.txt");
}
#[test]
fn golden_discovery() {
    compare("discovery.txt");
}
#[test]
fn golden_notify() {
    compare("notify.txt");
}
#[test]
fn golden_kernel() {
    compare("kernel.txt");
}
#[test]
fn golden_wrap() {
    compare("wrap.txt");
}
#[test]
fn golden_pad() {
    compare("pad.txt");
}
#[test]
fn golden_random_0() {
    compare("random-0.txt");
}
#[test]
fn golden_random_1() {
    compare("random-1.txt");
}
#[test]
fn golden_random_2() {
    compare("random-2.txt");
}
#[test]
fn golden_random_3() {
    compare("random-3.txt");
}
#[test]
fn golden_random_4() {
    compare("random-4.txt");
}
#[test]
fn golden_random_5() {
    compare("random-5.txt");
}
#[test]
fn golden_random_6() {
    compare("random-6.txt");
}
#[test]
fn golden_random_7() {
    compare("random-7.txt");
}

/// Writes every record anew from the driver as it is. Run it only on purpose, and compare the result with `diff`.
#[test]
#[ignore = "rewrites tests/golden/; run on purpose only"]
fn regenerate() {
    fs::create_dir_all(record("")).unwrap();
    for (name, make) in sections() {
        fs::write(record(&name), make()).unwrap();
    }
}
