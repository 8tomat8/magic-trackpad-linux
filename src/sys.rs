#![allow(unsafe_code)]

use std::ffi::{c_int, c_short, c_ulong, c_void};
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

pub const O_NONBLOCK: i32 = 0o4000;
pub const CLOCK_MONOTONIC: i32 = 1;
pub const EIO: i32 = 5;
pub const EBADF: i32 = 9;
pub const ENODEV: i32 = 19;
pub const ABS_MAX: u16 = 0x3f;
pub const KEY_MAX: u16 = 0x2ff;
pub const KEY_BYTES: usize = 96;

/// dir << 30 | size << 16 | ty << 8 | nr
pub const fn request(dir: u32, ty: u8, nr: u8, size: usize) -> c_ulong {
    (dir << 30 | (size as u32) << 16 | (ty as u32) << 8 | nr as u32) as c_ulong
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AxisRange {
    pub value: i32,
    pub minimum: i32,
    pub maximum: i32,
    pub fuzz: i32,
    pub flat: i32,
    pub resolution: i32,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DeviceId {
    pub bustype: u16,
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
}
#[repr(C)]
pub struct UinputSetup {
    pub id: DeviceId,
    pub name: [u8; 80],
    pub ff_effects_max: u32,
}
#[repr(C)]
pub struct UinputAxis {
    pub code: u16,
    pub range: AxisRange,
}

pub const EVIOCGRAB: c_ulong = request(1, b'E', 0x90, 4);
pub const EVIOCSCLOCKID: c_ulong = request(1, b'E', 0xa0, 4);
pub const fn eviocgabs(axis: u16) -> c_ulong {
    request(2, b'E', 0x40u8.wrapping_add(axis as u8), 24)
}
pub const fn eviocgkey(len: usize) -> c_ulong {
    request(2, b'E', 0x18, len)
}
pub const fn eviocgmtslots(len: usize) -> c_ulong {
    request(2, b'E', 0x0a, len)
}
pub const UI_DEV_CREATE: c_ulong = request(0, b'U', 1, 0);
pub const UI_DEV_SETUP: c_ulong = request(1, b'U', 3, 92);
pub const UI_ABS_SETUP: c_ulong = request(1, b'U', 4, 28);
pub const UI_SET_EVBIT: c_ulong = request(1, b'U', 100, 4);
pub const UI_SET_KEYBIT: c_ulong = request(1, b'U', 101, 4);
pub const UI_SET_RELBIT: c_ulong = request(1, b'U', 102, 4);
pub const UI_SET_ABSBIT: c_ulong = request(1, b'U', 103, 4);
pub const UI_SET_PROPBIT: c_ulong = request(1, b'U', 110, 4);

/// `struct timespec` on x86_64.
#[repr(C)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: i64,
}

/// `struct pollfd`.
#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

/// The C library's `sigset_t` on x86_64: sixteen 64-bit words; signal n is bit n − 1 of the first (§12.7).
#[repr(C)]
struct SigSet([u64; 16]);

const _: () = assert!(size_of::<SigSet>() == 128);

/// The set holding SIGURG alone.
const URGENT: SigSet = {
    let mut words = [0; 16];
    words[0] = 1 << (SIGURG - 1);
    SigSet(words)
};
const SIG_BLOCK: c_int = 0;

const POLLIN: c_short = 1;
const EINTR: i32 = 4;
/// Largest slot count `slot_values` accepts.
const MAX_SLOTS: usize = 32;

unsafe extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    fn clock_gettime(clock: c_int, tp: *mut Timespec) -> c_int;
    fn pthread_sigmask(how: c_int, set: *const SigSet, old: *mut SigSet) -> c_int;
    fn sigtimedwait(set: *const SigSet, info: *mut c_void, timeout: *const Timespec) -> c_int;
}

/// A C return value: negative means the error is in `errno`.
fn check(rc: c_int) -> io::Result<()> {
    if rc < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what)
}

pub(crate) fn grab(fd: BorrowedFd<'_>, on: bool) -> io::Result<()> {
    // SAFETY: EVIOCGRAB takes the integer 1 or 0 by value (§5.3), passed as a full unsigned long.
    check(unsafe { ioctl(fd.as_raw_fd(), EVIOCGRAB, c_ulong::from(on)) })
}

pub(crate) fn select_monotonic(fd: BorrowedFd<'_>) -> io::Result<()> {
    let id: c_int = CLOCK_MONOTONIC;
    // SAFETY: EVIOCSCLOCKID reads one i32 (the clock id) through the pointer, which outlives the call.
    check(unsafe { ioctl(fd.as_raw_fd(), EVIOCSCLOCKID, &id as *const c_int) })
}

pub(crate) fn axis_range(fd: BorrowedFd<'_>, axis: u16) -> io::Result<AxisRange> {
    if axis > ABS_MAX {
        return Err(invalid("axis out of range"));
    }
    let mut range = AxisRange::default();
    // SAFETY: EVIOCGABS writes one `struct input_absinfo` (six i32, 24 bytes), which `AxisRange` mirrors in repr(C).
    check(unsafe { ioctl(fd.as_raw_fd(), eviocgabs(axis), &mut range as *mut AxisRange) })?;
    Ok(range)
}

pub(crate) fn key_is_down(fd: BorrowedFd<'_>, key: u16) -> io::Result<bool> {
    if key > KEY_MAX {
        return Err(invalid("key out of range"));
    }
    let mut bits = [0u8; KEY_BYTES];
    // SAFETY: EVIOCGKEY(len) writes at most `len` bytes of key bits; the buffer holds exactly KEY_BYTES.
    check(unsafe { ioctl(fd.as_raw_fd(), eviocgkey(KEY_BYTES), bits.as_mut_ptr()) })?;
    let key = usize::from(key);
    Ok(bits[key / 8] >> (key % 8) & 1 == 1)
}

