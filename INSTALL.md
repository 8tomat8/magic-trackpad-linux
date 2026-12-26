# Installing mt2d

`mt2d` is the name of the driver. Section numbers below (§n) refer to [SPEC.md](SPEC.md).

## Building and checking

Every build, lint and test command goes through `./sealed.sh` (SPEC §15.8, SR-16): it refuses root, checks the toolchain and that no outside Cargo configuration exists, and starts Cargo in an empty environment. Run every command below from the project directory.

```
./sealed.sh check
./sealed.sh cargo build --offline --locked --release
./sealed.sh cargo test --offline --locked
./sealed.sh cargo clippy --offline --locked --all-targets -- -D warnings
./audit.sh
readelf -l target/release/mt2d | grep -c INTERP
readelf -d target/release/mt2d | grep -c NEEDED
```

`./sealed.sh check` and `./audit.sh` must exit 0, and the two `readelf` lines must print `0`: the release binary is static, without a program interpreter and without a needed library (SR-17). Building and testing install nothing, start nothing and open nothing under `/dev`.

The release binary is `target/release/mt2d`. Once installed (see "Going live") it is always started by its absolute path, `~/.local/bin/mt2d`, never by a bare name looked up through `PATH`.

## Files in `dist/`

| File | Purpose |
|---|---|
| `dist/60-mt2d.rules` | udev rule: gives the user at the seat access to the trackpad's event nodes (USB vendor `05ac` and Bluetooth vendor `004c`, product `0265`) through the `uaccess` tag. Its name sorts before `73-seat-late.rules`, which applies the tag. No `hidraw` and no `uinput` rule. |
| `dist/mt2d.service` | systemd user unit: starts `~/.local/bin/mt2d run` (the unit writes the home directory as `%h`) with the desktop session, watchdog 5 s, restart on failure, at most three starts in 30 s. |
| `dist/mt2d-halt/` | KWin script (`metadata.json`, `contents/code/main.js`): when another window or desktop comes up, it has the service manager send the driver the one signal that ends a carried-on scroll. Five lines of code; it reads nothing. |
| `dist/mt2d-keys` | Optional, needs `keyd`, installed by root: the key sender, a three-line `bash -p` script that sends the driver the same signal at every line `keyd` reports for a modifier or other layer key going down or up. |
| `dist/mt2d-layers.socket` | Optional, needs `keyd`, installed by root: the system socket the key sender reads from, closed to everybody but root. |
| `dist/mt2d-layers@.service` | Optional, needs `keyd`, installed by root: one `keyd listen` per connection to that socket, under a user id made for it alone; of these units the only one that holds group `keyd` (another unit of the machine may give a process of yours that group). |
| `dist/mt2d-keys@.service` | Optional, needs `keyd`, installed by root: runs the key sender as you (instance = your user number), with no capability and no access to your home. |

## Compositor settings (once, after the first run)

The driver presents a virtual touchpad named `mt2d surface`. The compositor keeps its settings per device name, and a new device inherits none of them. In System Settings → Touchpad → `mt2d surface` (SPEC §14.3):

- **Needed by the driver:** acceleration profile **Flat**; pointer speed in the middle. If the speed is set elsewhere, set `pointer.flat_factor` in the settings file to 1 + that value (§8.4).
- **Your own choices, as for any touchpad:**
  - scroll direction — natural scrolling has to be switched on again for this device;
  - tap-to-click and its variants — with tap-to-click **off**, set `fresh.guard_ms = 0` (see below);
  - right click by pressing with two fingers — for a pad that is not Apple's, libinput's default is areas along the bottom edge, which mean nothing on the virtual surface;
  - scroll speed — applied after libinput and before the applications' own factors (Chrome, Ghostty); with them it is where scrolling is made slower.
