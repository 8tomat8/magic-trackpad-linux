# mt2d — specification

`mt2d` is a small user-space driver that makes the pointer of an Apple Magic Trackpad 2 on a Linux Wayland desktop move as it does on a Mac, lets a two-finger scroll carry on after the fingers have lifted, and leaves everything else the trackpad does to the desktop. This document is the complete and only input for building it. Everything needed — behavior, algorithms, data formats, kernel interfaces, settings, failure handling, security requirements, code shape and tests with expected values — is stated here. Where the text says **must**, an implementation that deviates is wrong; a needed deviation is reported, not improvised.

Every number in this document is either taken from a named primary source (cited as **[S-n]**, list in §19) or is a **chosen default** with its reason. §17 collects them.

---

## 1. What the user gets

The driver does two things. It makes the pointer follow a single finger the way it does on a Mac, and it lets a two-finger scroll carry on after the fingers have lifted. Everything else stays with the parts of the desktop that already do it.

| Interaction | Result | Done by |
|---|---|---|
| One finger moves | The pointer moves with Apple's speed-dependent acceleration (§9) | `mt2d`, by changing how far the finger appears to travel (§8) |
| Two fingers lift while scrolling | The scroll carries on and fades out, in every application (§10.1) | `mt2d`, by keeping the two touches on the virtual touchpad and moving them on |
| A finger lands while a scroll is carrying on | The scroll stops at once and stays stopped. A tap that only stops it is no click. The finger is passed on as soon as it moves or presses (§10.1 "Catch") | `mt2d`, by stopping the two touches where they are and holding the new one back |
| A scroll is carrying on and another window or desktop comes up | It ends there; it is not carried into what comes up (§10.1 "Halt") | a compositor script of five lines sends one signal (§14.5), and `mt2d` stops the two touches |
| A scroll is carrying on and a modifier key goes down or up (optional; needs `keyd`) | It ends there, so that it is not taken for something else — a scroll with Ctrl held is a zoom (§14.6) | a reader of `keyd`'s layer changes, installed by root, sends the same signal |
| Tap, physical click, drag, two-finger scrolling, pinch, three- and four-finger gestures | Whatever the desktop is configured to do | libinput, the compositor and its gesture plugin (§2, §14.3). They work from the touches the driver passes on; §8.5 says where that can make libinput conclude something other than it would from the real trackpad, how large the effect is, and what the user can set |
| A contact that is too small to be a touch, or as large as a palm | Not passed on (§7.3) | `mt2d`, by the rule and the thresholds libinput has for this trackpad today |

One optional part exists beside the driver. The driver does not need it, and it is not built (§10.2):

| Part | Result |
|---|---|
| W — click feel | The strength of the trackpad's own click, or a silent click, set once by a separate small tool that writes to the trackpad |

Where each part of the Mac-like behaviour comes from:

| Behaviour | Comes from |
|---|---|
| Mac-like pointer | `mt2d` (§8, §9) |
| Three fingers left/right = back/forward | a gesture plugin, if one is installed (§2); one that acts on every touchpad acts on the virtual one |
| Two fingers scroll in all four directions, and nothing else scrolls | libinput's two-finger scrolling, the default for a multi-touch pad [S-8] |
| No desktop switching by swipe | the gesture plugin's configuration (§2) |
| Scrolling slower and smooth | the compositor's per-device scroll speed and the applications' own factors (§14.3) |
| Scrolling carries on after lift-off in every application | `mt2d` (§10.1); no other layer of the desktop does it for every application |

Out of scope, by decision: interpreting taps, clicks or gestures for the desktop; producing scroll or button events; a keyboard or key events of any kind; a graphical tool; a network or D-Bus interface; other devices. The driver never writes to the trackpad.

## 2. Target environment

| Item | Value | Source |
|---|---|---|
| System | x86_64, Linux 7.4, KDE Plasma (Wayland), KWin 6.8.4, libinput 1.33.1, systemd user session | developed and tested on |
| Device | Apple Magic Trackpad 2, USB vendor `0x05AC` product `0x0265`; over Bluetooth vendor `0x004C`, same product | observed; [S-7] lists both IDs |
| Kernel driver | `hid_magicmouse`, built in/loaded | observed (`/sys/module/hid_magicmouse`) |
| Device nodes | `/dev/input/eventN`, owner `root:input`, mode 0660, no ACL for the desktop user; the user is not in group `input` | observed |
| `/dev/uinput` | must be open to the desktop user for reading and writing; udev rules of common desktop packages (KDE Connect, `steam-devices`) grant that | observed |
| Rust | rustc/cargo 1.101.0, edition 2024, target `x86_64-unknown-linux-gnu` only | observed |
| Key remapper | optional: `keyd`. With a wildcard id match it takes keyboards only, as its manual states [S-12] | [S-12] |

Facts about the desktop that shaped the defaults (OQ-8):

- A KWin gesture plugin such as *InputActions* can act on every touchpad, for example to turn a three-finger swipe into the mouse's back / forward button. Such a plugin also acts on the virtual touch surface of §6.
- Without such a plugin, KWin 6.8.4 is reported to switch desktops on every three-finger swipe and on four-finger swipes to the left and right, with no setting to turn that off.
- Applications multiply touchpad scroll distances by factors of their own: Chrome by 12 and Ghostty by 10 unless told otherwise. Reported for one 30 mm two-finger sweep on a plain virtual touchpad, without coasting and with the applications' unchanged factors: 942 px in Chrome, 1166 px in Firefox, 28 lines in Ghostty.
- On a Mac a scroll carries on for a moment after the fingers lift, in every application.
- The compositor keeps the scroll direction ("natural scrolling") per device; a new virtual touchpad does not inherit it from the real one.
- Tap-to-click is assumed to be on; with it off, see §8.7.

Facts about the trackpad as the kernel presents it [S-2] — the driver **must** read them at run time and not hard-code them; they are listed for tests and for understanding:

