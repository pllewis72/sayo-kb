# Sayo Pad: a desktop app for the SayoDevice 2x3 macropad

A window-based alternative to [`sayo.py`](../README.md) for macOS and Linux, written in Rust
with [egui](https://github.com/emilk/egui). It speaks the same protocol, follows the same
safety rules, and reads and writes the same backup files.

> **Status (2026-12-30).** On macOS it has been tested against the real pad, read-only
> (connecting and reading everything). Writing has been tested only against a built-in
> simulated pad. The Linux version compiles but hasn't been run yet.

## Build and run

You need Rust ([rustup.rs](https://rustup.rs), or `brew install rustup` on macOS).

```sh
cd gui
cargo run --release              # build and open the app
cargo run --release -- --demo    # try it with a simulated pad, nothing touches hardware
```

The finished program is `target/release/sayo-gui`; you can copy it anywhere.

### Install it permanently
- **As a Mac app** (Finder, Spotlight, Launchpad, Dock): run `./make-app.sh`. It builds
  `Sayo Pad.app` into `~/Applications` (or pass another folder, e.g. `./make-app.sh /Applications`).
  Run it again after changing the code. The first time the app connects, allow
  **Input Monitoring** for *Sayo Pad* when macOS asks (System Settings → Privacy & Security).
  The app is signed ad hoc with a fixed identifier, so macOS should keep that permission
  across rebuilds. If it ever stops connecting after an update, switch the permission off and
  on again.
- **As a terminal command** (macOS or Linux): `cargo install --path gui` from the repository
  folder installs `sayo-gui` into `~/.cargo/bin`. Add `--force` to update it after code changes.

The icon is drawn by `assets/make-icon.py` (standard-library Python), which writes
`assets/icon.png`.

### macOS
The first time it connects, macOS may refuse access to the pad. Its config interface also
contains a keyboard, so the app (or the terminal you start it from) needs **Input
Monitoring** permission: System Settings → Privacy & Security → Input Monitoring. Turn it on,
then quit and reopen the app or terminal.

### Linux
- Install the same udev rule as `sayo.py`, then unplug the pad, plug it back in and **wait
  about 40 seconds**:
  ```sh
  echo 'SUBSYSTEMS=="usb", ATTRS{idVendor}=="8089", MODE="0660", TAG+="uaccess"' \
    | sudo tee /etc/udev/rules.d/70-sayodevice.rules
  sudo udevadm control --reload && sudo udevadm trigger
  ```
- The *Back up* and *Restore* file dialogs use the desktop's file chooser portal
  (`xdg-desktop-portal`, standard on GNOME and KDE).
- If the build fails because of missing system libraries, install your distribution's
  development packages for X11/Wayland, xkbcommon and OpenGL (see eframe's documentation).

## Using it

- **Keys & lights**: the six keys are laid out like the pad. Each button shows what the key
  does and has the key's light colour. Click a key, choose what it should do (a key or
  shortcut, typing text, switching layer, running a script, or raw bytes), set its light, and
  press **Apply**. The layer buttons switch between the 5 layers.
- **Text slots**: edit, write or clear the 16 stored texts, and see which keys use each one.
- **Scripts**: the 8 script slots, shown as readable statements. Edit and **Write to slot**.
  The statement reference is at the bottom of the tab.
- **Save to flash** (top right): changes go into the pad's memory straight away, but are lost
  when it's unplugged until you save. The button turns orange when there's something to save,
  and the app asks before quitting with unsaved changes.
- **More ▾**: back up to a file, restore from a file, reload, reconnect, and **reset to
  factory settings**.

Every write is checked by reading it back, and errors appear in the log at the bottom.

## Command-line options

| Option | Does |
|---|---|
| `--demo` | use a simulated pad |
| `--probe` | print what's on the pad and exit (read-only, no window) |
| `--debug` | print every USB frame to the terminal |
| `--screenshot FILE` | render the window to a PNG and exit |
| `--tab keys\|text\|scripts`, `--key N` | start on a tab / with a key selected |

## Safety

The app can't send the dangerous commands (device lock/unlock `0x05`/`0x06`,
reboot/bootloader `0x0e`, unknown `0x18`, or report id `0x02` frames). They aren't
representable in its protocol code (`src/protocol.rs`), so there is no way to trigger them
from the interface.

## Code layout

| File | Purpose |
|---|---|
| `src/protocol.rs` | frame format, checksum, the allowed commands |
| `src/transport.rs` | USB: hidapi on macOS; hidraw or usbfs on Linux (no C libraries) |
| `src/device.rs` | read/write records, slots, scripts, save (port of `sayo.py`'s `Sayo`) |
| `src/model.rs` | decoding key and light records, factory defaults |
| `src/keys.rs` | key names and modifiers |
| `src/script.rs` | script assembler (matches `sayo.py`) and disassembler |
| `src/backup.rs` | backup files (same JSON as `sayo.py`) |
| `src/worker.rs` | background thread that owns the device |
| `src/sim.rs` | simulated pad for `--demo` and the tests |
| `src/app.rs` | the interface |

`cargo test` runs 13 tests. They check the frames, checksums and assembler output against
`sayo.py`, check that `sayo-factory.json` parses, and run edit, readback, factory-reset and
restore cycles against the simulated pad.