- **Drag lock**, if you use tap-and-drag: leave it off (libinput's default) or use it with its time limit. Without a time limit a drag can be picked up by a touch any time later, which the driver cannot know of and could carry on as if it were a scroll.

These are the properties `pointerAccelerationProfileFlat`, `pointerAcceleration`, `naturalScroll`, `tapToClick`, `clickMethodClickfinger` and `scrollFactor` of the compositor's per-device D-Bus interface. The real trackpad's own settings need no change (while the driver runs it delivers nothing), and the gesture plugin needs no change if it acts on every touchpad.

## libinput entry (recommended)

libinput can switch on a jitter filter by itself for a device it has no entry for; on the virtual surface that filter would swallow up to 0.82 mm of slow real travel (§8.5). This entry switches it off for `mt2d surface`, as libinput's own entry does for the real trackpad. It goes into `/etc/libinput/local-overrides.quirks` (the file may not exist yet; writing it needs root):

```
[mt2d surface]
MatchUdevType=touchpad
MatchName=mt2d surface
AttrTouchpadHysteresis=0
```

```
sudo install -d -m 0755 /etc/libinput
sudo tee -a /etc/libinput/local-overrides.quirks
```

(paste the four lines into the second command, then Ctrl-D).

libinput reads this file once, when the compositor first sets up its input devices; a running compositor does not read it again, and a new virtual device does not make it. **The entry takes effect only after logging out and in.** To tell that it has taken effect, compare

```
ps -o lstart= -C kwin_wayland
stat -c %y /etc/libinput/local-overrides.quirks
```

The compositor must have been started later than the file was last changed. If the `libinput` tool is installed, `libinput quirks list /dev/input/eventN` for the surface's node prints `AttrTouchpadHysteresis=0`: the entry matches, not yet proof that the compositor has read it.

## Settings

The settings file is `~/.config/mt2d/mt2d.conf` (`$XDG_CONFIG_HOME/mt2d/mt2d.conf` if that variable is set). A missing file means defaults. A complete file with every setting, its range and its default is printed by

```
~/.local/bin/mt2d template
```

The running driver rereads the file within half a second of a change; errors produce a warning and never stop it. `~/.local/bin/mt2d table` prints the pointer curve for the current settings.

### `fresh.guard_ms`

For the first `fresh.guard_ms` (default 200 ms) of a new touch — less if it moves `fresh.guard_mm` (default 1.6 mm) from where it landed, or the button is pressed — the driver passes its travel on unaltered, so that libinput decides tap or movement exactly as it would for the real trackpad (§8.7). The cost: during that short phase a lone finger moves the pointer at the flat rate, not on Apple's curve — for 1.6 mm of slow travel about 19 pixels where the curve gives 6, and a fast finger up to one report more (3.2 mm at 400 mm/s). With tap-to-click on it is mostly hidden: libinput withholds that motion while weighing a tap.

- Tap-to-click **on**: keep the default.
- Tap-to-click **off**: set `fresh.guard_ms = 0`. There is then no tap decision to protect, and the curve applies from the first report.

Lowering it with tap-to-click on lets short slow movements end as taps (clicks) where the real trackpad would report a movement.

## Scrolling after lift-off

When two fingers lift while scrolling, the driver keeps their two touches on the virtual surface and moves them on, ever more slowly (time constant `coast.time_constant_ms`, 500 ms), until they are at rest; then it lifts them. libinput sees an ordinary scroll that fades out, in every application (§10.1). Once the compositor script is switched on, a carried-on scroll also ends when another window or desktop comes up; see "Ending a carried-on scroll when the window changes".

**It carries on** when all of this holds:

- `coast.use = on` (the default);
- it was a two-finger scroll: both fingers moving the same way, each having gone more than 1.6 mm;
- still moving at lift-off: the last motion at most `coast.pause_ms` (60 ms) before it, at least `coast.launch_speed` (40 mm/s) fast; anything else is a deliberate stop;
- one finger may lift up to `coast.pause_ms` after the other; the scroll is bridged until both are up.

A coast stops once its speed falls below `coast.end_speed` (3 mm/s), and the touches are lifted `coast.rest_ms` (120 ms) later. When a finger lands while it carries on, the scroll stops at once and stays stopped, and a tap that only stops it is no click. The finger is passed on as soon as it moves or presses, so the pointer, and a second flick straight after the first, work as before; fingers that rest keep the content still.

**It does not carry on** (on purpose: a scroll that fails to carry on is a small loss; a pinch, a drag or the pointer carried on by mistake is not):

- the pointer, pinch, and three- and four-finger gestures never coast;
- a scroll that begins within about 320 ms of a tap (or of a touch that could have been one, or a drag);
- a scroll in which one of the two fingers has not moved 1.6 mm;
- a scroll while any other contact has been down since all fingers last lifted — a third finger, a finger lifted and put back, a contact the trackpad renewed — or after a press of the button; in both cases until all fingers have lifted once;
- two fingers that land 30 mm or more apart sideways, or 20 mm or more apart up and down;
- one finger that has gone 3.7 mm before the other has gone 1.8 mm;
- in about the first 0.44 s of a scroll, fingers that have come to point apart as seen from where they began; a coast, or the wait for the second finger to lift, is cut short where it would lead back past that place once the fingers have shifted against each other.

## Ending a carried-on scroll when the window changes

A carried-on scroll goes to the window under the pointer. When another window or desktop comes up under a pointer that has not moved, the rest of the coast would scroll that one. The KWin script in `dist/mt2d-halt/` prevents this: whenever a window becomes the active one or the desktop changes, it asks the user's service manager to send the driver one signal, `SIGURG` (23). The script reads nothing — no window, no setting, no file. On that signal the driver ends what is on its way: a coast's two touches stop where they are and lift a quarter of a second later; a scroll still waiting for its second finger to lift ends at once. With nothing carrying on, the signal does nothing, and it never cuts short a scroll your fingers are making. Sending it by hand does the same (§12.7, §14.5):

```
systemctl --user kill --kill-whom=main --signal=SIGURG mt2d.service
```

The signal is all the driver needs. On another desktop, any program that learns of a window change can end the coast by running that one command; the KWin script is only how it is done on KDE Plasma.

What it does and does not achieve:

- **Every activation counts.** The coast ends whenever a window becomes active or the desktop changes — also when the new window is not under the pointer, and when a window takes the focus by itself.
- **Not at once.** The signal goes from the compositor over the session bus to the service manager and on to the driver, which looks for it once per tick. One or two more frames of the coast are expected (how long the path takes is still to be measured, OQ-10), and they scroll whatever is under the pointer at that moment, which can be the new window. Two frames are 16 ms: 2 mm of finger travel at 125 mm/s, 13 mm at the fastest coast, 800 mm/s.
- **What an application adds.** Carrying a scroll on after it ends is the application's doing; KWin is taken to add nothing of its own (to be confirmed live). The quarter second for which the touches are held still is longer than the 100, 150 and 200 ms after which Firefox, GTK 4 and Chromium stop counting the last movement, so none of them adds anything.
- **While the second finger is awaited**, a halt ends the wait as its time limit does: the touch kept for the lifted finger lifts while moving, as a finger does that lifts while the other stays down.
- **A pointer moved by a mouse** onto another window does not end a coast — unless the desktop gives the focus to the window under the pointer, which makes it an activation like any other. Watching the pointer would run script code in the compositor at every pointer movement, at all times, for a mouse moved within the second or two of a coast; it is left out.
- **The journal.** The service manager writes one line for every signal it sends, so one for every activation. The driver's own lines without them:

  ```
  journalctl --user -t mt2d
  ```

A switch made with a shortcut that holds a modifier key — Meta+Ctrl+digit, say — is not covered by the script: the coast runs on from the press of Ctrl to the switch, and a scroll with Ctrl held is a zoom; see "Ending a carried-on scroll when a modifier key goes down".

## Ending a carried-on scroll when a modifier key goes down (optional, needs `keyd`)

A coast is the tail of a scroll made with the modifier keys as they were. When one of them goes down or up, applications make something else of the same scroll: with Ctrl held it is a zoom. After a switch made with Meta+Ctrl+digit, say, the window that comes up is zoomed. The compositor script cannot see keys. `keyd`, a key remapper, reports every change of its layers to whoever listens, and its modifier keys are layers: `keyd listen` prints lines such as `+control`, `-control`, `+shift`, `+meta`, your own layers, and `/name` for a layout. The key sender reads those lines and, at each change, sends the driver the same signal as the compositor script. The driver itself is unchanged and runs without it; on a machine without `keyd` it is not installed. The compositor script stays, for the changes of window that no key announces (§14.6).

**The rule.** Every line that begins with `+` or `-` halts.

- Shift is included, although a Mac does not stop a scroll for it: a scroll with Shift held is commonly a sideways scroll, so its meaning changes too; a list of layers to leave out would have to know the names of your own layers; and all that is lost is a coast that happens to be on its way when Shift goes down or up.
- A key going up counts as one going down: a zoom made with Ctrl held, still coasting when Ctrl is let go, would otherwise turn into a scroll.
- A key that is no layer — a letter, a digit — halts nothing.

**What it can see and what it cannot.** It can see *that* and *when* a modifier or other layer key goes down or up — on every keyboard `keyd` handles and at every moment, a password prompt included. It cannot see which other key is pressed, any text, `keyd`'s socket, or your files.

**Who holds what.**

- `keyd`'s own socket is as good as root: over it keys can be rebound, and a binding may run a command as `keyd`'s user. Of these units only the reader — `keyd listen`, started by the system's service manager under a user id made for it and gone with it — holds group `keyd`, and it runs no code of this project.
- What is said here of group `keyd` is said of these units only: another unit of the machine may give a process of yours that group, with the key sender or without it.
- You are not put into group `keyd`. A single unit running reader and script together as you would be two files smaller, but then a process of yours would hold that group, and your other processes could reach it wherever one process may trace another.
- The sender runs as you, because a signal can only be sent to a process of the same user. It has the reading end of one connection, no capability, no socket of its own, no access to the home directories, and can write nothing but a temporary directory of its own. At a layer change it reads the one process number in `mt2d.service`'s process list and signals it with the shell's own `kill`; it starts no program. Between the reading and the signal that process can end and its number pass to another process of yours; that one then gets the signal, which does no harm, because a process ignores `SIGURG` unless it has asked for it.
- Everything installed is owned by root and read from root's directories; nothing is read from your home and no environment is passed in.
- Another process of yours could read along by tracing the sender where the kernel allows it (`kernel.yama.ptrace_scope` 0) and would learn only those moments. It could also stop the sender, which ends the halting and nothing else.

**Cost and delay.** Per press and per release of a layer key: one line through two small processes that are already running, some thirty system calls, no new process; the driver is not woken — the signal waits for its next look. In a game in which Ctrl and Shift go down and up all the time, that is the whole cost. From the press to the waiting signal well under a millisecond is expected, then at most one tick, 8 ms, until the touches stop. `keyd` passes the key on at the same moment, so under normal load no frame of a coast is expected to meet the modifier still, and one at most. That is what is expected, not a bound: a machine under load can delay every one of these steps. None of this is measured yet (OQ-11).

**How it copes.** The driver not running: nothing is sent. The driver restarted: the new process is found at the next line. `keyd` restarted or not running: the sender ends and is started again 2 s later. It needs no login. The driver started by hand in a terminal is not halted.

**What it does not do.**

- It halts at layer keys only. A switch of window made without one is the compositor script's business.
- Every layer change halts, also one that has nothing to do with scrolling: a capital letter typed while a scroll carries on ends it.
- It sees the keyboards `keyd` handles. A key that reaches the desktop some other way — a keyboard `keyd` is told to leave alone, keys made by another program — is not seen.
- The halt is the same halt: the two touches stay down for a quarter of a second, here with the modifier held, and then lift. What an application makes of that end is as described for the compositor script.
- For about 2 s after `keyd` has been restarted nothing halts.
- When the sender connects, `keyd` first tells it the layers that are on at that moment; if one is, that is one halt for nothing.

## Going live

In order (§14.4):

1. Run the checks of "Building and checking" on the release binary; `./audit.sh` must pass, including A10.
2. Copy exactly that file and compare the two:

   ```
   install -D -m 0755 target/release/mt2d ~/.local/bin/mt2d
   sha256sum target/release/mt2d ~/.local/bin/mt2d
   ```

3. Install the udev rule and the libinput entry (above) as root and reload udev:

   ```
   sudo install -m 0644 dist/60-mt2d.rules /etc/udev/rules.d/60-mt2d.rules
   sudo udevadm control --reload
   sudo udevadm trigger --subsystem-match=input --action=change
   ```

   The driver also needs `/dev/uinput`. The KDE Connect and `steam-devices` packages already give your user access to it. If you have neither, put this line into `/etc/udev/rules.d/60-uinput.rules` as root and restart; every program of yours can then create virtual input devices:

   ```
   KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"
   ```

4. Log out and in, so that the compositor reads the libinput entry. This ends every running program. Check that the entry has taken effect (above).
5. Pre-flight:

   ```
   ~/.local/bin/mt2d check
   ```

6. First run in a terminal; it ends by itself after two minutes, Ctrl-C ends it at once:

   ```
   timeout 120 ~/.local/bin/mt2d run
   ```

7. Apply the rest of "Compositor settings" for `mt2d surface`.
8. Try every interaction: one-finger pointer, tap, click, drag, two-finger scroll in all four directions and its carrying on, pinch, three- and four-finger gestures, a resting thumb (§1, §8.5).
9. Tune `~/.config/mt2d/mt2d.conf`; changes apply within half a second.
10. Install and enable the unit:

    ```
    install -D -m 0644 dist/mt2d.service ~/.config/systemd/user/mt2d.service
    systemctl --user daemon-reload
    systemctl --user enable --now mt2d.service
    ```

11. Switch on the halt script ("Ending a carried-on scroll when the window changes"). First, with nothing scrolling, send the signal by hand; the two answers are the same — the same `MainPID` and `NRestarts`, `ActiveState=active`:

    ```
    systemctl --user show -p MainPID -p NRestarts -p ActiveState mt2d.service
    systemctl --user kill --kill-whom=main --signal=SIGURG mt2d.service
    systemctl --user show -p MainPID -p NRestarts -p ActiveState mt2d.service
    ```

    Then copy the two files, switch the script on, tell KWin to reconfigure and ask whether the script runs; the last line prints `true`. System Settings → Window Management → KWin Scripts does the same as the third and fourth line.

    ```
    install -D -m 0644 dist/mt2d-halt/metadata.json ~/.local/share/kwin/scripts/mt2d-halt/metadata.json
    install -D -m 0644 dist/mt2d-halt/contents/code/main.js ~/.local/share/kwin/scripts/mt2d-halt/contents/code/main.js
    kwriteconfig6 --file kwinrc --group Plugins --key mt2d-haltEnabled true
    qdbus6 org.kde.KWin /KWin reconfigure
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.isScriptLoaded mt2d-halt
    ```

    Then try it: scroll, lift and switch to another window by keyboard — the window that comes up does not scroll on; the same with a switch of desktop; open a window while two fingers are scrolling — the scroll is not cut short.

12. Optional, if `keyd` is installed: the key sender ("Ending a carried-on scroll when a modifier key goes down"). This step needs root. Install the four files, reload the service manager, enable and start the socket and your sender:

    ```
    sudo install -D -m 0755 dist/mt2d-keys /usr/local/lib/mt2d/mt2d-keys
    sudo install -m 0644 dist/mt2d-layers.socket dist/mt2d-layers@.service dist/mt2d-keys@.service /etc/systemd/system/
    sudo systemctl daemon-reload
    sudo systemctl enable --now mt2d-layers.socket "mt2d-keys@$(id -u).service"
    ```

    Then check, with the driver running as its unit:

    ```
    systemctl is-active mt2d-layers.socket "mt2d-keys@$(id -u).service"
    stat -c '%U %a' /run/mt2d-layers.sock
    systemctl list-units --no-legend 'mt2d-layers@*'
    id -nG | tr ' ' '\n' | grep -cx keyd
    cat "/sys/fs/cgroup/user.slice/user-$(id -u).slice/user@$(id -u).service/app.slice/mt2d.service/cgroup.procs"
    systemctl --user show -p MainPID --value mt2d.service
    ```

    The first prints `active` twice; the second `root 600`; the third one unit, running; the fourth `0` (you are not in group `keyd`); the last two the same number, the driver's main process.

    Then try it: scroll, lift, and press Ctrl while the scroll carries on — it stops and nothing zooms; switch with Meta+Ctrl+digit while it carries on — the window that comes up neither scrolls nor zooms; scroll with Ctrl held from the start — it zooms as before.

The unit restarts the driver on failure; after three failures within 30 s it stays down and the desktop's own handling of the trackpad is back in charge. When the driver ends, the kernel releases the trackpad.

## Undo

```
sudo systemctl disable --now "mt2d-keys@$(id -u).service" mt2d-layers.socket
sudo systemctl stop 'mt2d-layers@*.service'
sudo rm -f /run/mt2d-layers.sock
sudo rm /etc/systemd/system/mt2d-layers.socket /etc/systemd/system/mt2d-layers@.service /etc/systemd/system/mt2d-keys@.service
sudo rm -r /usr/local/lib/mt2d
sudo systemctl daemon-reload
kwriteconfig6 --file kwinrc --group Plugins --key mt2d-haltEnabled false
qdbus6 org.kde.KWin /KWin reconfigure
rm -r ~/.local/share/kwin/scripts/mt2d-halt
systemctl --user disable --now mt2d.service
rm ~/.config/systemd/user/mt2d.service
systemctl --user daemon-reload
rm ~/.local/bin/mt2d
sudo rm /etc/udev/rules.d/60-mt2d.rules
sudo udevadm control --reload
sudo udevadm trigger --subsystem-match=input --action=change
rm -r ~/.config/mt2d
```

Then remove the four-line `[mt2d surface]` entry from `/etc/libinput/local-overrides.quirks` (as root; delete the file if nothing else is in it), and remove the compositor's two per-device entries for `mt2d surface` (System Settings stores them per device name). The libinput change takes effect at the next login.