- Multitouch protocol type B with 16 slots; properties "button pad" and "pressure pad"; one physical button reported as `BTN_LEFT`.
- `ABS_MT_POSITION_X` −3678…3934, `ABS_MT_POSITION_Y` −2478…2587. Resolution is computed by the kernel as range ÷ size in mm (160.00 mm and 114.90 mm) and stored as an integer: 47 and 44 units/mm.
- `ABS_MT_PRESSURE` 0…253; `ABS_MT_TOUCH_MAJOR` and `ABS_MT_TOUCH_MINOR` 0…1020 (the device's 0…255 shifted left by 2).
- A contact is reported only while the trackpad itself flags it as touching; a finger that merely hovers produces no contact.
- The kernel also offers the trackpad's battery level to the desktop as a power supply (observed: an entry under `/sys/class/power_supply`); the driver has nothing to do with it.
- The kernel negates the device's Y so that Y grows toward the edge nearest the user, the same sense as pointer motion.
- **On USB the device exposes several HID interfaces and the kernel creates an input node for more than one of them, with the same name and the same capability bits. Multitouch reporting is switched on only for the interface whose USB interface protocol is 2 (boot mouse).** Observed: one node on interface 0 ("Device Management", protocol 0) and one on interface 1 ("Trackpad / Boot", protocol 2). Only the latter delivers touches. §12.2 selects it.

## 3. Security requirements and threat model

### 3.1 Assets and trust

The driver sits in the input path of a desktop session. Whoever controls it can read every touch and inject pointer input; whoever controls `/dev/uinput` can create any input device, including a keyboard. The assets are therefore: the user's input stream, the user's session, and the build machine.

Trusted: the Linux kernel; the C library, the C compiler driver and the linker that the distribution installed under `/usr` (the C library becomes part of the binary, SR-17); the Rust toolchain at the fixed path of §15.8 with its standard library; `/bin/bash` and the system utilities that `sealed.sh` and `audit.sh` call by absolute path; systemd; the compositor. Not trusted: any third-party source code; the settings file's content; the bytes arriving from device nodes; environment variables, including `PATH`; Cargo configuration outside the project.

### 3.2 Threats and answers

| # | Threat | Answer (requirement) |
|---|---|---|
| T1 | Malicious or compromised third-party code enters the build | **SR-1** No dependency: the manifest has no dependency, patch, replace or workspace tables; the lock file lists exactly one package; no build script; no procedural macro; no `.cargo` directory; no toolchain pin file. **SR-2** Every build and test command runs with `--offline --locked`, inside the sealed context of SR-16. |
| T2 | Code from outside this document is copied in | **SR-3** The implementation is written from this document, the installed kernel headers and the Rust documentation only. No source file is taken from anywhere else. |
| T3 | The process is abused to inject key presses or run programs | **SR-4** The virtual device declares only the codes of §6; no code below `0x100` (keyboard range) is ever declared. **SR-5** `/dev/uinput` is opened in exactly one place, at start-up, exactly once; it is never opened again. **SR-6** The binary's sources do not use `std::process::Command` or `std::net`. |
| T4 | Memory-safety bug at the kernel boundary | **SR-7** `unsafe` exists in one module only (`sys`), which declares exactly five foreign functions (`ioctl`, `poll`, `clock_gettime`, `pthread_sigmask`, `sigtimedwait`). **SR-8** Safe code can reach only the fixed set of typed operations of §15.2; no function takes a request number, and none is generic over the argument type. Each validates its numeric arguments before the call. |
| T5 | Malformed or hostile input events (broken device, wrong node) | **SR-9** Slot numbers, codes and counts from the device are range-checked; out-of-range events are ignored; no arithmetic on device values can overflow or index out of bounds. **SR-10** Work per loop iteration is bounded (§12.1). |
| T6 | Hostile or broken settings file | **SR-11** The parser accepts only the grammar of §11.1; every value is clamped to its range; no setting names a path, a command or a device. |
| T7 | Privilege | **SR-12** Runs as the desktop user, never as root; needs no capability. The only permission the project adds to the machine is the seat user's access to the trackpad's event nodes (§14.1). |
| T8 | The driver hangs or fails while holding the exclusive grab, leaving a dead trackpad | **SR-13** Fail-fast rules of §12.4; systemd watchdog (§14.2). The kernel releases the grab when the process ends [S-3]. |
| T9 | Local information leak | **SR-14** The process writes no file, opens no listening socket, and never logs finger positions. Its only socket is one datagram socket to the service manager's notification address (§12.5). |
| T10 | Firmware/device damage | **SR-15** `mt2d` opens the trackpad's event node read-only, opens no `hidraw` node, and never writes to the device. The only thing in this project that does is the optional, separate program of §10.2, which is not part of the driver, is never started by it, and is not built. |
| T11 | Ambient configuration makes the build or the start run something else: Cargo merges configuration files from the current directory, every directory above it and the user's Cargo home, and reads environment variables; several of those settings name a program to run in place of the compiler or the linker. A dynamically linked program loads whatever libraries the loader's environment variables name [S-15]. | **SR-16** Sealed build context. Every Cargo command of this project — build, lint, test, audit — is started by `./sealed.sh` (§15.8) and by nothing else. The script starts the toolchain's own `cargo` by absolute path with an empty environment plus a fixed list of variables, with `PATH` reduced to the toolchain directory and `/usr/bin`, and refuses to start when a Cargo configuration file exists in the project directory, in any directory above it, or in the user's Cargo home. **SR-17** Launch context. The release binary is linked statically: it has no program interpreter and needs no shared library, so the dynamic loader and its variables take no part in starting it, however it is started [S-15]. The service unit and the user guide start it by absolute path. The program reads exactly three environment variables (`NOTIFY_SOCKET`, `XDG_CONFIG_HOME`, `HOME`) and calls no library function that loads code at run time: in particular it never looks the user up in the user database (`std::env::home_dir` is not used). |
| T12 | Something outside the driver tells it what to do | **SR-18** One way in, with one effect. The driver acts on one signal only, `SIGURG`, and only by ending a following or a coast and by keeping the frames older than that moment from beginning one (§10.1 "Halt", §12.7); a signal that comes when neither is on its way changes nothing that is made after it. The driver installs no signal handler, sends no signal and reads nothing that comes with one. The compositor script that sends the signal (§14.5) reads nothing — no window, no setting — and makes one call with fixed arguments. |
| T13 | The way to the key remapper is abused: whoever can use `keyd`'s socket can rebind keys and have `keyd` run commands as root | **SR-19** The optional key sender (§14.6) brings that socket no nearer to the user or to this project's code. In its units it is opened by one program only, the distribution's `/usr/bin/keyd`, run as `keyd listen` by the system's service manager under a user id that exists for that process alone. The desktop user is not added to group `keyd`; none of these units gives a process of the user that group, and no file of this project holds it. This is said of the units of §14.6 and of nothing else: another unit of the machine may give a process of the user that group, and this part neither changes nor covers that. The process that sends the signal is given what `keyd listen` prints, on a connection it can only read; it runs as the desktop user with no capability and no group beyond the user's own, and does one thing: at a layer change it sends `SIGURG` to the process of `mt2d.service`. Its files are installed owned by root. The driver takes no part in it and knows nothing of keys. |

Residual risks, stated plainly: the process holds a writable `/dev/uinput` descriptor for its lifetime, and — because the user account can open `/dev/uinput` anyway (§2) — a compromised `mt2d` could open it again; SR-4/SR-5 make that a visible code change, not an impossibility. The pattern checks of §16.1 are tripwires for accidental violations; the actual assurance is a human review of a code base small enough to read in one sitting, which SR-1 makes possible. `sealed.sh` is itself started from an environment it does not control: an environment that already subverts the shell running it cannot be detected from inside. Such an environment presupposes an attacker who already runs code as the user — who can then open the same device nodes without `mt2d`. System-wide configuration that only root can write (`/etc/ld.so.preload`, everything under `/usr`) belongs to the trusted system.

Of SR-18: any process of the user can send that signal, as it can end the driver outright; the most it gains is a scroll that does not carry on. The script runs inside the compositor, like every script the user switches on there, and its installed copy lies in the user's home, as the unit file and the binary do; A15 holds the project's copy to its five lines.

Of SR-19: `keyd listen` is trusted as `keyd` itself is. What the sender is given tells when a modifier or another layer key goes down and up — on every keyboard `keyd` handles and at every moment, a password prompt included — not which other key is pressed, and no text. The sender runs as the desktop user, so another process of the user could read along by tracing it where the kernel allows that (`kernel.yama.ptrace_scope` 0); it would learn those moments and nothing else. A process of the user can stop the sender, which ends the halting and nothing else. None of this is said of other units of the machine: if one of them runs a process as the user with group `keyd`, a process that can trace that one has the socket, with this part or without it.

## 4. Architecture

```
 Magic Trackpad 2
      │  kernel: hid_magicmouse → evdev node, multitouch protocol B
      ▼  (exclusive grab)
 ┌───────────────────────── mt2d (one process, one thread) ──────────────────────────┐
 │ assemble frames → keep real touches (§7) → slide the lone finger (§8) → coast (§10) │
 └───────────────────────────────────────┬───────────────────────────────────────────┘
                                        ▼
        virtual touchpad "mt2d surface": the same contacts, button and timestamps
                                        ▼
        libinput (flat profile) → KWin and its gesture plugin → applications
```

Why a driver is needed at all: libinput can take a user-defined acceleration function [S-10], but KWin offers only the adaptive and the flat profile for a device [S-14] (its library contains no reference to libinput's functions for defining such a function — observed). Apple's curve therefore cannot be configured.

Why this shape: libinput stays the only interpreter of the touches, so every touchpad setting of the desktop and the gesture plugin keep working. They do not work identically in every case: libinput judges a lone finger by the travel it sees, and that is the altered travel. §8.5 states where this matters and what is done about it. The driver alters a single quantity. With the flat profile, libinput moves the pointer by a constant number of pixels `K` per millimetre of finger travel [S-16]. If the lone finger appears to travel `ppm(s) / K` millimetres for every real millimetre, the pointer moves `ppm(s)` pixels per real millimetre — Apple's curve (§9). The driver produces that apparent travel by sliding the contact over a virtual touchpad that is much larger than the real one. Two or more fingers are passed on with their true movement, so scrolling, pinching and swipes have their true size.

Why the real device is grabbed: otherwise libinput would process the same touches twice.

The virtual device is created once at start-up and lives until the process ends, whether or not the trackpad is connected (SR-5).

## 5. Kernel interfaces

All names and numbers in this section are from the installed headers [S-1] unless marked otherwise. The build **must** fail on any target other than x86_64 Linux, because the event record layout below is specific to it.

### 5.1 Event record

`struct input_event` on x86_64 is 24 bytes: seconds `i64`, microseconds `i64`, type `u16`, code `u16`, value `i32`, native byte order. Records are decoded and encoded field by field from byte slices; no pointer casts.

Reading: the node is opened read-only and non-blocking (`O_RDONLY | O_NONBLOCK`, `O_NONBLOCK` = `0o4000`; `O_CLOEXEC` is the Rust default). A read returns a whole number of records. `EAGAIN` means "nothing pending". Event time = seconds + microseconds × 10⁻⁶. The clock **must** be switched to `CLOCK_MONOTONIC` (value 1) with `EVIOCSCLOCKID` right after opening; if that fails the node is not used.

Writing to a virtual device: the same record. The time fields carry the time of the frame the event belongs to (§6); a time of zero leaves the stamping to the kernel.

### 5.2 Codes used

| Name | Value | Name | Value |
|---|---|---|---|
| `EV_SYN` | 0x00 | `EV_KEY` | 0x01 |
| `EV_ABS` | 0x03 | `SYN_REPORT` | 0 |
| `SYN_DROPPED` | 3 | `ABS_X` | 0x00 |
| `ABS_Y` | 0x01 | `ABS_MT_SLOT` | 0x2f |
| `ABS_MT_TOUCH_MAJOR` | 0x30 | `ABS_MT_TOUCH_MINOR` | 0x31 |
| `ABS_MT_POSITION_X` | 0x35 | `ABS_MT_POSITION_Y` | 0x36 |
| `ABS_MT_TRACKING_ID` | 0x39 | `ABS_MT_PRESSURE` | 0x3a |
| `BTN_LEFT` | 0x110 | `BTN_TOUCH` | 0x14a |
| `BTN_TOOL_FINGER` | 0x145 | `BTN_TOOL_DOUBLETAP` | 0x14d |
| `BTN_TOOL_TRIPLETAP` | 0x14e | `BTN_TOOL_QUADTAP` | 0x14f |
| `BTN_TOOL_QUINTTAP` | 0x148 | `INPUT_PROP_POINTER` | 0x00 |
| `INPUT_PROP_BUTTONPAD` | 0x02 | | |
| `BUS_USB` | 0x03 | `BUS_BLUETOOTH` | 0x05 |
| `ABS_MAX` | 0x3f | `KEY_MAX` | 0x2ff |

### 5.3 ioctl requests

A request number is `dir << 30 | size << 16 | type << 8 | nr` with `dir`: none 0, write 1, read 2 (`asm-generic/ioctl.h`). The constants **must** be built from these parts in code; the hexadecimal values are given for the tests.

| Request | Parts | Value | Argument |
|---|---|---|---|
| `EVIOCGRAB` | write, `'E'`, 0x90, 4 | `0x40044590` | the integer 1 (grab) or 0 (release), passed **by value** |
| `EVIOCSCLOCKID` | write, `'E'`, 0xa0, 4 | `0x400445a0` | pointer to an `i32` holding the clock id |
| `EVIOCGABS(a)` | read, `'E'`, 0x40 + a, 24 | `0x80184540 + a` | pointer to `struct input_absinfo` |
| `EVIOCGKEY(96)` | read, `'E'`, 0x18, 96 | `0x80604518` | pointer to 96 bytes (bit n = key n is down) |
| `EVIOCGMTSLOTS(len)` | read, `'E'`, 0x0a, len | for 16 slots, len 68: `0x8044450a` | pointer to `{ u32 code; i32 values[n] }`, len = 4 × (n + 1) |
| `UI_DEV_CREATE` | none, `'U'`, 1, 0 | `0x5501` | none |
| `UI_DEV_SETUP` | write, `'U'`, 3, 92 | `0x405c5503` | pointer to `struct uinput_setup` |
| `UI_ABS_SETUP` | write, `'U'`, 4, 28 | `0x401c5504` | pointer to `struct uinput_abs_setup` |
| `UI_SET_EVBIT` / `KEYBIT` / `RELBIT` / `ABSBIT` / `PROPBIT` | write, `'U'`, 100 / 101 / 102 / 103 / 110, 4 | `0x40045564` / `65` / `66` / `67` / `6e` | the code, **by value** |

Structures (all `repr(C)`): `input_absinfo` = six `i32` (value, minimum, maximum, fuzz, flat, resolution), 24 bytes. `input_id` = four `u16` (bustype, vendor, product, version), 8 bytes. `uinput_setup` = `input_id`, `name[80]` (NUL-terminated), `ff_effects_max: u32`, 92 bytes. `uinput_abs_setup` = `code: u16`, two bytes padding, `input_absinfo`, 28 bytes.

The exclusive grab makes this process the only reader of the node; the kernel drops it when the descriptor is closed, including at process death [S-3].

### 5.4 Multitouch protocol B [S-3]

The device keeps one state per slot. `ABS_MT_SLOT` selects the slot that following `ABS_MT_*` events apply to; the selection **persists across frames** and is not repeated when it does not change. `ABS_MT_TRACKING_ID` ≥ 0 starts a contact in the selected slot, −1 ends it. Unchanged values are not sent again. `SYN_REPORT` ends a frame. `EV_KEY`/`BTN_LEFT` carries the physical button.

### 5.5 Lost events [S-3]

When the kernel's buffer overflows it inserts `SYN_DROPPED`. From that event up to and including the next `SYN_REPORT`, all events are discarded; then the complete state is read back with ioctls and replaces the tracked state: the selected slot (`EVIOCGABS(ABS_MT_SLOT).value`), for each of tracking id, X, Y, pressure, touch major and touch minor the per-slot array (`EVIOCGMTSLOTS`), and the button (`EVIOCGKEY`, bit `BTN_LEFT`). The same read-back is done once when the node is opened.

### 5.6 Creating a virtual device [S-1][S-3]

Open `/dev/uinput` write-only and non-blocking. Then, in this order: enable each event type (`UI_SET_EVBIT`), each key, absolute axis and property; for each absolute axis `UI_ABS_SETUP`; `UI_DEV_SETUP` with identity and name; `UI_DEV_CREATE`. After creation no capability can be added. The kernel sets up the slot bookkeeping itself from the maximum of `ABS_MT_SLOT` [S-6]. Events are written as records (§5.1); one `write` per frame, ending with `SYN_REPORT`. The device disappears when the descriptor is closed.

### 5.7 sysfs layout used for discovery (observed)

For an event node `eventN`, with `B` = `<sysfs>/class/input/eventN/device`: `B/name`, `B/id/vendor`, `B/id/product`, `B/id/bustype` (four hexadecimal digits each, e.g. `05ac`, `0003`), `B/capabilities/abs` (space-separated hexadecimal words; the **last** word holds bits 0–63, the one before it bits 64–127). `B/device` is a link to the HID device; for USB its parent directory is the USB interface, so the interface protocol is the file `B/device/../bInterfaceProtocol` (two hexadecimal digits). All files end with a newline.

## 6. Virtual device

One device. Identity: bus `BUS_BLUETOOTH`, vendor `0x4D54`, product `0x0001`, version 1, name `mt2d surface`.

- The vendor value is a **chosen default** (ASCII "MT"). It must not be Apple's, so that libinput's Apple-specific device quirks [S-7] are not applied a second time to contacts this driver has already filtered, and no entry for it exists in the machine's hardware database or libinput quirk files (checked).
- The bus is chosen for one effect: libinput pairs a built-in touchpad with the keyboard and switches it off while typing [S-9]. udev marks a touchpad as built-in or external only if it has a bus parent, which a virtual device has not [S-11]; without that mark libinput 1.33 takes a touchpad for external if its bus is Bluetooth and for built-in otherwise [S-16]. The real trackpad is external, and so must be its stand-in.

Capabilities:

- `EV_KEY`: `BTN_LEFT`, `BTN_TOUCH`, `BTN_TOOL_FINGER`, `BTN_TOOL_DOUBLETAP`, `BTN_TOOL_TRIPLETAP`, `BTN_TOOL_QUADTAP`, `BTN_TOOL_QUINTTAP`.
- `EV_ABS`: `ABS_X`, `ABS_Y`, `ABS_MT_POSITION_X`, `ABS_MT_POSITION_Y`, each 0…2 000 000 with resolution 1000 units/mm, fuzz 0, flat 0; `ABS_MT_SLOT` 0…15; `ABS_MT_TRACKING_ID` 0…65535.
- Properties: `INPUT_PROP_POINTER`, `INPUT_PROP_BUTTONPAD`.

No pressure axis and no contact-size axis: the driver has already decided which contacts are touches (§7.3), and libinput disregards pressure on a pad of this kind anyway [S-16]. udev classifies a device as a touchpad when it has absolute X/Y, `BTN_TOOL_FINGER`, no pen tool and not the "direct" property [S-6].

Chosen defaults: the surface is 2000 mm square, with the real pad mapped onto its centre, so that a contact can slide a long way before it reaches an edge (§8.2 gives the budget); 1000 units/mm (1 µm) makes rounding invisible; 16 slots, the number the kernel driver sets up for the real pad [S-2], so that slot numbers pass through unchanged.

A **surface frame** is: a time, the state of the physical button, and a list of touches, each with a slot (0…15), a life (§7.3) and a position in mm, in ascending slot order. Two touches with the same slot and the same life are the same touch; with the same slot and different lives they are two touches.

Writing a surface frame to the device begins with two adjustments:

- *Time.* A frame is never written with an earlier time than the frame written before it: the later of the two times is used.
- *Replaced contact.* If a slot holds a touch in this frame and held a touch with a different life in the frame written before, one contact has taken the place of another without a frame in between; this can happen after lost events (§5.5). The kernel's protocol requires the two to be told apart by their tracking ids [S-3]. libinput takes no notice of a new tracking id in a slot it believes occupied, and treats an end and a beginning of a touch inside one report as a kernel fault [S-16]. So the frame written before is first written once more without those touches — same button state, this frame's time — as a report of its own, by the rules below; only then is this frame written, compared with that one.

Then, compared with the frame written before it:

1. For every slot that had a touch and has none now: `ABS_MT_SLOT` = slot, `ABS_MT_TRACKING_ID` = −1.
2. For every touch, in slot order: if the slot had no touch before, `ABS_MT_TRACKING_ID` = a new id (ids count 1, 2, …, 65535, then 1 again); `ABS_MT_POSITION_X`, `ABS_MT_POSITION_Y`, each if its value differs from the one last written for that slot (always for a new touch). If at least one of these is due for the touch, `ABS_MT_SLOT` = its slot is written before them; a touch for which none is due gets no event at all, not even the slot selector. Position in units = `round(mm × 1000)` (round half away from zero), clamped to 0…2 000 000.
3. If the number of touches changed: release the previous `BTN_TOOL_*` (if any), press the one for the new count (1 → `FINGER`, 2 → `DOUBLETAP`, 3 → `TRIPLETAP`, 4 → `QUADTAP`, 5 or more → `QUINTTAP`; none for 0), and write `BTN_TOUCH` 1 if the count has become non-zero, 0 if it has become zero.
4. If there is at least one touch: `ABS_X`, `ABS_Y` = position of the first, each if it differs from the value last written (always the first time).
5. If the button state changed: `BTN_LEFT` 1 or 0.
6. If anything was queued: `SYN_REPORT`, and all of it in one `write`. Nothing queued: no write.

**What reaches the device.** These rules settle two things about every frame that is written, and whoever needs them takes them from here. Its *device time* is the time its events carry: its own, or that of the frame written before it if that is later. And it *reaches the device* only if something is queued for it: a frame with the same button state, the same touches and the same positions in units as the frame written before queues nothing, and libinput never learns of it. The encoder's `put` (§15.3) gives both answers: it returns the device time, and whether the frame made a report.

Every event of the frame carries the frame's time (§5.1). The kernel uses a supplied time if it is greater than zero, not in the future and not more than ten seconds old, and otherwise stamps the events itself [S-6]. Passing the trackpad's own frame times on keeps libinput's speed and plausibility calculations on the real timing even when the driver was scheduled late and writes two frames in quick succession.

## 7. Contacts

### 7.1 Coordinates and time

Positions are in millimetres, measured from the corner of the pad that is top left as the user sees it: `x = (raw_x − min_x) / res_x`, `y = (raw_y − min_y) / res_y`, x to the right, y toward the user. `W` and `H` are the pad's extent `(max − min) / res`. If the kernel reports resolution 0 the node is rejected. With `pad.flip = on` every position is replaced by `(W − x, H − y)` before anything else, for a trackpad that lies turned by 180°. Time is `f64` seconds on `CLOCK_MONOTONIC`.

### 7.2 Frames

The **link** turns events into frames (§5.4, §5.5). A frame is: time (of the `SYN_REPORT`), the physical button state, and one sample per occupied slot: slot, tracking id, x, y, pressure, touch major, touch minor. Events for a slot number outside 0…slots−1 are ignored (SR-9); the slot count is `ABS_MT_SLOT.maximum + 1`, capped at 16.

### 7.3 Which contacts are touches

The kernel driver already withholds contacts that the trackpad itself reports as not touching [S-2]. On top of that libinput applies, for this trackpad, a size rule to decide when a contact is a touch and when it is a palm; the thresholds come from its quirk file for this device [S-7] and the form of the rule from its source [S-16]. The driver applies the same rule, so that the finished machine treats contacts as it does today.

The driver keeps one record per slot: tracking id and the flags `touching` and `palm`, both false for a new record. A slot whose tracking id changed is a new record. Per frame, with `major` and `minor` the two size readings, `D = contact.down_size` and `U = contact.up_size`:

1. `palm` becomes true, and stays true until the contact is gone, if `reject.palm_size > 0` and (`major > reject.palm_size` or `minor > reject.palm_size`).
2. If not `touching`: it becomes true if (`major > D` and `minor > U`) or (`major > U` and `minor > D`). If `touching`: it becomes false if `major < U` or `minor < U`. With `D = 0` every contact is touching from its first frame.

A contact is **shown** — passed on to the surface — while it is `touching` and not `palm`. Whenever a record becomes shown — for the first time, or again after not being shown — it is given the next **life**: a number from one counter for all slots, which starts at 1, goes up by one each time, wraps around and is never reset. The record also notes that frame's time `t0` and its centred position `u0` (§8.1). The life is what tells one touch on the surface from the next in the same slot (§6). Pressure plays no part: libinput disregards the pressure axis of a pad whose pressure is a real force reading, as this one's is [S-2][S-16].

### 7.4 Holding a contact still

A shown contact is **held** in a frame — its position on the surface does not change — if any of these applies:

- `lift.hold_size > 0` and `major < lift.hold_size`;
- `lift.hold_pressure > 0` and `pressure < lift.hold_pressure`;
- `button.freeze_fingers = on`, the physical button is down, and the contact was shown in the frame in which the button went down.

The first two are for a finger that is leaving the pad: its last readings can wander and tug the pointer, and a contact that has become small or light is on its way off. The third is for clicking with one finger and moving with another: the clicking finger stays where it was, and a finger that lands after the press is the one that moves the pointer. All three are off by default; without them the contacts are passed on as libinput would see them from the real trackpad.

## 8. The mirror

### 8.1 Position on the surface

A contact at pad position `(x, y)` has the **centred position** `u = (1000 + x − W/2, 1000 + y − H/2)` mm: the real pad laid onto the centre of the surface. Its position on the surface is `p = u + o`, where `o` is the contact's **offset**. The mirror also keeps one **shared offset** `G`, which is zero whenever no contact is shown.

A contact that becomes shown gets `o = G`. Contacts that are down together therefore keep their true distances and directions to one another; the whole pad appears shifted by `G`.

### 8.2 Per frame

After §7, with *free* meaning shown and not held:

1. A held contact keeps `p`; its offset becomes `p − u`.
2. If exactly one contact is free, it is the **lone finger**. Let `d` be the change of its `u` since the previous frame; `d` is zero in the first frame in which it is the lone finger. `s = meter.push(t, |d|)` (§9.3). If the contact is fresh (§8.7), `step = d`: it moves exactly as the real finger does. Otherwise `w = ppm(s) / K` (§8.4) and `step = limit(w × d)` (§8.3). `p ← p + step`; its offset becomes `p − u`. The meter is restarted (§9.3) whenever the lone finger is not the contact that was the lone finger in the previous frame.
3. If no contact or more than one is free, every free contact keeps its offset: it moves exactly as the real finger does.
4. Every `p` is clamped to 0…2000 mm in both axes, and the offset set to `p − u`.
5. `G` becomes the offset of the free contact with the lowest slot. If contacts are shown but none is free, `G` keeps its value. If none is shown, `G = 0`.
6. Every shown contact that is fresh and now lies farther than `fresh.guard_mm` from its `u0` stops being fresh (§8.7).

The surface frame for this pad frame has the pad frame's time and button state and one touch per shown contact: its slot, its life and `p`.

Budget: the offset grows by `(w − 1)` times the lone finger's travel. With the default settings `w` is 0.30 for a slow finger and 2.39 at 400 mm/s (§16.3), so one sweep across the whole pad shifts the surface position by at most about 225 mm; the limiter of §8.3 bounds any setting to 1500 mm/s, which over the half second a fast sweep lasts is 750 mm. Both are inside the 919 mm between the mapped pad and the surface's edge. The offset returns to zero when all fingers are up.

### 8.3 Limiter

libinput discards the movement of a touch as a device fault when, scaled to a 12 ms frame interval, it exceeds 20 mm, or exceeds the previous frame's movement by more than 7 mm [S-16][S-10]. Real fingers stay below that; an enlarged step might not. So, for the lone finger, with `dt` the time since the previous pad frame and `n = 0.012 / dt` (if `dt ≤ 0` the step is zero):

- `m = |w × d| × n`; `allowed = min(18, m_prev + 6)`;
- if `m > allowed`, the step is shortened to the length `allowed / n`; the rest is dropped, not made up later;
- `m_prev` becomes the value actually used, `min(m, allowed)`. It is zero whenever the meter is restarted. A step of a fresh contact (§8.2) is not limited; it sets `m_prev = |d| × n`.

18 and 6 are chosen defaults: a tenth and a seventh below libinput's limits. They cap the pointer at 1500 mm/s on the surface — `1500 × K` pixels per second, 17 500 at the default factor — and are reached, at the default settings, only by movements far faster than a hand makes.

### 8.4 The constant `K`

`K = 0.2968 × (1000 / 25.4) × pointer.flat_factor` pixels per millimetre on the surface: 11.685 at the default factor 1. The first two numbers are libinput's constant for touchpads under the flat profile and its normalization of touchpad movement to 1000 units per inch; the factor is `1 +` the compositor's pointer-speed setting for the device, a value from −1 to 1, with a floor of 0.005 [S-16]. `pointer.flat_factor` must be given the value that matches the compositor's setting for `mt2d surface`; with the speed slider in the middle it is 1.

### 8.5 Limits of the method

- The curve applies to a finger that is alone. While a second finger rests on the pad — a thumb, say — libinput decides what the moving finger does, and if it moves the pointer it does so at the flat rate `K`, without Apple's curve (OQ-5). `button.freeze_fingers` covers the commonest case, a thumb that clicks while another finger drags.
- libinput's own filters see surface positions. Rules that depend on where a touch lies relative to the pad's edges do not apply, because no touch is ever near an edge of the surface.
- libinput judges a lone finger by what it sees on the surface. Every rule of its own that compares a lone finger's travel or speed with a fixed number therefore meets the stretched or shrunk value — between 0.30 and 2.39 times the real one at the default settings — not the real one. Two or more moving fingers are not affected: their travel is passed on unchanged. The cases known in libinput 1.33.1 [S-16]:
  - *Tap or movement.* A touch that ends within 180 ms and has stayed within 1.3 mm of where it began is a tap — a click, if tap-to-click is on. §8.7 makes this decision come out as it does for the real trackpad. One case is left: a tap by a second finger while the first has been down for longer than `fresh.guard_ms`. libinput accepts it only while the first finger, as it sees it, is within 1.3 mm of its start. A first finger that has since crept slowly — by anything from 1.3 mm up to 4.3 mm — still counts as resting, where the real trackpad would say it moved; one that has jerked quickly by less than 1.3 mm may count as moved. The effect is one two-finger tap accepted or refused differently.
  - *Jitter filter.* libinput can hold a touch still until it has moved 0.25 mm from the place last reported. For the real trackpad libinput's own device entry switches this filter off [S-7]. For a device it has no entry for, the filter starts off, and libinput switches it on by itself once it sees one finger's x position step right, left and right again in successive reports — which a finger at rest can produce. On the surface 0.25 mm are up to 0.82 mm of slow real travel, enough to be felt in fine positioning. §14.3 gives the entry that switches the filter off for `mt2d surface` too; once that entry has taken effect — which needs a new session, see there — this case does not arise.
  - *Thumb by speed.* A finger that lands more than 35 mm beside or 25 mm above or below one that has been moving faster than 20 mm/s is taken for a resting thumb and not for the start of a scroll. On the surface, 20 mm/s is reached at 37 mm/s of real speed, so between those two speeds such a finger is treated as an ordinary second finger where the real trackpad would ignore it.
  - *Hold.* A resting finger's "hold" ends when it has moved 0.5 mm as seen, which can be up to 1.6 mm of slow real travel. Nothing is known to depend on it.

### 8.6 Clearing

When the trackpad disappears the mirror forgets all records and sets `G = 0`, and the service calls the output's `reset` with the present time (§15.3). A reset drops whatever the output still keeps or has scheduled — ghosts, a deadline, a tick (§10.1) — and writes at once one surface frame with no touch and the button up. A reset is not the same thing as a frame with no touch: such a frame is a lift-off, which the coast stage may answer by letting the touches run on.

### 8.7 Fresh touches

libinput decides whether a touch is a tap by how far it has moved from where it began: more than 1.3 mm, and it is a movement; less, and lifted within 180 ms, and it is a tap. While it is undecided it also withholds the pointer's motion [S-16][S-9]. It measures that distance on the surface, where a slow finger's travel is shrunk to as little as 0.30 of the real one. Without a precaution a real movement of up to 3.1 mm made within those 180 ms would stay below 1.3 mm on the surface and end as a tap, where the real trackpad reports a movement — for instance 2 mm in 160 ms, lifted at 168 ms, would be 0.77 mm.

The precaution: a contact is **fresh** in the frame in which it becomes shown (time `t0`, centred position `u0`, §7.3) and in every later frame at a time `t` until the first of these: `t − t0 > fresh.guard_ms / 1000`; the end of a frame in which it lay farther than `fresh.guard_mm` from `u0` (§8.2 step 6); a frame in which the mirror is clicked. A contact that has stopped being fresh does not become fresh again in the same life. While the lone finger is fresh its travel is not altered and not limited (§8.2 step 2). With `fresh.guard_ms = 0` a contact is fresh only in the frame in which it appears, in which it does not move anyway.

The mirror is **clicked** from a frame in which the physical button goes down while at least one contact is shown, until a frame in which no contact is shown. While it is clicked no contact is fresh, old or new. The reason: a press of the button ends every tap decision in libinput until all fingers have lifted [S-16], so nothing is left to protect, and without this exception a finger that drags with the button held would start at the flat rate.

What this gives: as long as a touch is fresh, its position on the surface is its real position shifted by a constant, so libinput sees its real travel from where it began and decides exactly as it would for the real trackpad — a movement of more than 1.3 mm is a movement, in the same frame; anything less is a tap. That covers a tap, the second touch of a double tap and the start of a tap-and-drag: libinput decides each of them within 180 ms of the touch's start and within 1.3 mm of it. (A contact that is held, §7.4, is the user's own departure from this.) The defaults, 200 ms and 1.6 mm, are chosen: libinput's 180 ms and 1.3 mm [S-16] plus 20 ms and 0.3 mm, so that neither rounding nor a slightly different value in another version reopens the gap (OQ-8).

What it costs: while a lone finger is fresh the pointer moves at the flat rate `K` and not on Apple's curve. How far that goes:

- The fresh phase does not end exactly at 1.6 mm. The report that takes the contact past that distance is still passed on whole, so the unaltered travel is 1.6 mm plus the rest of that one report's movement — at 400 mm/s and 125 reports a second a single report is 3.2 mm. The rule is kept this simple on purpose: cutting that report in two would not change any decision of libinput's, and the difference is one report's travel at a speed at which it does not matter.
- If the finger stays near where it landed, the phase lasts the whole 200 ms. At 5 mm/s that is 1 mm at `K` instead of on Apple's curve: 7.8 pixels more.
- At most, for 1.6 mm of slow travel: 19 pixels where Apple's curve gives 6.

How much of it is seen depends on libinput. While libinput is still weighing a tap — tap-to-click on, the touch younger than 180 ms and within 1.3 mm of its start, no press of the button — it withholds the pointer's motion anyway; then only the tail shows, the travel beyond 1.3 mm or the 20 ms after its timeout. Whenever libinput is not weighing a tap, all of it shows. That is always so with tap-to-click off. With tap-to-click on, it is the exception: the common cause, the physical button, is taken out by the clicked rule, and what remains are touches that libinput has already ruled out as taps for a reason the driver does not see. `fresh.guard_ms = 0` switches the whole rule off, and is the right value only when tap-to-click is off.

## 9. Pointer acceleration

### 9.1 Apple's parametric curve [S-4][S-5]

Apple's HID pointer filter maps a device speed to an accelerated speed with a three-part curve, selected by an **acceleration index** (the tracking-speed preference) from a table. The table below is the parametric curve set from Apple's published driver property list [S-5], as 16.16 fixed-point integers (divide by 65536). Missing values are 0.

| Index | GainLinear | GainParabolic | GainCubic | GainQuartic | TangentSpeedLinear | TangentSpeedParabolicRoot |
|---|---|---|---|---|---|---|
| 0 | 65536 | 0 | 0 | 0 | 524288 | 0 |
| 8192 | 60293 | 26214 | 5243 | 0 | 537395 | 1245184 |
| 32768 | 60948 | 36045 | 6554 | 0 | 543949 | 1179648 |
| 45056 | 61604 | 46531 | 7864 | 0 | 550502 | 1114112 |
| 57344 | 62259 | 57672 | 9830 | 0 | 557056 | 1048576 |
| 65536 | 62915 | 69468 | 11796 | 0 | 563610 | 983040 |
| 98304 | 63570 | 81920 | 14418 | 0 | 570163 | 917504 |
| 131072 | 64225 | 95027 | 17695 | 0 | 576717 | 851968 |
| 163840 | 64881 | 108790 | 21627 | 0 | 583270 | 786432 |
| 196608 | 65536 | 123208 | 26214 | 0 | 589824 | 786432 |

(As decimals the indices are 0, 0.125, 0.5, 0.6875, 0.875, 1, 1.5, 2, 2.5, 3.)

**Row for an index `a`** [S-4]: let `lo` be the last row whose index ≤ `a`. If `lo.index < a` and a next row `hi` exists, every one of the six parameters is `lo + (a − lo.index) / (hi.index − lo.index) × (hi − lo)`; otherwise the parameters are `lo`'s. This driver accepts `a` in 0.125…3.0 only; within that range every row has both tangent speeds non-zero and `TangentSpeedLinear < TangentSpeedParabolicRoot`, so the three-part form below is always the one that applies.

**Curve** [S-4], with `GL, GP, GC, GQ` the gains, `t0` = TangentSpeedLinear, `t1` = TangentSpeedParabolicRoot:

- `f1(x) = GL·x + (GP·x)² + (GC·x)³ + (GQ·x)⁴` — note that the gain is inside the power.
- `m0 = GL + 2·t0·GP² + 3·t0²·GC³ + 4·t0³·GQ⁴` (the slope of `f1` at `t0`), `b0 = f1(t0) − m0·t0`.
- `y1 = m0·t1 + b0`, `m1 = 2·y1·m0`, `b1 = y1² − m1·t1`.
- `f(x) = f1(x)` for `x ≤ t0`; `m0·x + b0` for `t0 < x ≤ t1`; `sqrt(m1·x + b1)` for `x > t1`.

`f` is continuous and non-decreasing.

### 9.2 Units [S-4]

Apple evaluates the curve at `x = counts_per_report × 67 / resolution` — the device's speed in inches per second if it reported 67 times a second — and multiplies the result by `96 / 67` to get screen points per report; 67 is the fixed reference rate and 96 the reference screen resolution in Apple's source. For a finger moving at `v` inches per second on a device that reports every `T` seconds this gives a cursor speed of `96 · f(k·v) / k` points per second with `k = 67·T`.

This driver therefore computes, for a finger speed `s` in mm/s:

- `x = pointer.rate_ratio × s / 25.4`
- `factor(s) = f(x) / x`, and `factor = GL` when `x < 10⁻⁹` — the ratio of output to input speed, not the curve's derivative
- pixels per millimetre of finger travel: `ppm(s) = pointer.dpi / 25.4 × factor(s) × pointer.scale`

`pointer.rate_ratio` is `k`. Its default 1.0 evaluates the curve in true inches per second, which is exact if the trackpad's report rate under macOS equals Apple's reference rate. The real rate is not published (OQ-2), which is why it is a setting. `pointer.dpi` defaults to Apple's 96. The pointer moves `ppm(s)` pixels per millimetre only if the compositor uses the flat profile for `mt2d surface` with the factor the driver has been told (§8.4, §14.3), and at display scale 1 (OQ-7).

### 9.3 Finger speed

A **velocity meter** holds samples `(time, cumulative path length)`. `restart(t)` empties it and stores `(t, 0)`. `push(t, distance)` appends `(t, previous length + distance)` and returns the speed: with `old` = the oldest stored sample whose time ≥ `t − window`, speed = `(length_now − length_old) / (t − t_old)`, or 0 if `old` is the new sample itself or the time difference is below 10⁻⁶ s. Samples older than `old` are discarded. The window is 30 ms, a chosen default: at least two reports at any plausible report rate, short enough to follow a change of speed. A restart in §8.2 uses the current frame's time. In that frame the lone finger does not move (§8.2), so its first movement, one frame later, is measured over exactly one frame interval.

## 10. Coasting, and the optional part W

Coasting (§10.1) is part of the driver. Part W (§10.2) is not: nothing else in this document needs it, and it is not built.

### 10.1 Coasting

libinput reports a two-finger scroll while the fingers move and reports its end when they lift; whether the content then keeps moving is left to each application [S-8], and not every application does it. The driver makes it happen below libinput: when two fingers lift while scrolling, their two touches stay on the surface and keep moving, ever more slowly, and are lifted only once they are at rest. libinput sees an ordinary scroll that fades out.

Coasting is one stage between the mirror and the device, the **coast stage**. It receives every surface frame of the mirror and writes surface frames; in its idle state it writes each frame unchanged. Speeds below are in mm/s on the surface, which for two fingers are the fingers' own speeds (§8.2).

**What counts.** libinput knows only the frames that reach the device, and knows them by their device times (§6). The stage therefore writes every frame through the device's one encoder, in the order in which it writes them, and what is written is delivered or the driver ends (§12.4). From it the stage takes two things. A frame the stage receives, and a call of `on_timer`, has a device time: its own time, moved up to the device time of the last frame written if that is later. The stage writes its frames with that time, and its deadline, `t_e` and ticks are counted in it. And everything below that mirrors what libinput has seen — episodes, a pair's anchors, the two tests, settled — is kept on the frames that reach the device and on no others, at their device times. The fingers themselves are measured otherwise: the velocity meters and `t_m` take every frame of the pair that comes from the mirror, with the time that frame came with, and a lift is compared with `t_m` by the time its own frame came with. A frame that is written late must not make a finger look faster, slower, or more lately moved than it was.

**Pair.** A frame with exactly two touches is a pair frame. A *pair* lasts as long as consecutive frames are pair frames with the same two touches — the same slots and the same lives (§6). A pair frame in which a slot or a life differs begins a new pair; a renewed contact is never part of the old one. The frames the stage itself writes with a ghost in them (below) are frames of the pair like the others. From its first frame the stage keeps, frame by frame:

- for each touch and for the midpoint a vector velocity meter (the rule of §9.3 with a cumulative 2-D position, window 60 ms), restarted with the pair;
- `t_m`, the time of the last frame in which the midpoint moved (at first, the time of the pair's first frame);
- its **anchors**: the positions of both touches in the pair's first frame and in every later frame that reaches the device, up to and including the first one whose time is 120 ms or more after the first frame's. These are the moments from which libinput can have begun to watch the two fingers (below). At most 32 anchors are kept; a pair that would need a thirty-third is spoiled.

Two tests compare a pair of positions with an anchor. With `a` and `b` the displacements of the two touches from where they were at that anchor:

- **apart**: `|a| > 1.2 mm` and `|b| > 1.2 mm` and the two point more than 70° apart, `a·b < 0.342 × |a| × |b|`;
- **one-sided**: one of `|a|`, `|b|` is more than 3.7 mm while the other is less than 1.8 mm.

In every frame of the pair that reaches the device the two tests are made first, against every anchor taken so far, unless the pair is already settled. Then it is seen whether the pair is **settled** from now on. It is, if all of this holds: the last anchor has been taken; in this frame or an earlier one after that, both touches were more than 1.8 mm from where they were at every anchor; and this frame's time is more than 320 ms after the last anchor's. A settled pair stays settled, and the two tests are not made for it any more.

A pair is **spoiled**, for the rest of its life, as soon as one of these holds:

1. *Not a scroll.* In a frame in which the tests are made, *apart* or *one-sided* holds for some anchor.
2. *Not alone.* Its episode (below) is tainted, or has held — in this frame or an earlier one — the button down or a touch other than the pair's two.
3. *Far apart.* In the pair's first frame the two touches are 30 mm or more apart in x, or 20 mm or more apart in y.

The pair is **alike** in a frame if the two velocities have a positive dot product and the smaller speed is at least half the larger: the two fingers are moving the same way at that moment. The pair is **a scroll** in a frame if it is alike, not spoiled, and both its touches have moved (below), that frame counted. Whether the pair was a scroll is judged in the last frame in which both touches were real. So no ghost is made, for following or for a coast, before both fingers have themselves moved far enough to rule out a tap.

**Frames with a ghost.** A frame with a ghost in it — in following or while coasting (below) — is written only if it passes. Whatever led to the frame, and whenever the timer that produces it was served: at the moment it is about to be written, and unless the pair is settled, the two tests are made on the positions it would really have. If *apart* or *one-sided* holds for some anchor, the frame is not written and the ghosts end there: in following the ghost is dropped and the frame is written as it came from the mirror; while coasting a frame with no touch is written in its place; either way the stage is idle again. This is the one place that keeps a ghost from ever being shown where libinput could take the two touches for something other than a scroll.

**Episodes.** An *episode* is an unbroken run of frames reaching the device that hold at least one touch; the next frame without a touch ends it. Frames are meant, the stage's own, not reports: the release that the encoder writes ahead of a replaced contact (§6) ends no episode, even when it leaves the device without a touch for that moment. After a contact was renewed, therefore, nothing coasts until all fingers have lifted. A touch has *moved* once it has been written farther than 1.6 mm from where it was first written, and stays so. Ghosts play no part in this: a ghost continues a touch that has moved already. When an episode ends, at time `t`, in which some touch never moved, a *wake* lasts until `t + 320 ms`. An episode whose first frame lies within a wake is *tainted*, and when a tainted episode ends a new wake of 320 ms begins.

Why these conditions. Keeping two touches down and moving them is a scroll only if libinput takes the two for scrolling fingers at that moment. libinput 1.33.1 can have decided otherwise in these ways, and each condition shuts one of them out [S-16]:

- *Pinch.* libinput begins to watch two fingers in the frame in which the second lands or, if the first had been resting, in the first frame it handles 100 ms later, and notes where both are at that moment. Measured from there, it decides for a pinch when both have moved at least 1.5 mm in directions about 80° apart or more. It makes that test when it first decides what the two are doing, and, if it decided for a scroll, again in every frame of the first 300 ms after it began to watch. After those 300 ms a scroll stays a scroll, and a pinch stays a pinch until a finger lifts, also when the fingers go on side by side. The anchors are every moment at which libinput can have begun to watch; *apart* is its test with a margin. A pair is settled only when libinput must have decided — both fingers are 1.5 mm and more from wherever it began — and its 300 ms are over. So as long as a pinch is possible the driver looks for one in every frame, from every starting point libinput can have; after that the two fingers may drift, turn back and spread as they like, because libinput no longer changes its mind.
- *Resting thumb.* When libinput first decides, and one finger has moved 4 mm while the other has moved less than 1.5 mm, it can drop the still one as a thumb if it is the lower of the two; the other finger then moves the pointer. *One-sided* is that test with a margin, whichever finger is the lower. Once libinput has decided for a scroll it does not make this test again.
- *While a ghost is kept.* libinput goes on testing every frame it is given. A ghost moves exactly as its partner does, so no new shift arises between the two; but measured from an anchor their displacements can still come to point apart, when the pair is carried back past the place where the fingers began after the fingers have shifted against each other. libinput sees only the frames that are written, at the places they really have — a timer that is served late puts the ghosts somewhere else than planned. Hence the test of every frame with a ghost at the moment it is written, and nowhere else.
- *Thumb on landing.* A finger that lands 35 mm or more beside, or 25 mm or more above or below, the one that is down can be dropped as a thumb at once; two fingers closer than that are always both taken as fingers. libinput makes that judgement when a finger lands, which is why the pair's two touches must be the only ones of their episode; 30 and 20 mm leave a margin.
- *Button.* With the button down, libinput turns the fingers' movement into pointer motion. A press also pins every finger that is down at that moment: libinput leaves such a finger out until it has moved 1.5 mm from where it was pressed, and when it comes back begins to watch the two fingers anew, at a moment the stage does not know. Hence no coast after a press until every touch has lifted.
- *Other contacts.* What libinput makes of two fingers depends on every contact that has been down since all fingers last lifted. A finger that lifts during a scroll, a pinch or a hold leaves the gesture alive for 100 ms, and a finger that lands in that time carries it on, measured from the old places. A contact dropped as a thumb when it landed is left out of tapping for as long as it lasts, so that tapping can begin anew beside it. The touches of a report are handled slot by slot, so that when one contact ends and another begins in the same report, tapping can end and begin anew in between — or a tap be given and the new contact begin a drag. The stage follows none of this. It lets a pair coast only if its two touches are the only ones of their episode: then libinput, too, started from nothing but these two. When all touches lift, a gesture ends at once, so a pair that follows a frame without a touch starts clean. A scroll that goes on after a finger was lifted and put back does not carry on; the next one does.
- *Tap.* As long as no touch has moved more than 1.3 mm from where it began, libinput can still take the touches that are down for a tap — of one finger, of two or of three — and gives it when they lift in time; meanwhile it holds their movement back. A ghost would keep such a touch down past its time, or move it out of the tap. Once a touch that counts for tapping has moved farther, tapping is over until every touch has lifted, whatever happens after that. Hence no ghost before both touches of the pair have moved: only what the fingers themselves did rules a tap out, and after that no ghost can undo a tap or bring one about.
- *Drag.* A touch that follows a tap within 220 ms can become a drag, and fingers that join it also only move the pointer; with a timed drag lock a drag can be picked up again within 300 ms of its release. A tap is a touch that stayed within 1.3 mm of its start, and it is given when the last finger that counts for it lifts — also in the middle of an episode. An episode in which every touch has moved can have held no tap and leaves nothing behind. Every other one, and every tainted one, is followed by the wake of 320 ms, which covers both times.
- *What libinput has seen.* libinput begins to watch two fingers only when a report arrives, and counts its 300 ms by the times the reports carry. A frame that changes nothing is no report, and a frame written late carries a later time than the pad frame it came from. Hence the anchors, the tests and settled on frames that reach the device, at their device times.

The limits are chosen: libinput's own values, each with a margin on the safe side — 1.2 mm and 70° for its 1.5 mm and 80°; 3.7 mm and 1.8 mm for its 4 mm and 1.5 mm; 1.8 mm for 1.5 mm; 120 ms for 100 ms; 320 ms for 300 ms and for 220 ms; 30 mm and 20 mm for 35 mm and 25 mm; 1.6 mm for 1.3 mm. The margins are for rounding and timing only; they presume that libinput sees the positions as they are written, which is one more reason for the entry of §14.3. An ordinary scroll carries on however far it goes and however the two fingers drift against each other on the way. What is still refused, on purpose (OQ-3): a scroll that begins right after a tap; a scroll in which one of the two fingers has not moved 1.6 mm; a scroll while any other contact has been down since all fingers last lifted — a third finger, a finger lifted and put back, a contact renewed — or after a press of the button, in both cases until all fingers have lifted once; two fingers that land far apart; one finger that has gone 3.7 mm before the other has gone 1.8 mm; and, only in about the first 0.44 s of a pair, fingers that have come to point apart as seen from where they began — or ghosts that would: a coast, or the wait for the second finger to lift, is cut short where it would lead back past that place after the fingers have shifted against each other. A scroll that fails to carry on in such a case is a small loss; a pinch, a drag or the pointer carried on by mistake is not acceptable.

**Following.** When a frame arrives in which exactly one touch of the pair is left and there is no other touch, the button is up, the pair was a scroll, and `coast.use = on`: the missing touch is kept as a *ghost*, with the slot and the life of the touch it continues, and following begins. Its **deadline** is that frame's time plus `coast.pause_ms`. In that frame and in every later one that contains just the remaining touch, the ghost is moved by the same displacement as that touch and both are written, if the frame passes (frames with a ghost, above). Two fingers rarely lift in the same frame; following bridges the gap so that the scroll does not end before the second finger is up. Following ends in one of four ways:

- A frame that contains any other touch, or has the button down, or whose time is later than the deadline: the ghost is dropped and the frame is written as it came.
- A frame that does not pass with the ghost in it: the same.
- No frame at all before the deadline — a finger that lies still sends nothing. `wake_at()` is the deadline, and `on_timer` then writes the frame last received from the mirror once more, without the ghost, with the time it is called with. The stage is idle again.
- A frame with no touch: launch.

**Launch.** When a frame arrives with no touch, and the previous written frame held the pair (both real, or one real and its ghost), the stage coasts if all hold: `coast.use = on`; the button is up; the pair was a scroll; the frame's time is at most `coast.pause_ms` after `t_m`, both as they came; the midpoint's speed is at least `coast.launch_speed`. Otherwise the empty frame is written as it came. The midpoint's velocity is the value its meter returned for the last written frame of the pair; while following, the meters keep running on the written pair. For a coast the initial velocity `v0` is that velocity, shortened to 800 mm/s if longer, and `t_e` is the empty frame's device time; the two touches stay, as ghosts.

**Coasting.** The coast has a tick every 8 ms from `t_e`: `wake_at()` is `t_e + n × 8 ms` for the smallest whole `n` for which that time is later than the last time the timer was served, or later than `t_e` before it has been served. `on_timer(now)` writes a frame in which both ghosts are displaced from where they were at `t_e` by `v0 × τ × (1 − e^(−(now − t_e)/τ))`, with `τ = coast.time_constant_ms / 1000` and `now` the time it is really called with, which can be later than the tick — if that frame passes (frames with a ghost, above). At the first tick where `|v0| × e^(−(now − t_e)/τ) < coast.end_speed`, or where a ghost would leave the surface, the ghosts stop. `coast.rest_ms` later one frame with no touch is written and the stage is idle again.

**Interruption.** A frame from the mirror with the button down, arriving while ghosts are coasting or resting, ends it at once: first a frame with no touch is written, with that frame's time, then the frame itself — and between the two, when touches are held back, the frame of their first places (below). Empty frames from the mirror are ignored while ghosts exist.

**Catch.** A frame from the mirror with a touch and the button up, arriving while ghosts are coasting or resting, catches them: ghosts that coast stop where the last written frame left them and their rest begins, 250 ms long as after a halt; ghosts that rest go on resting; the frame is not written, and its touches are *held back*. While touches are held back the stage writes none of the frames that come and keeps the last of them; for every touch of the frame that has come it remembers where it first saw it — a touch that is no longer in the frame is forgotten — and they have *moved* when one of them is more than 1.6 mm from there. Held-back touches end in one of two ways:

- A frame with no touch and the button up: the touches are never written. The ghosts lift at the end of their rest, as after any coast.
- A frame in which they have moved, or with the button down: they are let go. Written at once, all with that frame's device time, are: a frame with no touch, if the ghosts still rest; the *frame of first places* — the touches of that frame, each where it was first seen, the button up — if that frame has a touch; and the frame itself. For the pair's meters and `t_m` the frame of first places counts as having come when the first held-back frame came.

Touches that do none of these stay held back, also after the ghosts have lifted: a finger that lands in a coast and rests is not passed on until it moves or presses, or until others land beside it and move. What libinput and the stage's own measures then see is a landing and the movement after it, not a touch that appears where it has moved to.

Why a catch, and not an interruption in the frame of the landing [S-21]: lifting the ghosts there ends the scroll at its speed, and the applications then carry it on by themselves — until libinput's hold gesture stops them, 40 ms after one or two fingers have come to rest, or not at all when the finger moves on at once or is gone before that; and a tap meant to stop the scroll is a click, with two fingers a right click. Ghosts that stop send nothing, so the content stands still at once in every application, and when they lift 250 ms later they carry no speed for any of the consumers read for this (100, 150 and 200 ms [S-18]). A touch that is held back cannot be a tap. Touches that have moved are let go at once, one or two, whatever is left of those 250 ms: users reach for the pointer straight after a scroll, and flicks again straight after a flick. The ghosts then lift in a frame of their own before the touch, as they did before this rule. With two fingers the scroll they begin stops what an application has carried on. With one finger nothing stops it, and the application may carry the scroll on while the pointer moves; that is accepted, as it was in the live tries, which ran that way. The frame of first places is there because a touch that appeared where it had moved to and lifted in the next frame would be a tap for libinput and no movement for the stage: a short second flick would click and not coast. All of it carries one device time: the ghosts' lift has to carry the true time of the lift, since the consumers count the pause before it, and no frame after it may be dated before it (§6); and libinput takes two reports of one touch with the same time as they are — it tests a movement for a jump only when the report before is more than 0 and at most 30 ms older, and it tells a tap by distance [S-21]. A press lets go in the same way, so that there is one way. A touch that lands while the ghosts already rest is held back in the same way: for libinput the scroll has not ended, and a tap in its last instant is no click, as it is none on a Mac. 1.6 mm is the stage's own measure for a touch that has moved, above libinput's 1.3 mm for a tap [S-16].

**Reset.** `reset(time)` (§8.6) ends everything at once, whatever the state: the pair and its history are forgotten, ghosts are dropped, touches that are held back are forgotten, no deadline and no tick remains (`wake_at()` is `None`), and the reset is passed on, so that exactly one frame with no touch and the button up is written, with that time. Nothing is launched by it. For the episodes it counts as that one written frame: it ends the episode like any other frame with no touch.

**Halt.** `halt(now)` ends, from outside, what is on its way. The service calls it when the signal of §12.7 has come; the script of §14.5 sends that signal when another window or desktop comes up. In following: following ends as at its deadline — the frame last received from the mirror is written once more, without the ghost, with time `now`, and the stage is idle. While coasting: the ghosts stop where the last written frame left them and the rest begins, 250 ms long here whatever `coast.rest_ms` says; `halt` itself writes nothing, and the frame with no touch comes at the end of the rest, as after any coast. While resting, and when idle, it ends nothing: it never ends a scroll that fingers are making, and a lift made after it coasts as usual. A halted coast is caught, interrupted, reset and given its held-back settings (§11.3) like any other.

**Frames from before a halt.** The stage keeps `now` of the last `halt`, in whatever state it was called. A frame from the mirror that came with a time not later than that creates no ghost: where it would begin following or launch a coast, it is written as it came. Nothing else about it changes — its touches and its lifts pass on, and the pair, the meters and the episodes take it as any other frame — and a frame that came with a later time is treated as if there had been no halt. The rule is for the lift that the pad had reported before the window changed and that the service reads only after the signal, which it takes first (§12.1): without it that lift would launch a whole coast, its halt having been spent on nothing. The time the frame came with is the clock for this, because the kernel stamps a report when the pad makes it, on the same monotonic clock the service reads for `halt` (§5.1), so the comparison says whether the fingers lifted before the halt; the moment at which the frame is read says only when the driver got round to it, and its device time can have been moved up (§6). A lift made after the switch itself but before the signal is taken loses its coast too: that is the signal's path and one loop iteration (§12.7, §14.5), and it cannot be told from a lift just before the switch.

A halt holds the ghosts still and does not lift them at once, because touches that lift while moving end the scroll at its speed, and a consumer that continues scrolls by itself [S-8] would then carry it on — in the very window the halt is for. It holds them for 250 ms and not for `coast.rest_ms`, because the speed before this stop is not small: the consumers read for this stop counting a movement 100, 150 and 200 ms after it [S-18]. §14.5 says what is left.

Reasons for the numbers, all chosen defaults: exponential decay, because the speed then falls by the same fraction in every interval, ends without a jolt, and the distance still to go is always speed × τ — with τ = 0.5 s a lift at 125 mm/s adds 61 mm; 8 ms per tick, the report interval of a pad at 125 Hz, so that the fading scroll is as finely stepped as a real one; the rest before lifting, because a consumer of finger scrolling starts its own continued scroll from the speed at release [S-8], which must therefore be zero; 800 mm/s, so that the longest coast, 400 mm, stays on the surface from any place the mirror can leave a contact.

### 10.2 Part W — click feel (optional, not selected)

The trackpad's click is produced by the trackpad itself. Its strength — the three levels macOS offers, a silent variant of each, and none at all — is set by writing two configuration reports to it. Nothing in the driver does that (SR-15). Part W is a separate program, `mt2d-click`, that is run by hand, writes those two reports once, and exits:

```
mt2d-click light | medium | firm [--silent]
mt2d-click off
```

Rules for this part:

- **The byte layout of the two reports is not documented by the trackpad's maker, is not in the kernel, and no primary source for it is cited in this document.** It is not specified here. It would need a separate annex; without that annex the part is not built. The annex fixes the two report identifiers, the report length, the constant bytes, and, per level, the three variable bytes of each report.
- The program accepts only the levels named above. It has no way to send any other value.
- It finds the trackpad's `hidraw` node whose USB interface is the one named in the annex, for vendor `05ac` (or `004c` over Bluetooth) and product `0265`, opens it, issues the two feature-report requests (`HIDIOCSFEATURE`, [S-1] `linux/hidraw.h`), and closes it. It reads nothing from the trackpad and writes nothing else. It prints what it sent, byte for byte.
- It is never started by the service and shares no state with it. `mt2d` itself still opens no `hidraw` node.
- Undo: run it again with the level the trackpad had. Whether the trackpad keeps the level when it is switched off and on is not established (OQ-4).
- It needs access to that `hidraw` node, which the desktop user does not have today; the rule that grants it is a file of its own, `dist/61-mt2d-click.rules`, installed only with this part.

## 11. Settings

### 11.1 File

Path: `$XDG_CONFIG_HOME/mt2d/mt2d.conf` if that variable is set and non-empty, else `$HOME/.config/mt2d/mt2d.conf`; `--config PATH` overrides it. A missing file means defaults, and so does an environment with neither variable: the home directory is never looked up any other way (SR-17).

Grammar, line by line: surrounding white space is ignored; an empty line or a line starting with `#` is skipped; every other line must be `name = value` (white space around `=` optional; a `#` after the value starts a comment). `name` is one of the names below. `value` is a decimal number (optional sign, digits, optional fraction), or one of the words listed for that setting. Switches take `on` or `off`. The file is read as UTF-8; at most 64 KiB and 1000 lines are read, and a longer file produces one warning.

Errors never stop the driver: an unknown name, a malformed line or an unacceptable value produces one warning naming the line number, and that line is ignored (the setting keeps its default). A number outside its range is clamped and produces a warning. The same name twice: the later line wins.

### 11.2 Table

| Name | Default | Range / words | Meaning | Default from |
|---|---|---|---|---|
| `pointer.tracking` | 0.6875 | 0.125 – 3.0 | Apple acceleration index (§9.1) | chosen: a lower-middle row of Apple's table for a cautious first run; the right value is the setting of the user's own Mac (OQ-1) |
| `pointer.rate_ratio` | 1.0 | 0.25 – 2.0 | `k` of §9.2 | chosen, see §9.2 (OQ-2) |
| `pointer.dpi` | 96 | 48 – 384 | output pixels per inch of accelerated motion | [S-4] |
| `pointer.scale` | 1.0 | 0.2 – 4.0 | overall pointer speed factor | neutral |
| `pointer.flat_factor` | 1.0 | 0.005 – 2.0 | the compositor's flat-profile factor for `mt2d surface`: 1 + its pointer-speed setting (§8.4) | [S-16]; 1.0 is the compositor's default, the slider in the middle |
| `fresh.guard_ms` | 200 | 0 – 2000 | a new touch moves exactly as the finger does for this long (§8.7); 0 = off | chosen: libinput's 180 ms [S-16] plus 20 ms |
| `fresh.guard_mm` | 1.6 | 0.5 – 10 | … or until it has moved this far from where it landed | chosen: libinput's 1.3 mm [S-16] plus 0.3 mm |
| `contact.down_size` | 20 | 0 – 1020 | size at which a contact becomes a touch (§7.3); 0 = every contact is a touch | [S-7] |
| `contact.up_size` | 10 | 0 – 1020 | size below which a touch ends | [S-7] |
| `reject.palm_size` | 900 | 0 – 1020 | size above which a contact is a palm; 0 = none | [S-7] |
| `lift.hold_size` | 0 | 0 – 1020 | hold a contact still while its size is below this (§7.4); 0 = off | off: as libinput treats the real trackpad today |
| `lift.hold_pressure` | 0 | 0 – 253 | hold a contact still while its pressure is below this; 0 = off | off, same reason |
| `button.freeze_fingers` | off | on / off | hold the fingers that were down when the button was pressed, while it is held (§7.4) | off: with it on, the finger that clicks cannot drag |
| `pad.flip` | off | on / off | the trackpad lies turned by 180° (§7.1) | off |
| `coast.use` | on | on / off | coast after a two-finger scroll | as on a Mac (§2) |
| `coast.time_constant_ms` | 500 | 100 – 2000 | `τ` | chosen, §10.1 |
| `coast.launch_speed` | 40 | 10 – 300 | slowest speed (mm/s) that starts a coast | chosen: slower than that is a deliberate stop |
| `coast.end_speed` | 3 | 1 – 30 | a coast ends below this speed (mm/s) | chosen: 1.5 mm of travel would remain |
| `coast.pause_ms` | 60 | 20 – 250 | longest pause before lift that still coasts; longest time one finger may trail the other | chosen: several report intervals without motion mean the fingers stopped |
| `coast.rest_ms` | 120 | 0 – 500 | rest before the ghosts lift | chosen, §10.1 |

If `contact.up_size` is larger than `contact.down_size` it is set to the latter, with one warning.

Whole-number settings accept a fraction and keep it; nothing depends on integrality.

### 11.3 Reload

Every 500 ms the service compares the file's modification time and length with the last values seen (a missing file is a value too). On a change it parses the file and replaces all settings at once; the mirror and the coast stage use the new values from the next frame, through `retune`. The coast stage holds new `coast.*` values back while it is following, coasting or resting: what is under way ends with the values it began with, and the new ones hold from the moment the stage is idle again. A read error keeps the previous settings and logs once.

### 11.4 Default text

`mt2d template` prints a complete settings file: a header comment of two lines, then for every setting, in table order, a comment line `# <meaning> [<range or words>]` and the line `name = default`, the default written as in the table. Parsing that text yields the defaults with no warning.

## 12. Service

### 12.1 Loop

One thread. Start-up: hold the halt signal back (§12.7); load settings; create the virtual device (failure is fatal, exit 1); send `READY=1` (§12.5). Then repeat:

1. `now` ← monotonic clock.
2. If 1 s has passed since the last one: send `WATCHDOG=1`.
3. If 500 ms have passed: settings check (§11.3).
4. If no trackpad is linked and 1 s has passed since the last scan: scan and try to link (§12.2, §12.3).
5. Wait: at most until the next of — next watchdog message, next settings check, next scan — and never longer than 500 ms. Linked: wait for the node to become readable for that long. Not linked: sleep that long. Then, if the halt signal is pending, take it (§12.7) and call the coast stage's `halt` with a fresh clock reading.
6. Linked: read all pending events and feed them (at most 16 reads of 64 records per iteration, SR-10; the rest stays in the kernel's buffer). Each completed pad frame goes through the mirror and its surface frame to the output.
7. Read the monotonic clock again; if the coast stage's `wake_at()` is not later than that reading, call its `on_timer` with it (§10.1, §15.3).

The mirror has no timers: it writes only in answer to a pad frame. The coast stage has one, and its `wake_at()` joins the list in step 5. Pad frames are read before the timer is served, so a frame the timer writes is not older than one already written; the time rule of §6 covers what is left.

The 1 s and 500 ms periods are chosen defaults: frequent enough to feel immediate, rare enough to cost nothing.

### 12.2 Finding the trackpad

For every `/sys/class/input/event*` in ascending numeric order (§5.7): accept it if vendor/product is `05ac:0265` or `004c:0265`; and bit `ABS_MT_POSITION_X` (0x35) is set in the absolute-axis capabilities; and — if the bus type is `BUS_USB` — the USB interface's `bInterfaceProtocol` reads `02` (§2). The first accepted entry is used; its node is `/dev/input/eventN`. Unreadable or malformed sysfs entries are skipped silently.

### 12.3 Linking

Open the node (§5.1); read the ranges of X, Y and the slot axis; grab (§5.3); read back the state (§5.5). Any failure here (no permission, grab refused because another program holds it, resolution 0) is **not fatal**: the node is closed, the reason is logged once per distinct message, and the next scan tries again.

### 12.4 Failure rules

- After every surface frame handed to the output, and after every `on_timer`, `halt` and `reset`, the output is asked for a latched fault (below). A fault is **fatal**.
- A write to the virtual device that is interrupted is repeated. Every other write error, "would block" included, is latched as the fault; from then on the output does nothing. The kernel's write for such a device has no "would block" answer and takes every whole record it is given [S-6]; so a report written without error has been delivered, and the encoder's record of what the device holds (§6) is always right.
- A read or ioctl error on the trackpad with error number `ENODEV` (19), `EIO` (5) or `EBADF` (9) means **unplugged**: everything is cleared (§8.6), the node is closed, scanning resumes. Any other error from the trackpad is **fatal**.
- Before reporting either kind of error the grab is released (its result ignored).
- **Fatal** means: log `fatal: <reason>`, close everything, exit with status 1. There are no signal handlers: the halt signal is taken by asking for it (§12.7), and a signal that ends a process ends this one, which releases the grab and removes the virtual device. Nothing else needs restoring, because the driver never writes to the trackpad.

The point of these rules (SR-13): the process never stays alive holding the grab while unable to produce output.

### 12.5 Service-manager notification [S-13]

If the environment variable `NOTIFY_SOCKET` is set: send the text as one datagram on an unbound `AF_UNIX` datagram socket to that address; a leading `/` is a file-system path, a leading `@` a Linux abstract address whose name is the rest of the value (the standard library has both: `std::os::unix::net::UnixDatagram`, `std::os::linux::net::SocketAddrExt`). Any other value and all errors are ignored. If the variable is unset nothing happens.

### 12.6 Logging

To standard error, one line per message, prefix `mt2d: `. Logged: start-up summary (virtual device created, settings file used, number of warnings), each settings warning, link and unlink with the node path, link failures (once per distinct message), fatal errors. Never logged: positions, pressures, or anything derived from individual touches (SR-14).

### 12.7 The halt signal [S-17]

One thing can be asked of the running driver from outside: to end a following or a coast (§10.1 "Halt"). The way in is the signal `SIGURG` (23). It is chosen because a process ignores it unless it asks otherwise: sent to a driver that is still starting, or to a build without this section, it does nothing, and it can never end the process. Nothing that comes with it is read, and nothing is learned of its sender (SR-18).

- **Held back.** At start-up, before the virtual device exists, the signal is blocked for the thread: `pthread_sigmask` with `SIG_BLOCK` (0) and a set that holds this signal alone. From then on one that is sent stays pending and is not discarded; any number sent before it is taken count as one.
- **Taken.** Once in every loop iteration, after the wait of step 5 and before the pad is read: `sigtimedwait` on the same set, with no place for the details and a timeout of zero. It returns at once — 23, which takes the signal, or an error when none is pending. It is taken before the pad is read, so that it is never applied to a scroll made after it; the frames that were waiting to be read, older than the halt, begin no following and no coast (§10.1 "Frames from before a halt").
- **The set** is the C library's `sigset_t`: 128 bytes, sixteen 64-bit words; signal `n` is bit `n − 1` of the first word, so the set is `0x400000` followed by fifteen zero words.
- **How soon.** The signal does not cut the wait short; a blocked signal interrupts nothing. While a coast is on its way the loop comes round at every tick, so the ghosts stop at most 8 ms after the signal has arrived; in following, at the deadline at the latest, where following ends anyway; with nothing on its way the signal is taken within 500 ms, and nothing made after that is touched by it.

It is sent by the script of §14.5, by the key sender of §14.6 where that is installed, and by hand with `systemctl --user kill --kill-whom=main --signal=SIGURG mt2d.service`.

## 13. Command line

| Invocation | Effect | Exit status |
|---|---|---|
| `mt2d run [--config PATH]` | the service (§12) | 1 on a fatal error; otherwise it does not return |
| `mt2d check [--config PATH]` | read-only pre-flight: prints one `ok`/`FAIL` line each for: kernel module present (`/sys/module/hid_magicmouse`); every candidate node with its interface protocol and whether it is the one that would be used; that node can be opened for reading; `/dev/uinput` exists (it is not opened — SR-5; missing access shows as a fatal start-up error of `run`); settings file parses without warnings. Grabs nothing. | 0 if all pass, else 1 |
| `mt2d table [--config PATH]` | prints `K` (§8.4) and, for finger speeds 5, 10, 25, 50, 100, 150, 250, 400 mm/s: `ppm`, the cursor speed in px/s (§9.2) and the stretch `ppm / K` | 0 |
| `mt2d template` | §11.4 | 0 |
| `mt2d --version` | `mt2d <version>` | 0 |
| anything else, or no argument | a usage text beginning `usage: mt2d` on standard error, nothing on standard output | 2 |

## 14. Installation artefacts

These files are part of the project. Building and testing never installs or runs them; installing is a separate, explicitly approved step (§14.4).

### 14.1 udev rule `dist/60-mt2d.rules`

Two rules, nothing else: for subsystem `input`, kernel name `event*`, parent attributes `id/vendor` = `05ac` and `id/product` = `0265`: `TAG+="uaccess"`; the same for vendor `004c`. The `uaccess` tag makes the login manager give the user at the seat access to the node; it is applied by the rule file `73-seat-late.rules`, so this file's name must sort before it [S-11]. No `hidraw` rule (SR-15; part W brings a file of its own, §10.2) and no `uinput` rule: common desktop packages (KDE Connect, `steam-devices`) already grant the seat user `/dev/uinput`, and the user guide gives the rule for a system without them; without that access `mt2d run` ends at start-up with a clear message.

### 14.2 systemd user unit `dist/mt2d.service` [S-13]

`[Unit]`: description; `PartOf=graphical-session.target`, `After=graphical-session.target` (the unit lives and dies with the desktop session); `StartLimitIntervalSec=30`, `StartLimitBurst=3`. `[Service]`: `Type=notify`; `ExecStart=%h/.local/bin/mt2d run`; `NotifyAccess=main`; `WatchdogSec=5`; `Restart=on-failure`; `RestartSec=2`; `NoNewPrivileges=yes`; `RestrictAddressFamilies=AF_UNIX`; `LockPersonality=yes`; `MemoryDenyWriteExecute=yes`; `RestrictRealtime=yes`; `SystemCallArchitectures=native`. `[Install]`: `WantedBy=graphical-session.target`. The unit names the binary by absolute path and has no `Environment=`, `EnvironmentFile=` or `PassEnvironment=` line; whatever the session's environment holds, the static binary is started without the dynamic loader (SR-17).

The service reports every second (§12.1), so five seconds of silence mean it hangs: the watchdog then ends it and the grab is released. After three failures within half a minute the unit stays down and the desktop's own handling of the trackpad is back in charge.

### 14.3 Compositor settings (once, by the user)

The compositor stores settings per device name, and a new device inherits none of them (§2). In System Settings → Touchpad → `mt2d surface`:

- **Needed by the driver:** acceleration profile **Flat**. Pointer speed in the middle; if it is set elsewhere, `pointer.flat_factor` must be set to 1 + that value (§8.4).
- **The user's own choices, as for any touchpad:** scroll direction (natural scrolling has to be switched on again for this device); tap-to-click and its variants — with tap-to-click off, set `fresh.guard_ms = 0` (§8.7); right click by pressing with two fingers — for a pad that is not Apple's, libinput's default is areas along the bottom edge instead [S-9], which have no meaning on the surface; scroll speed.
- **Recommended, in libinput:** switch its jitter filter off for the surface, as libinput's own device entry does for the real trackpad (§8.5). libinput reads local entries from `/etc/libinput/local-overrides.quirks`, a file the user creates [S-16]; the entry is

  ```
  [mt2d surface]
  MatchUdevType=touchpad
  MatchName=mt2d surface
  AttrTouchpadHysteresis=0
  ```

  libinput reads these files once, when the program that uses it — here the compositor — first sets up its input devices; a compositor that is already running does not read them again, and a new virtual device does not make it [S-16]. The entry therefore takes effect only with a new session: after logging out and in. Writing the file needs root. Both are steps of §14.4, not something the driver does. How to tell that it has taken effect: the compositor's process was started later than the file was last changed (compare `ps -o lstart= -C kwin_wayland` with `stat -c %y /etc/libinput/local-overrides.quirks`); and, if the `libinput` command-line tool is installed, `libinput quirks list` for the surface's event node prints the attribute — which shows that the entry is well-formed and matches the device, not by itself that the running compositor has read it.
- **Drag lock**, if tap-and-drag is used: off (libinput's default) or with its time limit. With a drag lock that has no time limit, a drag can be picked up by a touch any time later; the coast stage cannot know of it (§10.1) and could carry such a drag on.

These are the properties `pointerAccelerationProfileFlat`, `pointerAcceleration`, `naturalScroll`, `tapToClick`, `clickMethodClickfinger`, `scrollFactor` of the compositor's per-device D-Bus interface [S-14]. The scroll speed scales scroll distances after libinput and before the applications' own factors (§2); together with those factors it is where "slower" is set.

The real trackpad's own entry needs no change: while `mt2d` runs it delivers nothing. Nothing has to be changed in the gesture plugin of §2 if it acts on every touchpad, as reported (OQ-8).

### 14.4 Going live (not part of building)

Nothing here is part of building or testing, and neither is any earlier trial that creates a virtual touchpad, opens or focuses a window, or could switch desktops. In order: run the checks of §16 on the release binary built through `./sealed.sh` (`./audit.sh` must pass, including A10); copy exactly that file to `~/.local/bin/mt2d` and compare the two with `sha256sum`; install the udev rule and the libinput entry of §14.3 as root and reload udev; log out and in, so that the compositor reads the entry (§14.3) — this ends every running program — and check that it has taken effect; `~/.local/bin/mt2d check`; first run in a terminal as `timeout 120 ~/.local/bin/mt2d run` (it ends by itself; Ctrl-C ends it at once) — always by that absolute path, never by a bare name looked up through `PATH`; apply the rest of §14.3; try every row of §1 and the cases of §8.5; tune the settings file (changes apply within half a second); then install and enable the unit. Undo: disable the unit, remove the unit, the binary, the rule, the libinput entry and the settings directory, and the compositor's two per-device entries.

### 14.5 Compositor script `dist/mt2d-halt/` [S-19]

A coast belongs to the scroll that began it. KWin sends scrolling to the window under the pointer, so when another window or another desktop comes up under a pointer that has not moved, the rest of a coast goes to it. The driver knows nothing of windows and is not to (§1); the compositor does, and a script in it tells the driver through the user's service manager, which every session has on its bus.

Two files, installed by copying them under the same names to `~/.local/share/kwin/scripts/mt2d-halt/`.

`dist/mt2d-halt/metadata.json`:

```json
{
    "KPackageStructure": "KWin/Script",
    "KPlugin": {
        "Id": "mt2d-halt",
        "Name": "mt2d halt",
        "Description": "Ends a coasting scroll of mt2d when another window or desktop comes up",
        "Version": "0.1.0"
    },
    "X-Plasma-API": "javascript",
    "X-Plasma-MainScript": "code/main.js"
}
```

`dist/mt2d-halt/contents/code/main.js` — comment lines aside, exactly these five lines (A15):

```js
function halt() {
    callDBus("org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager", "KillUnit", "mt2d.service", "main", 23);
}
workspace.windowActivated.connect(halt);
workspace.currentDesktopChanged.connect(halt);
```

`KillUnit(unit, whom, signal)` of the service manager sends signal 23, the halt signal of §12.7, to the main process of `mt2d.service`. `callDBus` does not wait for the answer; when the unit is not running the call fails and nothing happens. The script reads nothing: not the window it is called with, no setting, no file (SR-18). It is switched on by the entry `mt2d-haltEnabled=true` in group `Plugins` of `kwinrc` (System Settings: Window Management → KWin Scripts), which KWin reads when it is told to reconfigure; `isScriptLoaded("mt2d-halt")` on the `/Scripting` object of `org.kde.KWin` tells whether it runs.

Going live with it comes after the unit is enabled, under the conditions of §14.4, in this order: with nothing scrolling, send the signal by hand (§12.7) — the unit stays active, with the same main process and no restart counted; copy the two files, set the entry, tell KWin to reconfigure, ask `isScriptLoaded`; scroll, lift and switch to another window by keyboard — the window that comes up does not scroll on — and the same with a switch of desktop; open a window while two fingers are scrolling — the scroll is not cut short. Undo: set the entry to `false`, reconfigure, remove the directory.

What this does and does not achieve:

- **Every activation counts.** The coast ends whenever a window becomes the active one or the desktop changes — also when the newly active window is not under the pointer, and when a window takes the focus by itself.
- **Not at once.** The signal goes from the compositor over the session bus to the service manager and from there to the driver, which looks for it once per tick. Until the ghosts stop the coast goes on — one or two frames are expected; the path is not measured (OQ-10) — and what those frames scroll goes to the window under the pointer at that moment, which can be the new one. Two frames are 16 ms: 2 mm of finger travel at 125 mm/s, 13 mm at the cap of 800 mm/s.
- **What a consumer adds.** Continuing a scroll after its end is the consumer's doing [S-8]; KWin passes the end on and adds nothing of its own [S-21]. The 250 ms for which the ghosts are held (§10.1) are longer than the 100, 150 and 200 ms after which the three consumers read for this — Firefox, GTK 4, Chromium — stop counting the last movement [S-18], so they add nothing.
- **A halt in following** ends it as its deadline does: the ghost lifts while moving, as a finger does that lifts while the other stays down.
- **A pointer moved by a mouse** onto another window does not end a coast — unless the desktop gives the focus to the window under the pointer, which makes it an activation like any other. Watching the pointer itself would run script code in the compositor at every pointer movement, at all times, for a case that needs a mouse moved within the second or two of a coast; it is left out.
- **The journal.** The service manager writes one line for every signal it sends, so one for every activation. `journalctl --user -t mt2d` shows the driver's own lines without them.
- **A switch made with modifier keys.** With a shortcut such as Meta+Ctrl+digit the coast runs on from the press of Ctrl to the switch, and applications take a scroll with Ctrl held for a zoom — the window that comes up is zoomed. The script cannot see keys; §14.6 is for this.

### 14.6 Key sender (optional; needs `keyd`) [S-20]

A coast is the tail of a scroll made with the modifier keys as they were. When one of them goes down or up, what applications make of the scroll changes — with Ctrl it is a zoom — and the coast must not run into that (§14.5, last point). `keyd`, a key remapper (§2), reports every change of its layers to whoever listens, and its modifier keys are layers: `keyd listen` prints one line each, such as `+control`, `-control`, `+shift`, `+meta`, the user's own layers, and `/name` for a layout. This part sends the halt signal at such lines. It is apart from the driver: the driver is unchanged and runs without it, and on a machine without `keyd` it is not installed. The script of §14.5 stays, for the changes of window that no key announces.

**The rule.** Every line that begins with `+` or `-` halts. Shift is not left out, although a Mac does not stop a scroll for it: here a scroll with Shift held is commonly a sideways scroll, so its meaning changes too; a list of layers to leave out would have to know the names of the user's own layers; and all that is lost is a coast that is on its way at the moment Shift goes down or up. Going up counts as going down does: a zoom made with Ctrl held, still coasting when Ctrl is let go, would otherwise turn into a scroll. A key that is no layer — a letter, a digit — halts nothing.

**Four files.** Comment lines aside, exactly these (A16).

`dist/mt2d-keys`, installed as `/usr/local/lib/mt2d/mt2d-keys`, owner root, mode 0755:

```bash
#!/bin/bash -p
while IFS= read -r line; do
    [[ $line == [+-]* ]] && IFS= read -r pid < "$1" && [[ $pid =~ ^[1-9][0-9]*$ ]] && kill -URG "$pid"
done 2>/dev/null
```

`dist/mt2d-layers.socket`, `dist/mt2d-layers@.service`, `dist/mt2d-keys@.service`, installed in `/etc/systemd/system/`, owner root, mode 0644:

```ini
[Unit]
Description=mt2d: the layer changes of keyd, for the service manager alone

[Socket]
ListenStream=/run/mt2d-layers.sock
SocketMode=0600
Accept=yes
MaxConnections=2

[Install]
WantedBy=sockets.target
```

```ini
[Unit]
Description=mt2d: one reader of the layer changes of keyd
After=keyd.service
CollectMode=inactive-or-failed

[Service]
ExecStart=/usr/bin/keyd listen
StandardInput=null
StandardOutput=socket
StandardError=journal
DynamicUser=yes
SupplementaryGroups=keyd
CapabilityBoundingSet=
ProtectHome=yes
PrivateDevices=yes
RestrictAddressFamilies=AF_UNIX
LockPersonality=yes
MemoryDenyWriteExecute=yes
RestrictRealtime=yes
SystemCallArchitectures=native
```

```ini
[Unit]
Description=mt2d: halt a coasting scroll at a layer change of keyd, for user %i
Requires=mt2d-layers.socket
After=mt2d-layers.socket
StartLimitIntervalSec=0

[Service]
User=%i
ExecStart=/usr/local/lib/mt2d/mt2d-keys /sys/fs/cgroup/user.slice/user-%i.slice/user@%i.service/app.slice/mt2d.service/cgroup.procs
StandardInput=file:/run/mt2d-layers.sock
StandardOutput=null
StandardError=null
Restart=always
RestartSec=2
NoNewPrivileges=yes
CapabilityBoundingSet=
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
RestrictAddressFamilies=none
LockPersonality=yes
MemoryDenyWriteExecute=yes
RestrictRealtime=yes
SystemCallArchitectures=native

[Install]
WantedBy=multi-user.target
```

The last is a template; its instance is the desktop user's number: `mt2d-keys@1000.service`.

**How the parts meet.** The sender's standard input is the socket of the first unit: the service manager connects it before it starts the script, as root and before it changes to the user, so the socket can stay closed to everybody else (mode 0600, owner root), and it shuts the writing side of that connection. For every connection the socket unit starts one instance of the second unit, whose standard output is that connection: `keyd listen`, which makes its one request to `keyd` and from then on copies what `keyd` sends, unbuffered. The script reads lines. At a line that begins with `+` or `-` it reads the first line of the file it was given — the list of processes of `mt2d.service` in the user's service manager, which is one process — and, if that is a number, sends it `SIGURG` with the shell's own `kill`. It starts no program, at any time. Between that reading and the signal the process can end and its number pass to another process of the user; that one then gets the signal, and no harm comes of it, because a process ignores `SIGURG` unless it has asked for it (§12.7).

**Who holds what** (SR-19).

- `keyd`'s socket belongs to root and group `keyd` (mode 0660), and the socket is as good as root: over it keys are rebound, and a binding may run a command as `keyd`'s user. Of the units of this part only the reader instance has that group, and its user id is made for it and gone with it; it runs no code of this project. The desktop user is not in the group and is not put there. Other units of the machine are not covered by this: one of them may run a process as the user with that group, with this part or without it. A unit that ran one pipeline as the user with that group — reader and script together — would be smaller by two files, but then a process of the user would hold the group, and other processes of the user could reach it wherever one process may trace another.
- The sender has: the reading end of one connection, the user's identity — which it needs, because a signal can only be sent to a process of the same user — and a file system without the home directories, in which it can write nothing but a temporary directory of its own. It has no capability, can make no socket of any kind, and gains no privilege by running a program. What it can see: the lines above, so *that* and *when* a modifier or layer key goes down or up. What it cannot: which other key is pressed, any text, `keyd`'s socket, the user's files.
- Everything installed is owned by root and read from root's directories; nothing is read from the user's home, no environment is passed in, and `bash -p` takes nothing from the environment it is started in.
- A reader that does not take its lines costs `keyd` at most 50 ms once; then `keyd` drops it.

**How it copes.** The driver is not running: the file does not exist, the read fails, nothing is sent. The driver was restarted: the file is read anew at every line, so the new process is found without anything being told. `keyd` was restarted, or is not running: the reader ends, the script sees the end of its input and ends, and the service manager starts it again after 2 s with a new connection and a new reader. Boot: the socket is there before any login and the sender with it; neither needs a session. The driver started by hand in a terminal is not in that file and is not halted — as with §14.5.

**Cost and delay.** Per press and per release of a layer key: one line through two small processes that are already running, some thirty system calls, no new process; the driver is not woken — the signal waits for its next look (§12.7). In a game in which Ctrl and Shift go down and up all the time that is the whole cost. From the press to the pending signal well under a millisecond is expected, and then at most one tick, 8 ms, until the ghosts stop; no tick is written in an iteration that finds the signal. `keyd` passes the key on in the same pass, so under normal load no frame of a coast is expected to meet the modifier still, and one at most. That is an expectation and not a bound — a machine under load can delay every one of these steps — and it is not measured (OQ-11).

**Going live** (after §14.5, under the conditions of §14.4; this part needs root, like the udev rule): install the four files as above, reload the service manager, enable and start the socket and `mt2d-keys@<user number>.service`. Then check: both are active; `/run/mt2d-layers.sock` belongs to root with mode 0600; one reader instance runs; the user is not in group `keyd`; with the driver running as its unit, the file named in the sender's unit holds one number, the driver's main process. Then try: scroll, lift, press Ctrl while the scroll carries on — it stops and nothing zooms; switch with Meta+Ctrl+digit while it carries on — the window that comes up neither scrolls nor zooms; scroll with Ctrl held from the start — it zooms as before. **Undo:** disable and stop the sender and the socket, stop the reader instances, remove the socket file `/run/mt2d-layers.sock`, which a stopped socket unit leaves behind, then the three units and `/usr/local/lib/mt2d`, and reload the service manager.

**What it does not do.**

- It halts at layer keys only. A switch of window made without one is the business of §14.5.
- Every layer change halts, also one that has nothing to do with scrolling: a capital letter typed while a scroll carries on ends it.
- It sees the keyboards `keyd` handles. A key that reaches the desktop some other way — a keyboard `keyd` is told to leave alone, keys made by another program — is not seen.
- The halt is the halt of §10.1: the two touches stay down for 250 ms, here with the modifier held, and then lift. What a consumer makes of that end is as said in §14.5.
- For about 2 s after `keyd` has been restarted nothing halts.
- When the sender connects, `keyd` first tells it the layers that are on at that moment; if one is, that is one halt for nothing.

## 15. Code shape

### 15.1 Layout and conventions

One package `mt2d`, edition 2024: library crate `mt2d` (`src/lib.rs`) and binary `mt2d` (`src/main.rs`). Manifest: `[package]` (name, version `0.1.0`, edition, `publish = false`) and `[lints.rust] unsafe_code = "deny"`; nothing else. `src/lib.rs` declares the modules and contains a `compile_error!` for any target other than x86_64 Linux.

Modules: `sys` (foreign functions, the only `unsafe`), `codes`, `pad`, `uinput`, `settings`, `curve`, `mirror`, `coast`, `service`. Tests live in `tests/` (§16.2). `sealed.sh` (§15.8) sits beside the manifest and is the only way Cargo is started (SR-16); it exists before the first Cargo command is run.

Conventions that keep the strict lint gate (`./sealed.sh cargo clippy --offline --locked --all-targets -- -D warnings`) passable: the only lint attribute in `src/` is `#![allow(unsafe_code)]` at the top of `src/sys.rs`; items that are not `pub` are added together with their first caller; no function takes more than seven parameters including `self`; a constructor without arguments is an `impl Default`. §15.2 is binding, word for word: SR-8 rests on it. §15.3 says what the other modules hold; their signatures are in the source and are not repeated here.

### 15.2 `sys`

```rust
#![allow(unsafe_code)]
pub const O_NONBLOCK: i32 = 0o4000;
pub const CLOCK_MONOTONIC: i32 = 1;
pub const EIO: i32 = 5; pub const EBADF: i32 = 9; pub const ENODEV: i32 = 19;
pub const ABS_MAX: u16 = 0x3f; pub const KEY_MAX: u16 = 0x2ff; pub const KEY_BYTES: usize = 96;

/// dir << 30 | size << 16 | ty << 8 | nr
pub const fn request(dir: u32, ty: u8, nr: u8, size: usize) -> std::ffi::c_ulong;

#[repr(C)] #[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AxisRange { pub value: i32, pub minimum: i32, pub maximum: i32, pub fuzz: i32, pub flat: i32, pub resolution: i32 }
#[repr(C)] #[derive(Clone, Copy)] pub struct DeviceId { pub bustype: u16, pub vendor: u16, pub product: u16, pub version: u16 }
#[repr(C)] pub struct UinputSetup { pub id: DeviceId, pub name: [u8; 80], pub ff_effects_max: u32 }
#[repr(C)] pub struct UinputAxis { pub code: u16, pub range: AxisRange }

pub const EVIOCGRAB: std::ffi::c_ulong;          pub const EVIOCSCLOCKID: std::ffi::c_ulong;
pub const fn eviocgabs(axis: u16) -> std::ffi::c_ulong;
pub const fn eviocgkey(len: usize) -> std::ffi::c_ulong;
pub const fn eviocgmtslots(len: usize) -> std::ffi::c_ulong;
pub const UI_DEV_CREATE: std::ffi::c_ulong;      pub const UI_DEV_SETUP: std::ffi::c_ulong;
pub const UI_ABS_SETUP: std::ffi::c_ulong;       pub const UI_SET_EVBIT: std::ffi::c_ulong;
pub const UI_SET_KEYBIT: std::ffi::c_ulong;      pub const UI_SET_RELBIT: std::ffi::c_ulong;
pub const UI_SET_ABSBIT: std::ffi::c_ulong;      pub const UI_SET_PROPBIT: std::ffi::c_ulong;

// private: unsafe extern "C" { fn ioctl(..), fn poll(..), fn clock_gettime(..), fn pthread_sigmask(..), fn sigtimedwait(..) }
// private: the signal set of §12.7, #[repr(C)], 128 bytes

// The whole crate-private surface. Each fixes its request and argument type; errors are io::Error.
pub(crate) fn grab(fd: BorrowedFd<'_>, on: bool) -> io::Result<()>;
pub(crate) fn select_monotonic(fd: BorrowedFd<'_>) -> io::Result<()>;
pub(crate) fn axis_range(fd: BorrowedFd<'_>, axis: u16) -> io::Result<AxisRange>;            // InvalidInput if axis > ABS_MAX
pub(crate) fn key_is_down(fd: BorrowedFd<'_>, key: u16) -> io::Result<bool>;                 // InvalidInput if key > KEY_MAX
pub(crate) fn slot_values(fd: BorrowedFd<'_>, axis: u16, slots: usize) -> io::Result<Vec<i32>>;  // InvalidInput if axis > ABS_MAX or slots > 32
pub(crate) enum Capability { Event, Key, Absolute, Property }
pub(crate) fn uinput_enable(fd: BorrowedFd<'_>, what: Capability, code: u16) -> io::Result<()>;
pub(crate) fn uinput_axis(fd: BorrowedFd<'_>, axis: u16, range: AxisRange) -> io::Result<()>;
pub(crate) fn uinput_identity(fd: BorrowedFd<'_>, id: DeviceId, name: &str) -> io::Result<()>;  // name cut to 79 bytes
pub(crate) fn uinput_create(fd: BorrowedFd<'_>) -> io::Result<()>;
/// true if anything is reported for the descriptor (data, error or hang-up); false on timeout or EINTR.
pub(crate) fn wait_readable(fd: BorrowedFd<'_>, timeout_ms: i32) -> io::Result<bool>;
/// CLOCK_MONOTONIC, seconds.
pub fn monotonic() -> f64;
pub const SIGURG: i32 = 23;
/// Blocks SIGURG for the calling thread: from then on one that is sent stays pending (§12.7). Cannot fail.
pub fn block_urgent();
/// Takes a pending SIGURG; false if there is none. Never waits.
pub fn take_urgent() -> bool;
```
Every `unsafe` block carries a comment naming the kernel structure or argument convention it relies on (§5.3).

### 15.3 The other modules

| Module | Holds |
|---|---|
| `codes` | the constants of §5.2 |
| `pad` | the event record of §5.1 (`Event`, `EVENT_BYTES`, `decode`, `encode`); `Slot`, the kernel-side state of one slot in raw units: tracking id, x, y, pressure, touch major, touch minor; `Snapshot`, the read-back of §5.5; the trait `PadSource` and the real `Pad`, opened read-only and non-blocking on the monotonic clock; `Link`, one linked pad: `open` (§12.3), the assembling of events into frames (§5.4, §5.5, §7.2), `feed` and `pump`, `close` (§8.6, in this order: `mirror.clear()`, `coast.reset(now)`, release the grab), and the failure rules for the trackpad's errors (§12.4) |
| `uinput` | `create`, the virtual device of §5.6 and §6, the only place that opens `/dev/uinput` (SR-5); `Encoder`, §6: `put` writes a frame as no report, one or two, each report in one `write`, and returns the frame's device time and whether it reached the device; the first failed write is latched and nothing is written after it (§12.4) |
| `settings` | `Settings`, the 20 values in the order of §11.2 (a switch as 1 or 0), indexed by one constant per row; `TABLE`, the rows of §11.2; `assign`, `read_bytes`, `read_file`, `template`, `file_path` (§11) |
| `curve` | Apple's table and `Curve` (§9.1); `ppm`, `k`, `stretch` (§9.2, §8.4); `Meter`, the velocity meter of §9.3 for several lengths at once |
| `mirror` | `SurfaceFrame` and `SurfaceTouch` (§6); `Mirror`, §7.3–§8.7: `on_frame` for each pad frame, `clear` (§8.6). The mirror never fails |
| `coast` | `Coast`, the coast stage of §10.1, which holds the device's one encoder: `put` for a frame of the mirror, `on_timer`, `wake_at`, `halt`, `reset`, `retune`, and `fault`, the latched failure, once (§12.4) |
| `service` | discovery (`candidates`, §12.2), notification (§12.5), logging (§12.6), loading the settings, `run` (§12.1), `check` (§13) |
| `main.rs` | the dispatch of §13 |

Two seams stand in for the hardware: the trait `PadSource` for the trackpad, and `std::io::Write` for the device. `Coast` writes to any `Write`, one report per `write`; in `run` that is the file `uinput::create` returned, and the chain is `Link<Pad>` → `Mirror` → `Coast<File>`. `Link` reaches the coast stage only through `put` and `reset`, so a forced clearing can never be mistaken for a lift-off. After each frame it hands on, `Link` asks `Coast::fault`; `run` asks it after every `on_timer`, `halt` and `close` (§12.4). `Pad` does not expose its file descriptor.

Part W adds a module `hidraw` and a second binary `src/bin/mt2d-click.rs`; their shape follows the annex of §10.2 and the conventions of §15.1, and `sys` gains one crate-private operation for the feature-report request.

### 15.8 `sealed.sh` (SR-16)

A shell script, not Rust. Its first line is `#!/bin/bash -p`: in that mode bash reads no start-up file named by the environment and takes no functions from it [S-15]. Its first statements set `PATH=/usr/bin` and `set -eu` and change to the script's own directory. Every program it runs is named by absolute path.

```
./sealed.sh check                 # the checks below; exit 0 or 1
./sealed.sh cargo <arguments…>    # the checks, then Cargo in the sealed context; Cargo's exit status
```

Checks; each failure prints `sealed: <what>: <path>` on standard error, and any failure means exit status 1 and no Cargo:

| # | Check |
|---|---|
| C1 | not running as root |
| C2 | the home directory `H` is taken from the user database (`/usr/bin/getent passwd` for the current user id), not from `HOME` |
| C3 | the toolchain directory `T = H/.rustup/toolchains/stable-x86_64-unknown-linux-gnu` exists; `T/bin/cargo`, `T/bin/rustc`, `T/bin/cargo-clippy` and `T/bin/clippy-driver` are regular files, owned by the user or by root, not writable by group or others |
| C4 | `/usr/bin/cc` and `/usr/bin/env`, after following links, are owned by root and not writable by group or others |
| C5 | no Cargo configuration file: neither `D/.cargo/config` nor `D/.cargo/config.toml` exists, for `D` = the project directory, every directory above it up to `/`, and `H` (whose `.cargo` is the default Cargo home) |
| C6 | (`cargo` form) no argument begins with `--config`, `-Z` or `+` |

Then, for the `cargo` form, the script replaces itself with

```
/usr/bin/env -i  PATH=T/bin:/usr/bin  HOME=H  LC_ALL=C  CARGO_NET_OFFLINE=true \
                 RUSTFLAGS='-C target-feature=+crt-static'  T/bin/cargo <arguments…>
```

That list is the whole environment of Cargo, the compiler, the linker and the tests. `PATH` lets Cargo find its own tools in `T/bin` and the compiler find the system linker `cc`; `HOME` is where Cargo keeps its home; `LC_ALL` fixes message language; `CARGO_NET_OFFLINE` repeats `--offline`; `RUSTFLAGS` carries the project's one compiler flag, which links the C runtime statically (SR-17) [S-15]. Calling `T/bin/cargo` directly leaves out the toolchain manager's launcher and with it every way of selecting a different toolchain by file or variable.

Observed with Rust 1.101.0: a program built in exactly this environment with that flag is reported by `readelf` without a program interpreter and without a needed library.

## 16. Verification

Every Cargo command in this section is run as `./sealed.sh cargo …`. `audit.sh` begins like `sealed.sh` (`#!/bin/bash -p`, `PATH=/usr/bin`, tools by absolute path).

### 16.1 Static checks (`audit.sh`, exit non-zero on any failure)

| # | Requirement | Check |
|---|---|---|
| A1 | SR-1 | the lock file contains exactly one `[[package]]` |
| A2 | SR-1 | the manifest has no table whose name contains `dependencies`, or starts with `patch`, `replace`, `workspace`, `target` |
| A3 | SR-1 | `./sealed.sh cargo tree --offline --locked --edges all --prefix none` prints one line |
| A4 | SR-1 | no file named `build.rs`, no directory `.cargo`, no file `rust-toolchain*` outside `target/` |
| A5 | SR-6, SR-17 | no occurrence in `src/` of `std::net`, `process::Command`, `include_bytes!`, `include_str!`, `include!`, `extern crate`, `proc_macro`, `home_dir`, `env::vars`, `set_var`, `remove_var` |
| A6 | SR-7 | the word `unsafe` occurs in no file of `src/` other than `src/sys.rs` |
| A7 | SR-7, SR-18 | the foreign functions declared in `src/sys.rs` are exactly `clock_gettime`, `ioctl`, `poll`, `pthread_sigmask`, `sigtimedwait` |
| A8 | SR-5, SR-14 | `/dev/uinput` occurs in `src/` only in `src/uinput.rs`; write-opening calls (`.write(true)`, `File::create`, `fs::write`, `create_dir`, `remove_file`, `fs::rename`) occur only there (and, only if part W is built, in `src/hidraw.rs`); `UnixDatagram` occurs only in `src/service.rs`; `hidraw` occurs nowhere in `src/` — except, and only if part W is built, in `src/hidraw.rs` and `src/bin/mt2d-click.rs`, and then `src/service.rs` and `src/main.rs` name neither |
| A9 | lint discipline | the only `#[allow(` / `#[expect(` attribute in `src/` is `#![allow(unsafe_code)]` in `src/sys.rs` |
| A10 | SR-17 | if a release binary exists: `readelf -l` shows no `INTERP` program header and `readelf -d` shows no `NEEDED` entry; and started as `LD_PRELOAD=/nonexistent/mt2d-probe.so target/release/mt2d --version` it prints the version line on standard output and nothing on standard error (a dynamically linked program reports the missing preload there) |
| A11 | record | prints the compiler and cargo versions |
| A12 | SR-16 | `./sealed.sh check` exits 0; the first line of `sealed.sh` and of `audit.sh` is `#!/bin/bash -p`; in `audit.sh` and `README.md` and `INSTALL.md` every command line that runs Cargo runs it as `./sealed.sh cargo` |
| A13 | SR-17 | `env::var` and `env::var_os` occur in `src/` only with the literal names `NOTIFY_SOCKET`, `XDG_CONFIG_HOME`, `HOME` |
| A14 | SR-17 | `dist/mt2d.service`: the `ExecStart` value begins with `%h/` and no line begins with `Environment`, `PassEnvironment` or `ExecStartPre`; `README.md` and `INSTALL.md` start the installed binary only as `~/.local/bin/mt2d` |
| A15 | SR-18 | `dist/mt2d-halt/contents/code/main.js`: its lines other than blank lines and lines beginning with `//`, each without the blanks at its two ends, are exactly the five of §14.5 |
| A16 | SR-19 | `dist/mt2d-keys`, `dist/mt2d-layers.socket`, `dist/mt2d-layers@.service`, `dist/mt2d-keys@.service`: the lines of each, other than blank lines and lines beginning with `#`, each without the blanks at its two ends, are exactly those of §14.6; the first line of `dist/mt2d-keys` is `#!/bin/bash -p` |

### 16.2 Tests and golden records

| File in `tests/` | Holds |
|---|---|
| `golden.rs` | the golden records below: the rows of groups M, E, L, Q, D, P and N1, N2, N4, and the random tapes |
| `curve.rs` | C1–C10 and K1–K3, each against the numbers of §16.3 |
| `abi.rs` | N3, N5 |
| `cli.rs` | a notification receiver that has stopped reading does not hold up the sender (§12.5) |
| `service.rs` | §12.1 step 5: the wait ends at its deadline however long steps 1–4 took |
| `settings.rs` | every row constant of `settings` names its own row of `TABLE` |
| `keys.rs` | H1–H3 |

**Golden records.** `tests/golden.rs` drives the driver with plain data and writes down everything it makes visible; the records in `tests/golden/` hold that text, and every test run compares it byte for byte. They are written only by the ignored test `regenerate` (`./sealed.sh cargo test --offline --locked --test golden -- --ignored regenerate`); a run that finds a difference names the first differing line and leaves its own text next to the build for `diff`. One module of the file, `adapter`, names the crate's types; everything else is data.

- **Ops.** A scenario is a list of ops: the geometry of the next pad and the grab it refuses; the pad's read-back; link; one event read from the pad; a failed read with its error number; timers served late, held, or one timer call at a given time; the halt signal taken; the settings reloaded; the trackpad gone; the device failing at its n-th report written from then on (error `ENOSPC`, 28; nothing is written after it). Timers due before an event are served before it, as in `run` (§12.1); after the last event they are served for 4 s.
- **The chain.** The adapter feeds the ops through the real `Link`, `Mirror` and `Coast`, with a pad of its own (a `PadSource` with the fixture's ranges) and a device of its own (a `Write` in which each write is one report). Every scenario runs through the whole chain: a record of group M also shows what the coast stage made of it.
- **A record** holds each op, then what it caused: every report written to the device, with its time in microseconds and its events, the closing `SYN_REPORT` left out; every grab and release; a refused open; an unplug; a fatal error with its kind and number. `m.txt`, `l.txt` and `q.txt` hold one case per row, named by its id (a row in parts has a case per part: `Q11a`, `Q11b`); `l.txt` adds cases marked `L+` for edges no row names. `settings.txt` holds the settings read from texts and files, every warning and then every value; `cli.txt` the binary's exit status, output and diagnostics for command lines and environments; `discovery.txt` the candidates found in prepared sysfs trees; `notify.txt` what a receiver gets; `kernel.txt` the structure layouts, request numbers, constants and encoded records; `wrap.txt` the tracking ids of more than 65535 touches one after another (§6); `pad.txt` `Pad::open` on paths that are no event node.
- **Fixture pad**: X −3678…3934 at 47 units/mm, Y −2478…2587 at 44 units/mm, 16 slots (the values of §2), so `W` = 161.957 mm, `H` = 115.114 mm. Raw coordinate for a position in mm: `min + round(mm × resolution)`.
- **`Tape`**: builds event streams. `put(fingers, button)` emits, for a list of fingers (each: slot, position in mm, pressure, touch major, touch minor): for every slot that was down and is no longer listed, slot selector and tracking id −1; for every listed finger, in the order in which the kernel driver reports a contact [S-2]: slot selector, a fresh tracking id if new, touch major, touch minor, X, Y, pressure; then the button if it changed; `SYN_REPORT`; then advances time by 8 ms. Default pressure 95, touch major 400 and touch minor 320 (a fingertip's contact is a little longer than wide): values well inside the touch range of §7.3 — major and minor far above 20 and far below 900. Start time 50.0 s (any value other than zero, so that code assuming the clock starts at zero fails). `pause(seconds)` advances time only. A listed finger can be marked *renewed*: it then gets a fresh tracking id although its slot was down in the frame before, with no release in between.
- **The test pad** logs every `set_grab` call, refused ones included (a refused call fails with `EBUSY`, 16), takes a queue of read results and reports the read-back it is given; unless an op says otherwise it has the fixture's ranges, no touch and slot 0 selected.
- **Late timers.** With timers late by `d`, each due `wake_at()` value `t` is served as `on_timer(t + d)`, once `t + d` is due.
- **Random tapes.** 12 000 tapes, seeds 0…11 999, from a small deterministic generator, in eight records `random-0.txt`…`random-7.txt`; each line is a seed and a 64-bit FNV-1a hash of that tape's whole record. A tape: settings drawn — the defaults, a few drawn, all at their low or their high ends, or each drawn on its own, also out of range and malformed; now and then an odd pad geometry, or a read-back with a contact already down; then 2 to 5 gestures: a two-finger scroll in any direction at 15 to 900 mm/s, now and then with unequal fingers, a lag or a third finger; a quick two-finger sweep followed by fingers landing in its coast; or 1 to 6 contacts on straight lines over the pad as in M17, with touch major and minor from {0, 9, 10, 11, 20, 21, 400, 900, 901, 1020} and pressure from {0, 9, 10, 29, 30, 95, 253}. Between and inside the gestures: pauses, late or held timers, halts, reloads, unplugs and relinks, device faults, lost events with a read-back, and slot numbers out of range.

**What the records cannot see.** A record holds what the driver wrote, not whether that meets a row: no expectation and no tolerance of §16.3 is applied to it, and `wake_at()` is seen only through the frames later timers write. Nor do the records see, because each needs a device, a signal, the real clock or a running service:

- `mt2d run` itself: its loop timing (watchdog, the settings check every 500 ms, the scan every 1 s, the wait), the 16 × 64 read bound, taking the halt signal, its log lines, `READY=1` and `WATCHDOG=1` in order. The adapter plays the loop's order — events before timers, halt, reload, unplug — not the loop.
- `mt2d check` and `service::check`.
- The virtual device: what `uinput::create` declares and the order of its requests; the encoder's repeat of an interrupted write and its "short write" error.
- The real pad beyond its open: the read-back by ioctl, the grab, partial records, an interrupted read.
- `sys` beyond N1–N5, and everything outside the binary: `dist/`, `sealed.sh`, `audit.sh`, the properties of the release build (§16.1).

### 16.3 Test cases

**How the rows are checked.** C1–C10 and K1–K3 are asserted against the numbers below by tests of their own, as are N3, N5 and H1–H3 (§16.2). Every other row is held by the golden records: groups M, L and Q by the case of the same id in `m.txt`, `l.txt`, `q.txt`; D1–D5 in `discovery.txt`; P2–P5 in `settings.txt` under their ids, P1 and P6 there as the cases `template` and `1001 lines`; P7–P9 in `cli.txt`; N1, N2, N4 in `kernel.txt`. Three rows have no case of their own: M17 is the random tapes, with the domains of §16.2; E1–E6 are seen in every report of the records, each the encoder's answer to a frame the coast stage wrote, but not with the frames of their table; E7 is the device failures of L8, L9, the `L+` case of a fault between the two reports of one frame, and the random tapes. The records were taken from the driver while each of these rows was still asserted by a test of its own; those tests are gone. Since then a record shows that the driver's output has not changed, not that a row's expectation holds (§16.2): a change in behaviour fails as a difference, and whether the new output meets the row is for a person to read. A new or changed row is a new or changed case, recorded with `regenerate` and its difference read against the row.

Unless stated, settings are the defaults and fingers have the tape's default pressure and sizes. Positions in the expectations are surface positions in mm; "travel" is a touch's last position minus its first. "A sweep of (a, b) in N frames" means: one frame with the fingers at their start, then N frames each moving every finger by (a/N, b/N) mm, then one frame with no finger; frames are 8 ms apart, so 1 mm per frame is 125 mm/s. Times are seconds after the first frame. Tolerances apply to the stated number. Derived values used below: `ppm(125)` = 13.0874, `ppm(12.5)` = 4.4920, `K` = 11.68504, and the stretch `ppm / K`: 1.12001 at 125 mm/s, 0.38442 at 12.5 mm/s.

**ABI and numbers**

| Id | Check | Expected |
|---|---|---|
| N1 | structure sizes | `AxisRange` 24, `DeviceId` 8, `UinputSetup` 92, `UinputAxis` 28, `EVENT_BYTES` 24 |
| N2 | request numbers | exactly the values of §5.3, including `eviocgabs(0x35)` = `0x80184575`, `eviocgabs(0x2f)` = `0x8018456f` |
| N3 | `monotonic()` | two calls with a 20 ms sleep between differ by 0.015…0.5 |
| N4 | event decode/encode | a 24-byte record with seconds 7, microseconds 250000, type 3, code 0x35, value −12 decodes to time 7.25 and those fields; encoding time 0.0, type 3, code 0x35, value −3 gives 16 zero bytes followed by `03 00 35 00 fd ff ff ff`; encoding the same with time 7.25 gives a record that decodes to time 7.25 |
| N5 | halt signal (§12.7) | `SIGURG` is 23; after `block_urgent()`, two calls of `take_urgent()` both return `false`, and the three calls together take less than 100 ms |

**Curve** (tolerance 1e-4 relative)

| Id | Check | Expected |
|---|---|---|
| C1 | index 0.6875: derived values | `m0` 9.774774, `b0` −37.618048, `m1` 2513.155388, `b1` −26197.738023 |
| C2 | index 0.6875: `f(x)` at 0.5, 1, 2, 4, 8, 10, 12, 20, 40 | 0.59624, 1.44584, 3.91027, 11.93634, 40.66766, 60.12970, 79.67924, 155.13017, 272.63250 |
| C3 | index 1.0: `f(x)` at 1, 4, 8, 10, 15, 20, 40 | 2.08943, 22.19075, 82.57574, 125.27774, 233.17623, 323.55816, 553.14086 |
| C4 | index 0.125: `f(x)` at 1, 4, 10, 19, 40 | 1.08051, 6.27268, 25.14935, 57.97419, 110.64196 |
| C5 | index 3.0: `f(x)` at 1, 4, 10, 12, 40 | 4.59842, 64.64651, 422.11257, 582.45421, 1718.78428 |
| C6 | index 1.25 (interpolated): `f(x)` at 1, 4, 10, 20 | 2.30703, 25.71635, 148.22263, 380.97105 |
| C7 | for indices 0.125, 0.5, 1.0, 2.2, 3.0 | `f` is non-decreasing on 0…60 in steps of 0.01; the pieces meet at `t0` and at `t1` within 1e-6 |
| C8 | `ppm` with default settings at 0, 10, 25.4, 50, 100, 125, 150, 250, 400 mm/s | 3.5528, 4.3039, 5.4646, 7.3287, 11.1551, 13.0874, 15.0323, 22.4987, 27.9157 |
| C9 | `ppm(125)` with `pointer.rate_ratio` 0.5; with `pointer.dpi` 120 and `pointer.scale` 2 | 8.2805; 32.7184 |
| C10 | index below 0.125 or above 3.0 | same curve as 0.125 / 3.0 |

**Stretch** (tolerance 1e-4 relative)

| Id | Check | Expected |
|---|---|---|
| K1 | `k()` with default settings; with `pointer.flat_factor = 2`; `= 0.005` | 11.68504; 23.37008; 0.0584252 |
| K2 | `stretch(s)` with default settings at 0, 12.5, 125, 400, 1250 mm/s | 0.30404, 0.38442, 1.12001, 2.38901, 2.05207 |
| K3 | velocity meter (§9.3) with span 30 ms: `restart(0)`, then a push of distance 1.0 at time k × 0.008 for k = 1…10 | every call returns 125.0 ± 1e-6 |

**Mirror** (`fresh.guard_ms = 0` unless the row says otherwise, so that the numbers show the stretch alone)

| Id | Tape | Expected |
|---|---|---|
| M1 | one finger at (30, 70), sweep (48, 0) in 48 frames | one touch, in slot 0, first at (949.021, 1012.443) ± 0.02; x travel 48 × 1.12001 = 53.761 ± 0.01, y travel 0; the last frame has no touch; every frame's time is the tape's; the button is never down |
| M2 | the same sweep in 480 frames (12.5 mm/s) | x travel 48 × 0.38442 = 18.45 ± 0.3 |
| M3 | M1 with `pointer.flat_factor = 2`; M1 with `pointer.dpi = 120` and `pointer.scale = 2` | x travel 26.880 ± 0.01; 134.401 ± 0.02 |
| M4 | two fingers at (52, 30) and (74, 30), sweep (0, 32) in 32 frames | two touches, slots 0 and 1, in every frame exactly at their centred positions; each travels (0, 32) ± 0.001 |
| M5 | a finger in slot 0 at (30, 70) moves (48, 0) in 48 frames and stays; a second lands in slot 1 at (90, 40); both then move (0, 10) in 10 frames; both lift | the second appears at its centred position + (5.761, 0) ± 0.01; in the last 10 moving frames both move (0, 1) per frame ± 0.001 |
| M6 | M5's tape, then a finger lands at (30, 70) | it appears at (949.021, 1012.443) ± 0.02: the shared offset is zero again |
| M7 | one contact at (60, 50): 3 frames with sizes 8 / 8, 3 frames with 24 / 16, 3 frames with 12 / 12, 3 frames with 9 / 9, then gone | no touch in frames 1–3; a touch in frames 4–9; none from frame 10 |
| M8 | contact A in slot 0 at (120, 90) with sizes 950 / 700 for 10 frames, then 400 / 320 for 50 more; finger B lands in slot 1 at (30, 40) in the third frame and sweeps (48, 0) in 48 frames | A never appears; B's x travel is 53.761 ± 0.01 (it is the lone finger) |
| M9 | M8 with `reject.palm_size = 0` | A appears from its first frame; B's x travel is 48.0 ± 0.001 |
| M10 | M1 with `pad.flip = on` | first position (1050.979, 987.557) ± 0.02; x travel −53.761 ± 0.01 |
| M11 | `lift.hold_size = 30`: a finger at (30, 70) moves (24, 0) in 24 frames with default sizes, then (5, 0) in 5 frames with sizes 24 / 24, then is gone | x travel 24 × 1.12001 = 26.880 ± 0.01 after the 24th moving frame; the position is the same in the five frames that follow |
| M12 | `lift.hold_pressure = 30`: as M11, but the five last frames have default sizes and pressure 10 | as M11 |
| M13 | `button.freeze_fingers = on`: finger A lands in slot 0 at (40, 95); in the next frame the button goes down; in the next, finger B lands in slot 1 at (100, 40); B moves (36, 0) in 36 frames; the button goes up; A moves (0, −5) in 5 frames; both lift | A's position is the same from its first frame until the button is up; B's x travel is 36 × 1.12001 = 40.320 ± 0.01; in the frame in which the button goes up no position changes; then A moves (0, −1) per frame ± 0.001; `button` in the frames follows the tape |
| M14 | M13 with the setting off | B's x travel is 36.0 ± 0.001 |
| M15 | one finger at (20, 60) moves (10, 0) in each of 5 frames | x steps 4.0, 8.0, 12.0, 12.0, 12.0 (± 0.001); unlimited, each step would be 10 × 2.05207 = 20.52 |
| M16 | a finger down with the button held, then `Link::close` | the last frame has no touch and the button up |
| M17 | stress, one tape per generator seed 0…255. A tape is 2 to 5 gestures. A gesture has 1 to 6 contacts, each starting anywhere on the pad and moving in a straight line to another point of the pad in 1 to 125 frames (8 ms to 1 s); contacts land together or one frame apart, and lift likewise. Touch major and minor are drawn from {0, 9, 10, 11, 20, 21, 400, 900, 901, 1020} — the ends of the range and both sides of every threshold of §7.3 — and pressure from {0, 95, 253}. In one gesture of four the button is held during a random run of frames. `pad.flip` and `button.freeze_fingers` are drawn per tape, `lift.hold_size` and `lift.hold_pressure` from {0, 30}, `fresh.guard_ms` from {0, 200} | every position in every frame lies within 0…2000; the touches of every frame are in ascending slot order with slots ≤ 15; the last frame has no touch and the button up; no panic |
| M18 | default settings. One finger lands at (30, 70); then eight times: a pause of 8 ms, then a frame that moves it by (0, 0.25) — frames 16 ms apart, 15.625 mm/s; then one frame with no finger, 136 ms after the landing. On the real trackpad this is a movement: the finger passes 1.3 mm in the sixth moving frame | in each of the first seven moving frames the touch moves (0, 0.25) ± 0.001, as the finger does, so it too passes 1.3 mm from its first position in the sixth; the eighth moves it 0.25 × 0.40456 = 0.1011; y travel 1.8511 ± 0.001 |
| M19 | M18's tape with `fresh.guard_ms = 0` | y travel 8 × 0.25 × 0.40456 = 0.8091 ± 0.001: below 1.3 mm, the case §8.7 exists for |
| M20 | default settings. One finger lands at (30, 70) and stays for 26 more frames (208 ms); then it moves (0, 0.25) in each of 4 frames | the touch is no longer fresh: the four steps are 0.0928, 0.1095, 0.1264, 0.1264 (± 0.0005), the stretch at 10.42, 20.83, 31.25 and 31.25 mm/s; y travel 0.4550 ± 0.001 |
| M21 | M1's tape with default settings | each of the first two moving frames moves the touch (1, 0) ± 0.001; x travel 2 + 46 × 1.12001 = 53.5205 ± 0.01 |
| M22 | one finger in slot 0 at (60, 50) for 3 frames; in the fourth frame it is renewed, at the same place; 3 more frames; lift | seven frames with one touch in slot 0, all at the same position; its life is one value in frames 1–3 and another in frames 4–7 |
| M23 | default settings. One finger lands at (30, 70) and moves, one frame each, by (0, 0.25) five times, then by (0, 3), then by (0, 1); lift | the steps are 0.25 five times, then 3.0 — the report that crosses 1.6 mm is passed on whole — (all ± 0.001), then 1 × 1.46799 = 1.468 ± 0.001, the stretch at 4.25 mm in 24 ms = 177.08 mm/s; y travel 5.718 ± 0.002 |
| M24 | default settings. One finger lands at (30, 70); in the next frame the button goes down, the finger unmoved; then it moves (0, 0.25) in each of 4 frames with the button held; button up; lift | the touch is not fresh from the press on: the four steps are 0.1011, 0.1095, 0.1264, 0.1264 (± 0.0005), the stretch at 15.625, 20.83, 31.25 and 31.25 mm/s; without the press they would be 0.25 each, as in M18 |
| M25 | default settings and `button.freeze_fingers = on`. Finger A lands in slot 0 at (40, 95); in the next frame the button goes down; in the next, finger B lands in slot 1 at (100, 40); B moves (0, 0.25) in each of 4 frames; button up; both lift | A does not move; B is never fresh: each of its four steps is 0.25 × 0.5055 = 0.1264 ± 0.0005 |

**Encoder** (one encoder, the frames given to it one after another; events are written `CODE value`)

| Id | Frame | Expected events |
|---|---|---|
| E1 | time 5.0, button up, one touch: slot 2, life 5, (1000, 1000.5) | `ABS_MT_SLOT` 2, `ABS_MT_TRACKING_ID` 1, `ABS_MT_POSITION_X` 1000000, `ABS_MT_POSITION_Y` 1000500, `BTN_TOOL_FINGER` 1, `BTN_TOUCH` 1, `ABS_X` 1000000, `ABS_Y` 1000500, `SYN_REPORT`; returns 5.0 |
| E2 | time 5.008, the same touch at (1000.25, 1000.5) | `ABS_MT_SLOT` 2, `ABS_MT_POSITION_X` 1000250, `ABS_X` 1000250, `SYN_REPORT` |
| E3 | the same frame once more | no event |
| E4 | time 5.016, one touch: slot 2, life 6, same position | two reports: `ABS_MT_SLOT` 2, `ABS_MT_TRACKING_ID` −1, `BTN_TOOL_FINGER` 0, `BTN_TOUCH` 0, `SYN_REPORT`; then `ABS_MT_SLOT` 2, `ABS_MT_TRACKING_ID` 2, `ABS_MT_POSITION_X` 1000250, `ABS_MT_POSITION_Y` 1000500, `BTN_TOOL_FINGER` 1, `BTN_TOUCH` 1, `SYN_REPORT` |
| E5 | time 5.024, button down, two touches: slot 0, life 7, (990, 1000) and the touch of E4 unchanged | `ABS_MT_SLOT` 0, `ABS_MT_TRACKING_ID` 3, `ABS_MT_POSITION_X` 990000, `ABS_MT_POSITION_Y` 1000000, `BTN_TOOL_FINGER` 0, `BTN_TOOL_DOUBLETAP` 1, `ABS_X` 990000, `ABS_Y` 1000000, `BTN_LEFT` 1, `SYN_REPORT` — nothing for slot 2, whose touch has not changed |
| E6 | time 5.0 (earlier than the last), button up, no touch | `ABS_MT_SLOT` 0, `ABS_MT_TRACKING_ID` −1, `ABS_MT_SLOT` 2, `ABS_MT_TRACKING_ID` −1, `BTN_TOOL_DOUBLETAP` 0, `BTN_TOUCH` 0, `BTN_LEFT` 0, `SYN_REPORT`; returns 5.024 |
| E7 | the encoder with a device whose next write fails with an error other than an interruption — "would block" as much as any other. A frame with one touch is put; then a second frame and a reset | after the first frame the coast stage's `fault()` gives the error: a write that would block is a fault like any other (§12.4). The second frame and the reset write nothing |

**Coasting** (default settings; timers run for 4 s after the tape)

| Id | Tape | Expected |
|---|---|---|
| Q1 | M4's tape | after the pad is empty both touches stay and move on: further y travel (125 − 3) × 0.5 = 61.0 ± 0.2, x unchanged, their distance constant; the frame with no touch comes at 0.264 + 1.872 + 0.12 = 2.256 ± 0.02 s after the first frame |
| Q2 | as Q1, but the second finger lifts one frame after the first, without moving in between | the first finger's touch never disappears before the end; further travel after the pad is empty (107.14 − 3) × 0.5 = 52.1 ± 0.5 (the midpoint's last measured speed is 6 mm in 56 ms) |
| Q3 | M4's sweep, then both fingers stay still for 13 frames (104 ms), then lift | no coast: the frame that follows the pad's empty frame has no touch |
| Q4 | M4's sweep, then one finger lifts and the other stays still for 20 frames, then lifts | both touches are written in every frame up to 56 ms after the first finger lifted; 0.060 ± 0.001 s after it lifted comes one frame with the other touch alone, written by the timer, and no frame after that holds two touches; no coast |
| Q5 | Q1, and 200 ms after the lift a finger lands at (100, 80) and stays | nothing is written at the landing, and the finger's touch is never written; the ghosts stop where the tick of 192 ms left them, further travel 62.5 × (1 − e^(−0.384)) = 19.9 ± 0.2; exactly one frame follows, with no touch, 0.450 ± 0.001 s after the lift; `wake_at()` is `None` after it |
| Q6 | two fingers at (58, 64) and (80, 64) move apart by 16 mm each in 32 frames, then lift | no coast |
| Q7 | Q1 with `coast.use = off` | no coast |
| Q8 | two fingers at (52, 30) and (74, 30) move (0, 8) in each of 10 frames, then lift together | the initial speed is capped: further y travel (800 − 3) × 0.5 = 398.5 ± 1.0 |
| Q9 | M4's sweep; then one frame in which the second finger is gone and the first has not moved; then no frame at all | both touches are present until 60 ms after that frame; then exactly one frame, 0.060 ± 0.001 s after it, with the first finger's touch alone where it was; no frame after it; `wake_at()` is `None` |
| Q10 | two fingers at (58, 44) and (80, 44) move apart along x by 16 mm each in 16 frames, then both move (0, 32) in 32 frames, then lift together | no coast, although the two were moving alike when they lifted: the pair is spoiled |
| Q11 | M4's tape, but the second finger does not move (a) in the first moving frame, (b) in the first two, so that it ends 1 mm or 2 mm behind the first | a coast as in Q1 in both: the touches travel on by 61.0 ± 0.2 in y |
| Q12 | M4's tape with the button down in moving frames 5 to 10 | no coast |
| Q13 | M4's sweep, then `close(now)`, at four moments: (a) after the sixteenth moving frame; (b) after a frame in which one finger is gone, the other still down; (c) 100 ms after both lifted together; (d) 1.95 s after both lifted together | in each case: one frame with no touch and the button up, with time `now`, is written by the call; `wake_at()` is `None`; 4 s of timers add no frame |
| Q14 | M4's sweep, but in the last moving frame the second finger is renewed; lift | no coast: the pair with the renewed touch is one frame old and has no speed yet |
| Q15 | Q11's tape, but the second finger does not move in the first three moving frames | no coast: one-sided — the first finger had gone 4 mm when the second had gone 1 mm |
| Q16 | two fingers at (52, 30) and (74, 30): both move (0, 24) in 12 frames; both move back in 12 frames; they move apart along x by 5 mm each in 5 frames; both move (0, 12) in 12 frames; lift together. For libinput the middle part can turn the scroll into a pinch | no coast, although the two moved alike at 125 mm/s when they lifted |
| Q17 | M4's sweep with the fingers starting at (40, 30) and (74, 30); and with them starting at (52, 30) and (74, 52) | no coast in either: 34 mm apart in x; 22 mm apart in y |
| Q18 | three fingers at (40, 30), (60, 30) and (80, 30) for 3 frames; the third lifts; the two that are left sweep (0, 32) in 32 frames and lift | no coast: the pair began from three touches |
| Q19 | one finger at (60, 50) for 5 frames, unmoved, then gone; then M4's tape, its first frame (a) 104 ms, (b) 400 ms after the frame in which that finger was gone | (a) no coast: the sweep began in the wake of a possible tap; (b) a coast as in Q1 |
| Q20 | M4's tape; 96 ms after its last frame the two fingers land again at (52, 30) and (74, 30) and M4's tape is played once more | the first coast stops at the landing, after 10.1 ± 0.2 mm; the landing frame and the next are held back; the frame after them, in which both fingers have moved 2 mm, is answered 16 ms after the landing by three frames with its time: one with no touch, the pair where it landed, the pair as it is; the second sweep coasts as in Q1, 61.0 ± 0.2: an episode that ended in a coast leaves no wake |
| Q21 | a long scroll with drift: two fingers at (52, 20) and (74, 20); the first moves (0, 1) in each of 80 frames; the second does the same but stands still in frames 10, 20, 30, 40 and 50, so that it ends 5 mm behind; lift together | a coast: both touches travel on by 61.0 ± 0.2 in y |
| Q22 | a short quick flick: two fingers at (52, 30) and (74, 30) move (0, 2.5) in each of 5 frames and lift together, 48 ms after they landed; and the same with the first finger landing one frame before the second | a coast in both: (312.5 − 3) × 0.5 = 154.8 ± 0.3 in y |
| Q23 | a scroll in an arc: two fingers at (52, 30) and (74, 30) both follow a quarter circle of radius 30 mm in 40 frames — in moving frame k each is displaced from its start by (30 × (1 − cos θ), 30 × sin θ) with θ = k × 2.25°; lift together | a coast: both touches travel on by (71.3, 9.9) ± 0.5, the same for both — 72.0 mm along the chord of the last 56 ms, 7.9° from the x axis |
| Q24 | there and back, with a late shift: two fingers at (52, 30) and (74, 30) move (0, 40) in 40 frames, then (0, −48) in 48 frames; in the 20th, 21st and 22nd frame of the way back the first also moves 1 mm to the left and the second 1 mm to the right; lift together | a coast of 61.0 ± 0.2 in −y: the pair was settled before the fingers shifted, so passing their starting places 6 mm farther apart no longer counts |
| Q25 | a quick turn back after a shift: two fingers at (52, 30) and (74, 30) move (0, 2) in each of 6 frames, the first also 2 mm to the left in the first of them, the second 2 mm to the right in the second; then both move (0, −1) in each of 8 frames; lift together, 120 ms after landing | the coast is cut short: one tick is written, the touches 1.0 ± 0.05 mm on in −y, and at the second tick, 16 ms after the lift, a frame with no touch — the frame that tick would have given fails *apart* against the first anchor, the touches being back near their starting places 4 mm farther apart. The same tape without the two sideways steps coasts, 61.0 ± 0.2 in −y |
| Q26 | the same while one finger still waits: Q25's tape up to its last moving frame; then one frame in which the second finger is gone and the first has not moved; then the first moves (0, −1) in each of 4 frames | in the frame in which the second finger is gone both touches are written, the ghost in the second's place; from the second of the four moving frames on the real touch is written alone: with the ghost, 2.24 mm on in −y, the frame would fail *apart* against the first anchor. The first moving frame lies 0.4° inside the limit and is not asserted. In no written frame of the test do two touches lie 1.5 mm or more from where they were in the pair's first frame, in directions 80° or more apart |
| Q27 | a late timer: two fingers at (52, 30) and (74, 30); in successive frames both move in y by 3, then by 6.5 seven times, then by 6.25, then by −6.5 seven times; the first also moves 2 mm to the left in the first of these frames, the second 2 mm to the right in the second; lift together, 136 ms after landing. Run (a) with the timer on time, (b) with the timer 4 ms late | (a) a coast, its speed capped at 800 mm/s, 398.5 ± 1.0 in −y: the tick 8 ms after the lift puts both touches 2.90 ± 0.05 mm short of the height at which they started, the tick at 16 ms 3.35 ± 0.05 mm past it — both clear of the test. (b) the first call, 12 ms after the lift, would put them 0.24 mm past it, each 2 mm to its side: a frame with no touch is written instead, and nothing after it |
| Q28 | a replaced contact before a scroll: one finger in slot 0 at (52, 30) for 3 frames, unmoved; in the fourth frame it is renewed, at the same place; it then moves (0, 1) in each of 3 frames; a second finger lands at (74, 33); both sweep (0, 32) in 32 frames and lift together | no coast: the contact that was renewed was down in the same episode, so the pair's two touches are not the only ones. The same tape without the renewal coasts, 61.0 ± 0.2 |
| Q29 | a two-finger tap that slides a little: two fingers at (52, 30) and (74, 30) both move (0, 0.4) in each of 3 frames and lift together, 32 ms after landing | no ghost: the frame with no touch is written as it came, 32 ms after the first frame, and nothing after it. Each finger moved 1.20 mm at 50 mm/s — fast enough to coast, but neither has moved 1.6 mm |
| Q30 | the same tap, lifted one finger after the other: two fingers at (52, 30) and (74, 30); in 3 frames the first moves to y = 30.4, 30.8, 31.2 and the second to y = 30.27, 30.53, 30.8; then a frame in which the first is gone and the second has not moved; a frame with the second at (74, 31.09); a frame with no touch | no ghost: every written frame holds exactly the touches of the frame that came, at the same places; the fourth and the fifth hold the second touch alone |
| Q31 | a scroll after a press: one finger at (52, 30) for 3 frames; the button is down in the next 2 frames and up in the 3 after them, the finger unmoved throughout; a second finger lands at (74, 30); both sweep (0, 32) in 32 frames and lift together | no coast: the button was down since the last frame without a touch. The same tape without the press coasts, 61.0 ± 0.2 |
| Q32 | a finger put back: two fingers at (52, 30) and (74, 30) both move (0, 1) in each of 8 frames; the second lifts and the first moves on, (0, 1) in each of 25 frames; in the next frame the first has moved (0, 1) again and the second is down again, a new contact at x = 74 and the first's y; both move (0, 1) in each of 32 frames and lift together | the second finger's ghost is dropped 60 ms after it lifted; no coast at the end, although the new pair begins 140 ms later: the finger that lifted was down in the same episode |
| Q33 | one contact ends as another begins: a finger in slot 0 at (52, 30) moves (0, 1) in each of 2 frames; in the next frame it is gone and a finger is down in slot 1 at (60, 40); in the next a finger lands in slot 2 at (82, 40). Then (a) both move (0, 0.4) in each of 3 frames and lift together; (b) both sweep (0, 32) in 32 frames and lift together; (c) as (a), and M4's tape with its first frame 104 ms after the last frame of (a) | (a) no ghost: every written frame holds exactly the touches of the frame that came. (b) no coast: the touch of slot 0 was down in the same episode. (c) no coast for M4's sweep: the episode before it held touches that never moved, so the sweep lies in a wake |
| Q34 | a contact that outlives another: a finger in slot 0 at (40, 30) moves (0, 2) in each of 8 frames; in the next frame it moves (0, 2) again and a second lands in slot 1 at (80, 60); the first moves (0, 2) in each of 2 more frames and lifts; the second stays, unmoved, for 18 frames (144 ms); a third lands in slot 0 at (58, 60); in each of 3 frames the third moves (0, 0.4) and the second (0, 0.7); both lift together | no ghost: every written frame holds exactly the touches of the frame that came, and the frame with no touch is written with its own time |
| Q35 | a late timer, then waiting frames: M4's tape, and no timer is served after its last frame. Two fingers land at (52, 30) and (74, 30) 48 ms after that frame, have both moved (0, 2) in the next frame and stay unmoved for 14 more; before any of these 16 frames is fed, `on_timer` is called once with the landing's time + 0.400 s; then the 16 are fed. Timers are served again from here: 408 ms after the landing a frame in which both have moved (0, 2) once more; 5 frames unmoved; at 456 ms a frame in which the first has moved 2 mm to the left and the second 2 mm to the right; both move (0, 1) in each of 16 frames; lift together | the late call writes one frame with the two ghosts; the landing frame is held back; the frame after it is answered by a frame with no touch, the new pair where it landed and the pair as it is, all three with the time of the late call and not their own; no coast at the end: the pair's 120 ms of anchors run from the time its first frame reached the device, so the frame at 456 ms is tested and fails *apart*. The same tape without the sideways step coasts, 61.0 ± 0.2 |
| Q36 | a quiet pair: one finger at (52, 30) for 26 frames (200 ms), unmoved; a second lands at (74, 30); 62 more frames in which neither moves; a frame in which both have moved (0, 2), 504 ms after the landing; a frame in which the first has moved 2 mm to the left and the second 2 mm to the right; both move (0, 1) in each of 16 frames; lift together | no coast: of the pair's frames only the first reached the device before the move, so the frame with the move is an anchor still, and the next one fails *apart* against it. The same tape without the sideways step coasts, 61.0 ± 0.2 |
| Q37 | a flick that waited: M4's tape, and no timer is served after its last frame. Two fingers land at (52, 30) and (74, 30) 48 ms after that frame, move (0, 2.5) in each of 5 frames and lift. (a) The frame with no touch comes 48 ms after the landing; before any of these 7 frames is fed, `on_timer` is called once with the landing's time + 0.064 s. (b) The frame with no touch comes 120 ms after the landing — 80 ms after the last movement, with no frame in between; the one call is made with the landing's time + 0.136 s. Then the frames are fed and timers are served again | (a) the landing frame is held back; the frame after it is answered by a frame with no touch, the pair where it landed and the pair as it is; these and the four frames that follow, six frames with touches, are written with the time of the late call, and a coast follows as in Q22: (312.5 − 3) × 0.5 = 154.8 ± 0.3 in y — the same as when the timers are served on time: the meters go by the times the frames came with. (b) no coast, late or on time: the fingers had stopped 80 ms before they lifted |
| Q38 | settings changed in mid-coast: Q1's tape; 200 ms after its last frame `retune` is called with (a) `coast.use = off`, (b) `coast.time_constant_ms = 100`; then M4's tape once more, its first frame 3 s after the first frame of the first | in both, the first coast is Q1's, untouched: 61.0 ± 0.2, no tick moves a touch backwards, the frame with no touch 2.256 ± 0.02 s after the first frame. The second sweep goes by the new values: (a) no coast; (b) a coast of (125 − 3) × 0.1 = 12.2 ± 0.1 |
| Q39 | a halt in mid-coast: Q1's tape; timers are served up to 204 ms after its last frame, then `halt` is called with that time | `halt` writes no frame, and `wake_at()` is then 0.454 s after the tape's last frame. The last frame with the two touches is the tick of 200 ms: further y travel 125 × 0.5 × (1 − e^(−0.4)) = 20.6 ± 0.2, x unchanged. Exactly one frame follows, with no touch, 0.454 ± 0.001 s after the tape's last frame. A second `halt` 100 ms after the first changes none of this |
| Q40 | a halt in the rest: Q1's tape; `halt` 1.9 s after its last frame | nothing changes: Q1's travel, and the frame with no touch 2.256 ± 0.02 s after the first frame |
| Q41 | a halt in following: Q9's tape; `halt` 20 ms after its last frame; 12 ms later the first finger lifts | `halt` writes exactly one frame, with its time: the first finger's touch alone, where it was; `wake_at()` is `None`. The frame with no touch is written as it came, and nothing follows it. Without the `halt` the same tape coasts on by more than 40 mm |
| Q42 | a halt with nothing to end: (a) `halt` on a stage that has seen no frame; (b) Q1's tape, with `halt` called 1 ms after its 17th frame, both fingers down | (a) no frame, and `wake_at()` is `None`; (b) every frame written is the same as in Q1 |
| Q43 | a touch in a halted coast: as Q39; 300 ms after the tape's last frame one finger lands at (60, 40) and stays | nothing is written at the landing, and the finger's touch is never written; the one frame with no touch comes 0.454 ± 0.001 s after the tape's last frame, as in Q39; `wake_at()` is `None` after it |
| Q44 | a lift read after its halt: Q1's tape without its last frame, the one with no touch; `halt` is called with (a) that frame's time + 4 ms, (b) that frame's time, (c) that frame's time − 1 ms; then that frame is fed. In each, M4's tape follows once more, its first frame 3 s after the first frame of the first | (a), (b): `halt` writes nothing; the frame with no touch is written as it came, 0.264 s after the first frame, the 34th frame written and the last of the first sweep; no touch moves on, and `wake_at()` is `None`. (c): Q1's coast, 61.0 ± 0.2, the frame with no touch 2.256 ± 0.02 s after the first frame. In all three the second sweep coasts as Q1: 61.0 ± 0.2, its frame with no touch 5.256 ± 0.02 s after the first frame of the first |
| Q45 | a first lift read after its halt: Q2's tape without its last two frames; `halt` is called with the time of the first of the two — the frame in which one finger is left — + 4 ms; then both are fed, the second, with no touch, 8 ms after the first and so later than the halt | both are written as they came: the remaining finger's touch alone, with no ghost beside it, then no touch; 35 frames in all, `wake_at()` is `None` after each of the two, and nothing coasts. With `halt` called 1 ms before the first of the two frames instead: Q2's coast, 52.1 ± 0.5 |
| Q46 | a tap that catches: Q1's tape; 200 ms after the lift (a) a finger lands at (100, 80), stays for 9 more frames and lifts; (b) a finger lands at (60, 50), 8 ms later a second at (82, 50), both stay for 12 frames and lift together. In each, M4's tape follows, its first frame 3 s after the first frame of the first | (a), (b): as Q5 — no touch of the catching fingers is written; the ghosts' further travel is 19.9 ± 0.2; one frame with no touch 0.450 ± 0.001 s after the lift. The sweep that follows coasts as Q1, 61.0 ± 0.2, its frame with no touch 5.256 ± 0.02 s after the first frame of the first |
| Q47 | one finger lands and moves on: Q1's tape; 200 ms after the lift a finger lands at (100, 80), moves (1, 0) in each of 60 frames and lifts | the landing frame and the next are held back; the ghosts' further travel is 19.9 ± 0.2. The frame after them, in which the finger is 2 mm from where it landed, is answered 0.216 s after the lift by three frames with its time: one with no touch, the finger's touch alone where it landed, and that touch as it is, 2 mm on. Every later frame is written as it came: 60 frames with the touch in all, and the frame with no touch 0.688 s after the lift; `wake_at()` is `None` from the answer on, and no frame comes at 0.450 s |
| Q48 | two fingers land one after the other and move on: Q1's tape; 200 ms after the lift a finger lands at (52, 30) and moves (0, 2) in each of 2 frames; in the next frame, 24 ms after it landed, it has moved (0, 1) more and a second finger is down at (74, 31); both move (0, 1) in each of 31 frames and lift together | the landing frame is held back; the frame after it is answered 0.208 s after the lift by three frames with its time: one with no touch, the first finger's touch alone where it landed, and that touch as it is; every later frame is written as it came, the pair from 0.224 s on; the ghosts' further travel is 19.9 ± 0.2; the pair's scroll coasts as Q1, 61.0 ± 0.2 |
| Q49 | a press in a catch: Q1's tape; 200 ms after the lift a finger lands at (100, 80); in the next frame the button is down; in the next it is up; in the next the finger has lifted | the landing frame is held back; the frame with the button down is answered at once, 0.208 s after the lift, by three frames with its time: one with no touch, the touch with the button up, the touch with the button down; the two frames after it are written as they came; `wake_at()` is `None` |
| Q50 | fingers that rest and then move: Q1's tape; 200 ms after the lift (a) one finger lands at (100, 80), rests, and from 1.000 s after the lift moves (4, 0) in each of 10 frames and lifts; (b) two fingers land at (52, 30) and (74, 30), rest, and from 1.000 s after the lift move (0, 1) in each of 32 frames and lift together | in both: one frame with no touch 0.450 ± 0.001 s after the lift, and no other frame before 1.008 s. The second moving frame, at 1.008 s, is answered by two frames with its time, and no frame with no touch: the touches where they landed, then the touches as they are. Every frame after it is written as it came: (a) 10 frames with the one touch in all, and the frame with no touch at 1.080 s; (b) the pair's scroll coasts as Q1, 61.0 ± 0.2 |
| Q51 | a reset in a catch: Q5's tape, then `close(now)` 300 ms after the lift | one frame with no touch and the button up, with time `now`; the finger's touch is never written; `wake_at()` is `None`; 4 s of timers add no frame |
| Q52 | a short flick in a coast: Q1's tape; 200 ms after the lift (a) one finger lands at (100, 80), has moved (2, 0) in the next frame and has lifted in the one after; (b) two fingers land at (52, 30) and (74, 30), have both moved (0, 2) in the next frame and have lifted in the one after | in both the frame with the movement is answered 0.208 s after the lift by three frames with its time: one with no touch, the touches where they landed, the touches 2 mm on. (a) the frame with no touch follows 0.216 s after the lift, as it came, and nothing after it. (b) the lift launches a coast, as the same flick does with no coast before it: (250 − 3) × 0.5 = 123.5 ± 0.3 in y |
| Q53 | landings beside a resting finger: Q1's tape; 200 ms after the lift finger A lands at (100, 80) and rests; 300, 500 and 700 ms after the lift a second finger lands at (60, 40), stays for 5 frames and is gone in the next. (a) From 1.000 s after the lift A moves (4, 0) in each of 3 frames and lifts. (b) 1.000 s after the lift a second finger lands once more, at (64, 44), and stays; in each of the next 2 frames A moves (4, 0); then both lift | in both: one frame with no touch 0.450 ± 0.001 s after the lift and no other frame before 1.008 s; no touch of the three short landings is ever written. At 1.008 s two frames with that time: (a) A's touch alone where it landed, then as it is; (b) A's touch where it landed together with the second finger's where it landed the last time, at (64, 44), then both as they are. Every later frame is written as it came |

**Link**

| Id | Input | Expected |
|---|---|---|
| L1 | events for slot 0 and slot 1 down, `SYN_REPORT` | a frame; two contacts at the taped positions in mm (± 0.02) |
| L2 | an `ABS_MT_SLOT` event with value 40, then a position | ignored; no change |
| L3 | `SYN_DROPPED`, some events, `SYN_REPORT` | nothing for all but the last, which ends the lost events: the state is read back (§5.5) and a frame follows |
| L4 | two fingers down; a frame selecting slot 0; `SYN_DROPPED`; the pad's read-back then says: selected slot 1, slot 0 at x 41 mm, slot 1 at x 82 mm; `SYN_REPORT`; then an X event for 90 mm **without** a slot selector; `SYN_REPORT` | slot 0 at 41 mm, slot 1 at 90 mm |
| L5 | read-back with the button down | the button is down in the frame that ends the lost events |
| L6 | `Link::open` with a read-back that already contains a finger | the finger is in the first frame; `set_grab` calls are `[true]` |
| L7 | the pad refuses the grab | `Link::open` fails |
| L8 | the device fails at its first report; one finger-down frame fed | `Err(LinkError::Fatal)`; `set_grab` calls are `[true, false]` |
| L9 | the device fails at its third report; three finger frames, each moved, fed one after another | the first two feeds are `Ok`, the third is `Err(LinkError::Fatal)`; the last `set_grab` call is `false` |
| L10 | the pad's next read fails with `ENODEV`; with `EIO` | `Err(LinkError::Unplugged)`; last `set_grab` call `false` |
| L11 | the next read fails with error 22 | `Err(LinkError::Fatal)` |
| L12 | a read-back with slot 3 holding sizes 400 / 320 and slot 4 holding sizes 9 / 9, then one frame | the contacts carry those sizes; the surface frame has a touch in slot 3 only |
| L13 | a finger in slot 0 for two frames; `SYN_DROPPED`; the pad's read-back then holds slot 0 with another tracking id at the same raw position; `SYN_REPORT` | the surface frame for it has one touch in slot 0, at the same position, with a different life from the frame before |

**Discovery** (a directory tree built under the system's temporary directory in the layout of §5.7)

| Id | Tree | Expected |
|---|---|---|
| D1 | `event6` and `event7`, both `05ac:0265`, bus `0003`, name `Apple Inc. Magic Trackpad`, capabilities `673800001000003`, interface protocols `00` and `02` | two candidates; only `/dev/input/event7` is usable |
| D2 | bus `0005`, vendor `004c`, no USB interface directory | usable |
| D3 | bus `0005`, vendor `4d54` (the virtual device), or any other vendor | no candidate |
| D4 | right ids but capabilities without bit 0x35 | no candidate |
| D5 | `event10` and `event9` both usable | `event9` comes first |

**Settings and command line**

| Id | Check | Expected |
|---|---|---|
| P1 | the text of `template()`, read | equals `Settings::default()`, no warning |
| P2 | `pointer.scale = 99` | 4.0 and one warning |
| P3 | `pad.flip = sideways`; `nonsense = 1`; a line without `=` | defaults kept; three warnings, each naming its line number |
| P4 | `pad.flip = on # comment`, extra spaces, a `#` line, an empty line | read; no warning |
| P5 | the same name twice | the later value |
| P6 | a text of 2000 lines | only the first 1000 are read; one warning |
| P7 | binary with `bogus`; with no argument | exit status 2; standard error starts with `usage: mt2d`; standard output empty |
| P8 | binary with `template` | exit 0; the output reads back as in P1 |
| P9 | binary with `table --config <nonexistent path in a temp dir>`; with `--version` | exit 0 |

**Key sender** (`dist/mt2d-keys` is read into `/bin/bash -p`, started with an empty environment, in which the `kill` of the shell has been switched off, a function of that name prints its arguments on one line, and `PATH` names no directory — so no signal can be sent; its one argument is a file in a temporary directory; 4194304 is above the largest process number the kernel gives out)

| Id | Input | Expected |
|---|---|---|
| H1 | the file holds `4194304`; standard input is the eleven lines `/main`, `+control`, `+meta`, `-meta`, `-control`, `+shift`, `-shift`, `control`, ` +control` (a blank first), an empty line, `+` | seven lines `-URG 4194304` and nothing else |
| H2 | the same input; the file (a) does not exist, (b) is empty, (c) holds `Linux`, (d) holds `0`, (e) holds `-1`; (f) no argument is given | nothing is printed |
| H3 | the file holds two lines, `4194304` and `77`; standard input is `+control` | one line, `-URG 4194304` |

The tests never run `mt2d run` or `mt2d check`, never open anything under `/dev`, send no signal and load no compositor script.

## 17. Register of constants

Settings defaults are in §11.2. The remaining constants:

| Constant | Value | Source or reason |
|---|---|---|
| Event record size, ioctl parts, codes, structure sizes | §5 | [S-1] |
| Device ids `05ac`/`004c` : `0265` | §2 | observed; [S-7] |
| Fixture ranges and resolutions | §16.2 | [S-2] |
| Touch and palm rule and thresholds 20, 10, 900 | §7.3 | [S-7] (values), [S-16] (rule) |
| Apple curve table; curve formulas; 67, 96 | §9 | [S-4], [S-5] |
| Acceleration index range 0.125–3.0 | §9.1 | [S-5] (rows with a three-part curve) |
| Flat-profile constant 0.2968, normalization 1000 per inch, factor range 0.005–2 | §8.4 | [S-16] |
| libinput's movement limits 20 mm and 7 mm per 12 ms | §8.3 | [S-16] |
| Limiter 18 mm and 6 mm per 12 ms | §8.3 | chosen: below libinput's limits by a tenth and a seventh |
| Virtual vendor `0x4D54`, product 1, bus Bluetooth | §6 | chosen, reasons in §6; [S-16] for the bus |
| Surface 2000 mm, 1000 units/mm, 16 slots | §6 | chosen, reasons there; [S-2] for the slot count |
| Timestamp acceptance: greater than zero, not in the future, at most 10 s old | §6 | [S-6] |
| Speed window 30 ms | §9.3 | chosen: ≥ 2 reports at any plausible rate |
| Loop periods 1 s, 500 ms; read bound 16 × 64 records; file bound 64 KiB / 1000 lines; slot cap 16 | §11, §12 | chosen: bounded work, imperceptible delay; [S-2] for the slot count |
| Watchdog 5 s, restart delay 2 s, restart limit 3 per 30 s | §14.2 | chosen: five missed one-second reports; gives up quickly on a persistent fault |
| Test frame period 8 ms | §16 | chosen: 125 reports a second, 1 mm per frame = 125 mm/s |
| Test finger defaults: pressure 95, touch major 400, touch minor 320 | §16.2 | chosen: inside the touch range of §7.3 with a wide margin on both sides |
| Stress test domains (M17), random tapes | §16.3, §16.2 | derived there from the device ranges [S-2] and the thresholds of §7.3 |
| Sealed context: variable list, toolchain path, refused arguments | §15.8 | [S-15]; the path is where `rustup` installs the stable toolchain |
| Coasting: pair window 60 ms, tick 8 ms, speed cap 800 mm/s, "alike" ratio 0.5 | §10.1 | chosen, reasons there; the ratio accepts unequal finger travel in a scroll |
| Coasting: anchors for 120 ms, at most 32; *apart* 1.2 mm and 70°; *one-sided* 3.7 mm and 1.8 mm; settled at 1.8 mm and 320 ms | §10.1 | chosen: libinput's 100 ms, 1.5 mm and about 80°, 4 mm and 1.5 mm, 1.5 mm and 300 ms [S-16], each with a margin on the safe side; 32 anchors are a report rate of 266 a second, twice any plausible one |
| Coasting: start limits 30 mm and 20 mm; moved beyond 1.6 mm; wake 320 ms | §10.1 | chosen: libinput's 35 mm, 25 mm, 1.3 mm, and 220 ms / 300 ms [S-16], each with a margin on the safe side |
| libinput's tap rule 180 ms and 1.3 mm; jitter margin 0.25 mm; thumb speed 20 mm/s; hold 0.5 mm | §8.5, §8.7 | [S-16] |
| Halt signal `SIGURG` = 23, `SIG_BLOCK` = 0, signal set of 128 bytes | §12.7 | [S-17] |
| Halt and catch: rest of 250 ms | §10.1 | chosen: above the 100, 150 and 200 ms of [S-18] |
| Catch: moved beyond 1.6 mm | §10.1 | the stage's measure for a touch that has moved; above libinput's 1.3 mm for a tap [S-16] |
| Key sender: started again after 2 s; two readers at most | §14.6 | chosen: back soon after `keyd` restarts; one reader, and one more while a sender is replaced |
| Fresh-touch guard 200 ms and 1.6 mm | §8.7 | chosen: libinput's tap values plus 20 ms and 0.3 mm |

## 18. Open questions

| # | Question | Until answered |
|---|---|---|
| OQ-1 | Which tracking speed does the user's Mac use? It is stored there as a number between 0 and 3 (the acceleration index). | `pointer.tracking = 0.6875` |
| OQ-2 | At what rate does macOS receive reports from this trackpad (it determines `pointer.rate_ratio` = 67 ÷ that rate), and does Apple's trackpad driver use the published curve set of [S-5] or a different, unpublished one? | `1.0` and the published set; tuned by feel in the live test |
| OQ-3 | A scroll carries on however the two fingers drift, but still not in the cases listed at the end of "Why these conditions" in §10.1: right after a tap; fingers 30 mm or more apart sideways, or 20 mm lengthways; one finger well ahead of the other at the start; one of the two fingers not moved 1.6 mm; another contact down, or the button pressed, since all fingers last lifted; and, in the first 0.44 s only, a pinch-like shift or a coast back over the starting place. Do any of these come up in ordinary use? | the limits of §10.1; watched for in the live test, where each refusal can be traced to its rule |
| OQ-4 | Is a click strength other than the trackpad's present one, or a silent click, wanted? That is part W: it writes to the trackpad, and its report layout has no primary source (§10.2). If wanted: does the trackpad keep the level across switching off and on? | part W is specified but not built |
| OQ-5 | While a second finger rests on the pad, the pointer is moved by libinput at its flat rate, not on Apple's curve (§8.5). Acceptable, or should the driver learn to tell a resting finger from a working one? That would bring gesture recognition back into it. | accepted |
| OQ-6 | Is Bluetooth use intended? Only the USB layout was observed. | Bluetooth ids are accepted, untested |
| OQ-7 | Display scale? One unit of pointer motion is one pixel only at scale 1; at another scale `pointer.dpi` or `pointer.scale` absorbs the difference. | scale 1 assumed |
| OQ-8 | To be confirmed in the live test, because they rest on reasoning, on reports or on one library version rather than on a documented guarantee: that the gesture plugin and the desktop facts of §2 apply to `mt2d surface` as reported; that libinput 1.33's flat-profile constant and movement limits (§8.3, §8.4) are those of the installed build; that libinput takes `mt2d surface` for an external touchpad and handles a 2 m surface; that the kernel accepts the supplied event times; that libinput's tap values are 180 ms and 1.3 mm in the installed build, and a short slow movement is not taken for a tap; that the libinput entry of §14.3 has taken effect for `mt2d surface` after the new login; that a scroll that coasts is seen by applications as one scroll, and that neither a pinch nor a drag ever coasts; the node selection of §12.2; that the compositor keeps §14.3 across restarts; that the unit's hardening options work in a user unit; that `keyd` leaves the virtual device alone. | — |
| OQ-9 | Licence and copyright line of the project. | answered: 0BSD, `LICENSE` |
| OQ-10 | To be confirmed in the live test of §14.5: that the script's call reaches the service manager and is allowed; how long the path from a switch of window to the stop takes; that the installed browsers and toolkit stop counting a movement after 100, 150 and 200 ms, as their sources say [S-18]. | the design of §12.7 and §14.5; should the path prove slow, the driver can wait for the signal together with the pad, and no longer look once per tick |
| OQ-11 | To be confirmed in the live test of §14.6, because they rest on the sources and manuals of [S-20] and nothing of it could be started while it was written: that the service manager's connection reaches a socket closed to all but root; that `keyd listen` keeps running on a connection whose other side cannot write; that the options of the two units leave `keyd listen` and the script working; that the driver's process list is at the path the sender's unit names; the delay; which applications turn a scroll with Shift held sideways. | §14.6 as written. Should the closed socket not be reachable: a drop-in gives it to the user (`SocketUser=`), at the price that every process of the user can then read the layer changes |
| OQ-12 | To be confirmed in the live test of the catch (§10.1), because it rests on the sources of [S-18] and [S-21]: that the content stands still at once in every application when one or two fingers land in a coast, and does not start again when the ghosts lift; that a tap which stops a scroll is no click and no right click, and a short flick straight after a landing none either, its reports carrying one time; that a second flick straight after the first feels as it did; that the pointer follows one finger that lands in a coast and moves on as promptly as before, and how much an application then still adds to the scroll. | §10.1 "Catch" as written. Should an application add too much in that one case: one finger that has moved waits for the ghosts' rest to end, and the pointer starts up to a quarter of a second late |

## 19. Sources

| Id | Source |
|---|---|
| S-1 | Installed kernel headers: `/usr/include/linux/input.h`, `/usr/include/linux/input-event-codes.h`, `/usr/include/linux/uinput.h`, `/usr/include/linux/hidraw.h` (part W only), `/usr/include/asm-generic/ioctl.h`, `/usr/include/asm-generic/errno-base.h`, `/usr/include/asm-generic/fcntl.h` (kernel 7.4 headers) |
| S-2 | Linux kernel source, `drivers/hid/hid-magicmouse.c` (mainline): axis ranges and sizes of the Magic Trackpad 2, slot count, properties, Y inversion, multitouch enabled only on the USB mouse-type interface; a contact is reported as present only while the trackpad flags it as touching; the order in which one contact's values are reported |
| S-3 | Linux kernel documentation, `Documentation/input/`: `multi-touch-protocol.rst`, `event-codes.rst` (`SYN_DROPPED`), `uinput.rst`; and `drivers/input/evdev.c` for the grab's lifetime and argument convention |
| S-4 | Apple open source, repository `apple-oss-distributions/IOHIDFamily`, revision `777ccd9698845aadf711e32d843c8c9b777431d9`: `IOHIDEventSystemPlugIns/IOHIDAccelerationAlgorithm.cpp` and `.hpp` (parametric curve, row interpolation, cursor scale 96/67), `IOHIDAcceleration.cpp` and `.hpp` (speed per report, reference rate 67, reference resolution 96), `IOHIDPointerScrollFilter.cpp` and `.h` (the reference rate is what the curve is created with; default pointer resolution) |
| S-5 | Same repository and revision: `IOHIDFamily/Info-IOHIDEventDriver.plist`, key `HIDAccelCurves` (the table of §9.1) |
| S-6 | Linux kernel source `drivers/input/misc/uinput.c` (slots initialised from the maximum of `ABS_MT_SLOT`; an event time supplied by the writer is used if it is greater than zero, not in the future and at most ten seconds old; a write of events has no "would block" return: it can be interrupted while it waits for the device's lock, and otherwise passes on every whole record of the buffer); systemd source `src/udev/udev-builtin-input_id.c` (what makes a device a touchpad for udev) |
| S-7 | Installed libinput device quirks: `/usr/share/libinput/50-system-apple.quirks`, sections for Magic Trackpad v2 (vendor `0x05AC` and `0x004C`, product `0x0265`): touch size range 20:10 and palm size 900, used in §7.3; `AttrTouchpadHysteresis=0`, which switches libinput's jitter filter off for the real trackpad (§8.5); the file also gives a thumb size and a palm pressure for this device, which this driver does not use |
| S-8 | libinput 1.33 documentation: "Scrolling" (two-finger scrolling, scroll sources and kinetic scrolling by the consumer, natural scrolling as a per-device option), "Gestures" (pinch with two or more fingers changing distance or angle, swipe with three or more fingers) |
| S-9 | libinput 1.33 documentation: "Palm detection" (pressure- and size-based, sticky; disable-while-typing and keyboard pairing; thumb detection), "Thumb detection", "Tap-to-click behaviour" (1/2/3 fingers = left/right/middle; implementation-defined timeout and distance), "Clickpad software button behavior" (clickfinger default on Apple touchpads) |
| S-10 | libinput 1.33 documentation: "Pointer acceleration" (flat profile: constant factor, 1:1; custom profile: a function supplied by the caller), "Absolute axes" (resolution required), "Touchpad jumping cursor bugs" (jumps are detected and discarded), "Timestamps" (`CLOCK_MONOTONIC`) |
| S-11 | Installed udev files: `/usr/lib/udev/rules.d/65-integration.rules`, `/usr/lib/udev/hwdb.d/70-touchpad.hwdb` and `/usr/lib/udev/rules.d/70-touchpad.rules` (built-in/external classification by bus, skipped for devices without a bus identity), `/usr/lib/udev/rules.d/73-seat-late.rules` (`uaccess` tag) |
| S-12 | Installed manual page `keyd(1)`: the wildcard id matches keyboards only |
| S-13 | Installed manual pages `sd_notify(3)` (datagram to `$NOTIFY_SOCKET`, `@` = abstract address, `READY=1`, `WATCHDOG=1`), `systemd.service(5)` (`Type=notify`, `WatchdogSec=`, `NotifyAccess=`, restart limits), `systemd.exec(5)` (hardening options) |
| S-14 | Installed KWin interface description `/usr/share/dbus-1/interfaces/org.kde.kwin.InputDevice.xml` (property names of §14.3) |
| S-15 | Rust documentation installed with the toolchain: Cargo reference, "Configuration" (files are read from the current directory, all parent directories and the Cargo home and merged; `build.rustc`, `build.rustc-wrapper`, `build.rustc-workspace-wrapper`, `target.<triple>.linker`, `target.<triple>.runner`, `[alias]`, `[env]`, `include`) and "Environment variables" (`RUSTC`, `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER`, `RUSTFLAGS`, `CARGO_BUILD_*`, `CARGO_HOME`); Rust reference, "Linkage" (static C runtime with `-C target-feature=+crt-static`, passed through `RUSTFLAGS`). Installed manual pages: `ld.so(8)` (a program needs the dynamic loader unless it was linked statically; `LD_PRELOAD`, `LD_LIBRARY_PATH`, `LD_AUDIT`), `bash(1)` (`BASH_ENV`; option `-p`), `env(1)` (option `-i`) |
| S-16 | libinput source, release 1.33.1 (`gitlab.freedesktop.org/libinput/libinput`, tag `1.33.1`), directory `src`: `filter-touchpad-flat.c` (flat profile on touchpads: constant 0.2968 × factor, factor = max(0.005, 1 + speed setting); the same factor for scrolling and gestures), `filter-private.h` (normalization to 1000 units per inch), `evdev-mt-touchpad.c` (device resolution used for that normalization; a touch's movement is discarded above 20 mm, or 7 mm more than the frame before, per 12 ms; size rule for the start and end of a touch and for palms; pressure axis disabled on pads whose pressure is a force reading; without a udev mark a touchpad is external on the Bluetooth bus and built-in otherwise; a new tracking id in a slot whose touch is still active is ignored, and a touch that ends and begins within one report is logged as a kernel fault; the jitter filter: margin a quarter of a millimetre, on from the start only for an axis with fuzz, otherwise switched on when one finger's x position alternates in three successive reports no more than 40 ms apart; a touch counts as fast above 20 mm/s), `evdev-mt-touchpad-tap.c` and `evdev-mt-touchpad.h` (tap timeout 180 ms; a touch more than 1.3 mm from where it began is no tap, and ends tapping for all touches until all that count for tapping have lifted; pointer motion is withheld while a tap is undecided; the touches of a report are handled in ascending slot order, and a touch dropped as a thumb when it landed does not count for tapping as long as it lasts), `evdev-mt-touchpad-gestures.c` and `libinput-private.h` (two fingers: a pinch is decided when both have moved at least 1.5 mm in directions that are neither the same nor neighbouring eighths of the circle, and can still replace a scroll during its first 300 ms; a hold ends after 0.5 mm; with the button of a click pad down, and during a drag begun by a tap, gestures give way to pointer motion; the two fingers are watched from the frame in which libinput takes up the pair — the one in which the second lands, or, after a resting first finger, which is held to rest after 40 ms, the first frame handled 100 ms later — and their positions in that frame are what all later movement is measured from; the 300 ms run from that frame too, and after them a scroll is not tested for a pinch again; one finger at 4 mm with the other below 1.5 mm makes the lower one a thumb, a test made only until libinput has first decided; a change in the number of fingers during a hold, a scroll, a pinch or a swipe takes effect after 100 ms, and not at all if the old number is back by then, while all fingers lifting ends the gesture at once; after such a change the two fingers are watched anew only when the next report arrives; a finger that is down when the button of a click pad is pressed is pinned, and left out of gestures until it has moved 1.5 mm), `evdev-mt-touchpad-thumb.c` (a touch that lands more than 35 mm beside or 25 mm above or below a fast one is a thumb; two touches closer than that are both fingers; the judgement is made when a touch lands), `evdev-mt-touchpad-tap.c` again (a press of the button ends tapping until all touches have lifted; a touch within 160 ms + 20 ms per tapping finger after a tap can become a drag; timed drag lock 300 ms), `quirks.c` (the attribute `AttrTouchpadHysteresis`), `libinput.c` (the quirk files are read once per libinput context). libinput 1.33 documentation, "Device quirks" (local entries in `/etc/libinput/local-overrides.quirks`; match keys `MatchName`, `MatchUdevType`; `AttrTouchpadHysteresis`) |
| S-17 | Installed manual pages `signal(7)` (`SIGURG` is 23 on x86-64 and its default action is to be ignored; a blocked signal stays pending; several of one standard signal count as one), `pthread_sigmask(3)`, `sigtimedwait(2)` (with a timeout of zero it returns at once, with `EAGAIN` when none is pending). Installed headers `/usr/include/bits/types/__sigset_t.h` (size of the set) and `/usr/include/asm-generic/signal-defs.h` (`SIG_BLOCK` = 0). Linux source, `kernel/signal.c` (a signal that would be ignored is discarded when it is sent, unless it is blocked) |
| S-18 | Sources of three consumers of finger scrolling, read on 2026-12-26 at the head of their main branches; installed builds may differ (OQ-10). Chromium, `ui/ozone/platform/wayland/host/wayland_event_source.cc` (speed of the continued scroll from the scroll frames of the 200 ms before the stop, the pause before the stop included). Firefox, `gfx/layers/apz/src/SimpleVelocityTracker.cpp` and the setting `apz.velocity_relevance_time_ms` = 100 (samples older than that at the end are not counted). GTK 4, `gtk/gtkeventcontrollerscroll.c` (speed from the scroll events of the 150 ms before the stop: the stop is entered into the history with no movement and its own time, and what is more than 150 ms older is dropped; none from a single entry) |
| S-19 | KWin source, release 6.8.4 (`invent.kde.org/plasma/kwin`, tag `v6.8.4`), directory `src/scripting`: `workspace_wrapper.h` (signals `windowActivated`, `currentDesktopChanged`, `cursorPosChanged`), `scripting.cpp` (`callDBus`: a call on the session bus that is not waited for; a script is looked up as `kwin/scripts/<id>/contents/code/main.js`, is switched on by `<id>Enabled` in group `Plugins`, and scripts are started anew when the configuration changes), `scripting.h` (`isScriptLoaded`). Qt 6 source, `qjsvalue.cpp` (a whole number of a script becomes a 32-bit integer). Installed manual pages `org.freedesktop.systemd1(5)` (`KillUnit(name, whom, signal)`; `main` is the unit's main process) and `systemctl(1)` (`kill`, `--kill-whom=`, `--signal=`). systemd source, `src/core/unit.c` (one log line for every signal sent on request) |
| S-20 | keyd source, release 2.6.0 (`github.com/rvaiya/keyd`, tag `v2.6.0`), directory `src`: `keyd.c` (`listen`: one request, then everything received is written to standard output at once; it ends when the daemon closes the connection or standard output reports an error), `daemon.c` (a listener is told the layout and the layers that are on when it joins, then `+name`, `-name` or `/name` at every change; one that does not take a line within 50 ms is dropped; 32 listeners at most; the other requests of the socket: bind, input, macro, reload), `ipc.c` (the socket: mode 0660, group `keyd`). Installed manual pages `keyd(1)` (`listen`; a command in a binding runs as the user `keyd` runs as), `systemd.exec(5)` (`StandardInput=file:` connects a stream socket and is opened by the service manager before the program is started; `StandardOutput=socket`; `DynamicUser=`; `SupplementaryGroups=`), `systemd.socket(5)` (`Accept=`, `SocketMode=`, `MaxConnections=`), `systemd.special(7)` (`app.slice`, where the services of a user are), `ptrace(2)` (who may trace whom; Yama), `bash(1)` (`-p`; `read`, `kill` and `[[` are parts of the shell). systemd source, `src/core/exec-invoke.c` (standard input is set up before the user is changed; a socket connected for reading has its writing side shut down). Linux source, `net/unix/af_unix.c` (a hang-up is reported only when both directions of a connection are shut). `/proc/sys/kernel/yama/ptrace_scope` and `/proc/sys/kernel/pid_max` (4194304: the usual limit on 64-bit) |
| S-21 | What happens when a scroll ends and a finger lands, read on 2026-12-26 — libinput at release 1.33.1, KWin at release 6.8.4, the others at the head of their main branches. libinput, `src/evdev-mt-touchpad.c` (a movement is tested for a jump only when the report before it is more than 0 and at most 30 ms older), `src/evdev-mt-touchpad-gestures.c` (a hold gesture begins 40 ms after one or two fingers have landed and stayed within 0.5 mm — with a timer of its own, also when tapping is on — and 180 ms after more; no scroll event for a movement of zero), `src/evdev.c` (a scroll ends with one scroll event of zero), `src/evdev-mt-touchpad-tap.c` (a touch released within 180 ms and 1.3 mm is a button press, whether a hold had begun or not; two such touches press the second button). KWin, `src/wayland/pointer.cpp` (a scroll event of zero is sent on as the end of the scroll, nothing is added), `src/input.cpp` (the beginning and the end of a hold are passed to the application). Chromium, `ui/ozone/platform/wayland/host/wayland_event_source.cc` (the end of a finger scroll always starts a continued scroll, with the speed of [S-18]; it is stopped by the beginning of a hold and by the next finger scroll event, and by nothing else in that file). Firefox, `widget/gtk/nsWindow.cpp` and `gfx/layers/apz/src/AsyncPanZoomController.cpp` (the end of the scroll starts the continued one; the beginning of a hold stops it, setting `apz.gtk.touchpad_hold.enabled` = true; so does the beginning of a new scroll). GTK 4, `gtk/gtkeventcontrollerscroll.c` and `gtk/gtkscrolledwindow.c` (the end of the scroll starts the continued one with the speed of [S-18]; the beginning of a hold with one or two fingers, and of a new scroll, stop it) |

## 20. Terms

| Term | Meaning |
|---|---|
| pad | the real trackpad |
| surface | the virtual touchpad's coordinate plane, 2000 mm square |
| contact | anything the pad reports in a slot |
| touch, shown | a contact that passes the size rule of §7.3 and is passed on |
| held | a shown contact whose surface position is kept unchanged for a frame (§7.4) |
| free | shown and not held |
| lone finger | the only free contact; the one whose travel the mirror stretches or shrinks |
| life | the number that tells one touch on the surface from the next in the same slot (§7.3) |
| fresh | a touch so new, and so close to where it landed, that libinput may still take it for a tap; its travel is not altered (§8.7) |
| clicked | the state of the mirror from a press of the button until all contacts are gone; nothing is fresh in it (§8.7) |
| reset | forced clearing of the output, as opposed to a lift-off (§8.6) |
| centred position, offset, shared offset | §8.1 |
| frame | the pad's state at one `SYN_REPORT`; a surface frame is its counterpart on the surface (§6) |
| link | the state of being attached to a pad: open node, grab, the slots as the pad last reported them |
| fault | a latched, unrecoverable output error |
| sealed context | the fixed, minimal environment in which `sealed.sh` starts Cargo (§15.8) |
| pair, anchor, apart, one-sided, settled, alike, spoiled, a scroll, episode, moved, wake, tainted, ghost, following, deadline, coast, coast stage | §10.1 |
| device time, reaches the device | what libinput sees of a written frame: the time its events carry, and whether it has any (§6) |
| halt, halt signal | the end of a following or a coast asked for from outside (§10.1 "Halt"); the signal that asks for it, `SIGURG` (§12.7) |
| key sender, reader, layer | §14.6: the optional part that sends the halt signal when a modifier key goes down or up; its instance of `keyd listen`; `keyd`'s word for a set of key meanings that a key switches on — every modifier is one |
| catch, held back, moved | §10.1 "Catch": a touch that lands in a coast stops it; such a touch is not written until it has moved, more than 1.6 mm from where the stage first saw it, or presses |