pub(crate) fn slot_values(fd: BorrowedFd<'_>, axis: u16, slots: usize) -> io::Result<Vec<i32>> {
    if axis > ABS_MAX || slots > MAX_SLOTS {
        return Err(invalid("axis or slot count out of range"));
    }
    // `{ u32 code; i32 values[slots] }`: the code first, then one value per slot.
    let mut buf = vec![0i32; slots + 1];
    buf[0] = i32::from(axis);
    // SAFETY: EVIOCGMTSLOTS(len) reads the code and writes at most `len` = 4 × (slots + 1) bytes, the buffer's size.
    check(unsafe { ioctl(fd.as_raw_fd(), eviocgmtslots(4 * (slots + 1)), buf.as_mut_ptr()) })?;
    buf.remove(0);
    Ok(buf)
}

pub(crate) enum Capability {
    Event,
    Key,
    Absolute,
    Property,
}

/// EV_MAX and INPUT_PROP_MAX of `linux/input-event-codes.h`.
const EV_MAX: u16 = 0x1f;
const INPUT_PROP_MAX: u16 = 0x1f;
/// Keys below this are the keyboard range, never declared (SR-4).
const FIRST_BUTTON: u16 = 0x100;

pub(crate) fn uinput_enable(fd: BorrowedFd<'_>, what: Capability, code: u16) -> io::Result<()> {
    let (request, valid) = match what {
        Capability::Event => (UI_SET_EVBIT, code <= EV_MAX),
        Capability::Key => (UI_SET_KEYBIT, (FIRST_BUTTON..=KEY_MAX).contains(&code)),
        Capability::Absolute => (UI_SET_ABSBIT, code <= ABS_MAX),
        Capability::Property => (UI_SET_PROPBIT, code <= INPUT_PROP_MAX),
    };
    if !valid {
        return Err(invalid("capability code out of range"));
    }
    // SAFETY: the UI_SET_*BIT requests take the code by value (§5.3), passed as a full unsigned long.
    check(unsafe { ioctl(fd.as_raw_fd(), request, c_ulong::from(code)) })
}

pub(crate) fn uinput_axis(fd: BorrowedFd<'_>, axis: u16, range: AxisRange) -> io::Result<()> {
    if axis > ABS_MAX {
        return Err(invalid("axis out of range"));
    }
    let setup = UinputAxis { code: axis, range };
    // SAFETY: UI_ABS_SETUP reads one `struct uinput_abs_setup` (28 bytes), which `UinputAxis` mirrors in repr(C).
    check(unsafe { ioctl(fd.as_raw_fd(), UI_ABS_SETUP, &setup as *const UinputAxis) })
}

/// `name` is cut to 79 bytes, leaving the terminating NUL.
pub(crate) fn uinput_identity(fd: BorrowedFd<'_>, id: DeviceId, name: &str) -> io::Result<()> {
    let mut setup = UinputSetup { id, name: [0; 80], ff_effects_max: 0 };
    let len = name.len().min(79);
    setup.name[..len].copy_from_slice(&name.as_bytes()[..len]);
    // SAFETY: UI_DEV_SETUP reads one `struct uinput_setup` (92 bytes), which `UinputSetup` mirrors in repr(C).
    check(unsafe { ioctl(fd.as_raw_fd(), UI_DEV_SETUP, &setup as *const UinputSetup) })
}

pub(crate) fn uinput_create(fd: BorrowedFd<'_>) -> io::Result<()> {
    // SAFETY: UI_DEV_CREATE takes no argument (§5.3).
    check(unsafe { ioctl(fd.as_raw_fd(), UI_DEV_CREATE) })
}

/// true if anything is reported for the descriptor (data, error or hang-up); false on timeout or EINTR.
pub(crate) fn wait_readable(fd: BorrowedFd<'_>, timeout_ms: i32) -> io::Result<bool> {
    if timeout_ms < 0 {
        return Err(invalid("negative timeout"));
    }
    let mut entry = PollFd { fd: fd.as_raw_fd(), events: POLLIN, revents: 0 };
    // SAFETY: poll reads and writes one `struct pollfd`; nfds is 1, the entry outlives the call.
    let rc = unsafe { poll(&mut entry, 1, timeout_ms) };
    if rc < 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(EINTR) { Ok(false) } else { Err(error) };
    }
    Ok(rc > 0)
}

/// CLOCK_MONOTONIC, seconds.
pub fn monotonic() -> f64 {
    let mut ts = Timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: clock_gettime writes one `struct timespec` (two i64 on x86_64); it cannot fail for CLOCK_MONOTONIC with a valid pointer.
    unsafe { clock_gettime(CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as f64 + ts.tv_nsec as f64 / 1e9
}

pub const SIGURG: i32 = 23;

/// Blocks SIGURG for the calling thread: from then on one that is sent stays pending (§12.7). Cannot fail.
pub fn block_urgent() {
    // SAFETY: pthread_sigmask reads one `sigset_t` (128 bytes, mirrored by `SigSet`); `how` is SIG_BLOCK (0); the old
    // mask may be null. It cannot fail with these arguments.
    unsafe { pthread_sigmask(SIG_BLOCK, &URGENT, std::ptr::null_mut()) };
}

/// Takes a pending SIGURG; false if there is none. Never waits.
pub fn take_urgent() -> bool {
    let zero = Timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: sigtimedwait reads one `sigset_t` (`SigSet`) and one `struct timespec`; the place for the details may be
    // null; with a zero timeout it returns at once, the signal number or -1 (§12.7).
    unsafe { sigtimedwait(&URGENT, std::ptr::null_mut(), &zero) == SIGURG }
}
