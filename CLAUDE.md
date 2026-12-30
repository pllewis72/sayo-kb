# SayoDevice 2x3 RGB programmer — project context

Goal: tools for Linux and macOS that **fully replace Sayo's official web configurator**
(sayodevice.com) for the user's macropad: the command-line `sayo.py` and the desktop app
*Sayo Pad* (`gui/`). The user does not want to use the official configurator at all, including
for capturing samples. Work started on Linux on 2026-12-30 and continued on a MacBook.

## Repository
- **Public** GitHub repo (`origin`, branch `main`). The user commits as themselves. Their name and
  Gmail on commits are fine.
- **Don't commit personal data.** On 2026-12-30 the history was rewritten and force-pushed to
  remove the device's USB serial number and a personal folder path. Keep both out: use
  `/path/to/...` in examples, and never paste the serial or macOS `DevSrvsID:` numbers into
  tracked files. Scan staged files before committing.
- `.gitignore`: `backup*.json` (device backups contain a hardware ID), `.DS_Store`,
  `__pycache__`, `c`, and `gui/target/`. `sayo-factory.json` is tracked (the user committed it).
- A clone on the Linux machine still has the pre-rewrite history: reset it with
  `git fetch && git reset --hard origin/main`, and never push from it before doing that.
- The user wants changes merged to `main`. Ask before committing or pushing.

## Files
- `sayo.py`: the CLI, a single file. Linux: standard library only. macOS/Windows: needs `hidapi`.
- `README.md`: user guide for `sayo.py`. `gui/README.md`: user guide for the app.
- `sayo-factory.json`: factory settings for this pad (keys, lights, all text and script slots
  empty), rebuilt from a Mac backup. `restore sayo-factory.json` resets the pad. It doesn't
  cover 0x12 colour tables, 0x03 options, 0x17 strings or 0x19 names (never written by us).
- `backup-2026-12-30-mac.json` (local, ignored): the pad just before the factory reset.
- `sayo-backup-original.json`: the original factory key/light backup, still on the Linux
  machine (not on the Mac).
- `sayo_secure.py` (2026-12-30): encrypted text slots, standard library only. It imports
  sayo.py for all device I/O. The key is 32 random bytes, base64-encoded in `~/.sayo_key`
  (`SAYO_KEY_FILE` overrides it; created 0600; refuses group/other-readable files; `keygen`
  never overwrites, and `--force` moves the old key to `.bak-<time>`). Crypto: sub-keys via
  HMAC-SHA256(key, label); keystream HMAC-SHA256(enc_key, nonce‖ctr32); tag
  HMAC-SHA256(mac_key, header‖nonce‖ct)[:16], encrypt-then-MAC, 16-byte random nonce.
  Record = `SY` | 1 | total_len | nonce | ct | tag, base64-encoded in 32-char pieces over
  consecutive text slots (36 B overhead: ≤12 chars → 2 slots, ≤36 → 3, max 219). Commands:
  keygen, list [--reveal], show, copy, set [text: prompts if omitted] [--force], clear.
  Tested against a simulated pad, plus a read-only `list` on the real pad. No key exists
  yet, and nothing encrypted has been written to the real pad. The pad can't decrypt, so a
  mode-8 key on these slots types base64 (`set` warns about this). The user chose this design.
- `gui/`: the Sayo Pad app (see below).
- `tools/wasmdis.py`, `tools/trace.py`: a minimal WASM decoder used to reverse-engineer the
  vendor's protocol library (see "How the protocol was found").

## Device
- USB `8089:000c`, "SayoDevice 2x3 RGB", model code 0x0006, firmware 0x007a.
- Interface 0 is the boot keyboard. Interface 1 is vendor HID config (EP 0x03 OUT,
  EP 0x82 IN, 64-byte reports).
- 6 keys. Index 0-2 is the top row, left to right; 3-5 is the bottom row. 5 Fn layers (0-4).
- Factory bindings: keys 0-5 type `1`-`6` on layers 0 and 1. Lights grey #404040, on only
  while pressed (trigger=1).
- Commands the device lists as supported (from info cmd 0x00):
  `01 02 03 0d 0e 10 11 12 16 17 18 19 1a 1e 1f`.

## Platform notes
- **Linux:** the kernel's usbhid probe of interface 1 times out (`-110`, about 36 s after
  plugging in), so it gets no hidraw node. Both tools claim the interface through usbfs
  ioctls on `/dev/bus/usb/BBB/DDD`. This needs the udev rule
  `SUBSYSTEMS=="usb", ATTRS{idVendor}=="8089", MODE="0660", TAG+="uaccess"`
  in `/etc/udev/rules.d/70-sayodevice.rules`. Wait about 40 s after replugging.
- **macOS works on real hardware** (hidapi). Interface 1 is one composite HID device with
  collections 0xFF00/1, 0xFF11/2 (config), keyboard 1/6, mouse 1/2, 1/1 and consumer 0x0C/1.
  Pick usage page 0xFF11, falling back to interface 1 or any page ≥0xFF00. Some backends strip
  the report id from replies, so re-add it.
  - Open **non-exclusively**: `sayo.py` calls `hid_darwin_set_open_exclusive(0)` via ctypes;
    the app uses hidapi's `macos-shared-device` feature.
  - Because of the keyboard collection, opening fails with `0xE00002E2 not permitted` until
    the app doing the opening has **Input Monitoring** permission. From a terminal, that's the
    terminal (iTerm has it). `Sayo Pad.app` needs its own.
  - Python: hidapi 0.16.0 is in the venv `~/workspace/venv/sayo` (Homebrew python3 has no `hid`).
- `listen` (runs shell commands on key combos) is Linux-only (evdev + EVIOCGRAB). On macOS,
  use `export-hammerspoon map.json` instead.

## Protocol (v2, Report ID 0x21, 64-byte frames)
```
[0]   0x21 report id
[1]   0x12 echo (replies: 0x12; unsolicited frames use 0x00)
[2:4] checksum u16 LE = sum of all 32 LE u16 words of the frame, with this field set to 0
[4:6] u16 LE: low 10 bits = payload_len + 4, high 6 bits = status
[6]   command   [7] index   [8:] payload
```
- Read a record by sending an empty payload. Write by sending the full record; the device
  acks, and `sayo.py` always reads back to verify.
- Status: **0x10 with no payload = index doesn't exist** (used to count slots). Valid replies
  also carry 0, 2, 3 or 0x11, so don't treat non-zero status as an error.
- Checksum verified against a real captured 2x3 frame (kennedn/sayodevice-controller).

### Opcodes (confirmed from the vendor WASM, see below)
| cmd | meaning | notes |
|---|---|---|
| 0x00 | device info | model u16, fw u16, …, supported-command list |
| 0x01 | device name | UTF-16LE |
| 0x02 | system info | |
| 0x03 | device options | |
| **0x05 / 0x06** | **LOCK / UNLOCK device** | **NEVER SEND** (device-lock PIN, 4-32 ASCII) |
| 0x0d | save all to flash | payload `96 72` |
| **0x0e** | **reboot / factory recovery / bootloader** | **NEVER SEND** |
| 0x10 | key binding, 56-B record per key | |
| 0x11 | key light, 56-B record per key | |
| 0x12 | color tables | |
| 0x16 | passwords = "type this text" table | 16 slots × 32 B, zero-padded ASCII, 4-32 chars |
| 0x17 | strings (Unicode/GBK) | 56-B records; typed via Alt+numpad, Windows only |
| 0x18 | unknown | not referenced anywhere in the vendor library: don't send |
| 0x19 | script names | 56-B records |
| 0x1a | scripts | 8 slots (index = slot), 512 B each, see below |
| 0x15 0x13 0x14 0x1c 0x1d 0x1e 0x26 0x27 0x28 0x2a 0x2b 0x20 | others in the library | hall/analog, display assets (0x20), etc. Not needed on this device |

`sayo.py send` refuses 0x05, 0x06 and 0x0e unless given `--force`.

### Key record (cmd 0x10, 56 bytes)
16-byte header, then 5 layers × 8 bytes, starting at offset 16.
- Header: `01 00 00 00 | site_x u16 | site_y u16 | 08 07 08 07 | 64 00 00 00`. Site values are
  1250/3150/5050 (x) and 1250/3150 (y). Preserve the header (read-modify-write).
- Layer: `[mode, 0, 0, 0, P0, P1, P2, P3]`

Key modes (from the configurator's table in main.dart.js):
`0 default {mod,key}`, `1 keyboard {mod,key,key,key}`, `2 mouse {btn,dx,dy,scroll}`,
`3 media {code,repeat}`, `4 tap/hold key`, `5 tap/hold media`, `6 two-step`, `7 key+indicator`,
`8 password/text {slot, key-after, interval, lock_case}`, `9 A+B+C+D`, `10 loop {k,k,k,interval}`,
`11 numlock layers`, `12 lock key`, `13 shortcut×3 {mod,k1,k2,k3}`, `14 one-click web`,
`15 gamepad`, `48 string {slot, auto_enter 0=on}`, `59 axis`,
`63 device option (0 reboot,1-3 leds,4-6 bt,16-19 brightness/speed,20 next led mode…)`,
`64-127 script (args 4×u8)`, `240 script`, `128 Fn layer {layer}`, `129 SW layer {layer}`,
`130 bt device`.
Modifier mask: 01 LCtrl, 02 LShift, 04 LAlt, 08 LGui, 10 RCtrl, 20 RShift, 40 RAlt, 80 RGui.
Keys use HID usage IDs (a=0x04, 1=0x1e, enter=0x28, F13=0x68).

### Light record (cmd 0x11, 56 bytes)
Same header. Each layer is `[effect | speed<<6, trigger, on_time, off_time, R, G, B, ?]`.
Effects: 0 static, 1 indicator, 2 breathing, 3 breathing once, 4 wave, 6 switch, 7 switch once,
8 blink, 9 blink once, 14 fade out, 15 fade in. Trigger: 0 always, 1 while pressed, 2 on release.

### Scripts (cmd 0x1a)
- Empty payload → u32 LE slot size (0x200).
- Payload `u32 addr` → reply `u32 addr` + 52 data bytes.
- Payload `u32 addr + data` (≤52 B) → write. **Writes go in whole 4-byte words**: an
  unaligned tail byte gets dropped. `sayo.py` pads with 0x00 (END).
- A key runs script slot N with **mode 64+N (assumed, unconfirmed: see Current device state)**.
  The 4 key params are passed into script registers.
- VM (manual: Sayobot/SayoDevice_manual docs/en/docs/std/web_hid/script.md), little-endian:
  `00 END`, `FF EXIT`, `06 n` sleep n ms, `0D u16` sleep, `05 n` sleep n×256,
  `10 m`/`18 m` press/release modifier mask, `11 k`/`19 k` press/release key,
  `12`/`1A` mouse button, `13`/`1B` media, `21 axis i8` mouse move (0 x, 1 y, 2 scroll),
  `25 i16 i16` cursor position, `E0 n` select LED (FF = release), `E1 r g b` LED colour,
  `F9` wait while released, `FA` wait while pressed, `FB`/`FC` exit if released/pressed,
  `F5 n` jump to script n, `F8` jog mode, `02 u16` JMP, `03 i8` SJMP, `54`/`55` CALL/RET, …
  Register-operand encoding is not documented (registers aren't used yet).
- By default a script key toggles: one press starts the script, a second press stops it.

## sayo.py commands
`info`, `dump [--all-layers] [--raw]`, `backup F`, `restore F [--no-save]`, `save`,
`set-key K combo [--layer]`, `set-layer K target`, `set-raw K MODE:P0:P1:P2:P3 [--light]`,
`set-color K|all #rrggbb [--effect] [--trigger]`, `passwords`, `set-password SLOT TEXT`,
`set-text K TEXT [--slot] [--then enter] [--interval]`, `scripts`,
`set-script SLOT 'TYPE "hi"; SLEEP 50; PRESS_SK ctrl|shift; …' [--file]`,
`bind-script K SLOT [--args a,b,c,d]`, `clear-slot text|script SLOT [--force]` (refuses if a
key still points at the slot), `send OPCODE INDEX [hex] [--force]`,
`listen map.json` (Linux), `export-hammerspoon map.json`.
Global flags: `--debug` prints raw frames, `--hidapi` forces the hidapi path.
Write commands save to flash unless given `--no-save`.
In scripts, a comment is `#` at the start or followed by a space, so `LED_COL #ff0000` works.

### Slots (concept)
Text (cmd 0x16, 16 slots) and scripts (cmd 0x1a, 8 slots) are numbered tables separate from the
keys, because a key layer has only 8 bytes. A key layer stores just the slot number: mode 8 with
P0 = text slot, or mode 64+N for script slot N. Several keys can share a slot, and editing a slot
changes every key that points to it.
- `clear-slot` scans every key and layer (`slot_users()`) and refuses if any still point at the
  slot. A text slot is cleared to 32 zero bytes with `write_password_raw()`, because
  `set_password()` enforces the 4-32 character minimum. A script slot is cleared by zeroing all
  512 bytes.
- `backup` JSON keys: `keys`, `lights` (56-B records, hex), `passwords` (32-B records, hex),
  `scripts` (slot bytes with trailing zeros stripped, hex). `restore` rewrites only records that
  differ. It pads scripts with zeros to the full slot size, so leftover bytes are cleared. Older
  backups without `passwords`/`scripts` leave the slots as they are.
- `backup` and `restore` with slots worked on hardware (2026-12-30). `clear-slot` has only
  been tested against a simulated device.
- Known sayo.py quirk: `set-script` splits on every `;` and treats ` # ` as a comment even
  inside quotes, so `TYPE "a;b"` breaks. The GUI's assembler handles quotes properly.

## Sayo Pad (gui/): Rust + egui desktop app
- Rust comes from Homebrew's keg-only rustup. If `cargo` isn't found, run
  `export PATH=/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH` (the user was told to add
  this to ~/.zshrc). Rust 1.101. The `x86_64-unknown-linux-gnu` target is installed, so
  `cargo clippy --target x86_64-unknown-linux-gnu` type-checks the Linux code. Keep both
  targets clippy-clean and `cargo test` green (13 tests).
- eframe/egui **0.38** API differs from older docs: `App::ui(&mut self, ui, frame)` (not
  `update`), `egui::Panel::top/left(..).show(ui, ..)`, `CentralPanel::default().show(ui, ..)`,
  `Modal::new(Id::unique(..))`, `ColorImage::resolution()`/`pixels()`, `ui.close()` in menus.
  Read `~/.cargo/registry/src/*/egui-0.38.1` before guessing.
- Layout: `protocol.rs` (frames; the `Cmd` enum leaves out 0x05/0x06/0x0e/0x18, so they can't
  be sent), `transport.rs` (hidapi on macOS; a libc port of sayo.py's hidraw/usbfs code on
  Linux, no C deps), `device.rs` (port of `Sayo`, readback-verified writes), `model.rs`
  (records, factory defaults), `keys.rs`, `script.rs` (assembler + disassembler),
  `backup.rs` (sayo.py JSON format), `worker.rs` (background thread owning the device; UI sends
  closures over a `Session`), `sim.rs` (frame-level simulated pad), `app.rs` (UI).
- The UI writes to RAM immediately, shows "Unsaved changes", and has a Save to flash button.
  It asks before quitting with unsaved changes. Restore and factory reset offer "save afterwards".
- The script assembler matches sayo.py byte for byte: `src/script_py_cases.rs` is generated
  from sayo.py (with `json.dumps` for the strings). Regenerate it if sayo.py's assembler
  changes. The disassembler turns runs of typed characters back into `TYPE "..."`.
- Flags: `--demo` (simulated pad), `--probe` (read-only text dump of the real pad), `--debug`,
  `--screenshot F` (renders a PNG and exits: **use this to check layout**, with `--demo`
  so nothing touches hardware), `--tab keys|text|scripts`, `--key N`.
- Install: `gui/make-app.sh` builds `~/Applications/Sayo Pad.app` (bundle id `local.sayo-pad`,
  ad-hoc signed, icon `assets/icon.png` drawn by `assets/make-icon.py`). It swaps the bundle in
  only once the new one is complete. Or run `cargo install --path gui` for a `sayo-gui` command.
- Tested 2026-12-30: unit tests, the real pad read via `--probe` and the GUI (read-only), and
  the .app launched via `open` in demo mode. **Not yet tested:** any write from the GUI on
  hardware, the .app against the real pad (its own Input Monitoring prompt), and running on Linux.

## Current device state (2026-12-30, Mac)
- **Factory defaults**, restored with `restore sayo-factory.json` and saved to flash. This was
  the first `save` (0x0d) run on this device; it worked. Nothing has been written since.
- The green-at-rest/red-while-pressed test on key 2 (script slot 1 = mode 65:
  `LED_CTRL 2; LED_COL #ff0000; PRESS_GK 3; WAIT_IF_PRESS; RELEASE_GK 3; LED_CTRL 255`) **did
  not work**, and the user didn't say how. So whether mode 64+N runs a script, and whether
  script LED n = key n, are both still unconfirmed. The GUI shows a warning on "Run script".
  If mode 64+N is wrong, look at how the Dart code builds the script key mode (search
  main.dart.js near `"\\uarg0\\uarg1\\uarg2\\uarg3~script"`). Built-in light effects 6/7
  ("switch") with the 0x12 colour tables might give two colours without a script (unexplored).
- Script persistence is unclear: slot 0 survived an unplug without `save`, but slot 1 was
  empty again before the reset.
- Text-slot (mode 8) keys have not been confirmed on hardware either.

## Open items / next steps
1. GUI on hardware: open `Sayo Pad.app` with the pad, grant Input Monitoring, change a light,
   check it, Save to flash.
2. Build and run the GUI on the Linux machine (reset its clone first; see Repository).
3. Confirm text (mode 8) and script (mode 64+N) keys on hardware. Ask the user exactly what
   happens when they press the key.
4. Test `clear-slot` on hardware (`--no-save` first).
5. Optional: script names (0x19 write), strings (0x17, Windows-only typing), media/mouse
   editors (the modes are known), decoding the 0x03 options record, a Linux `.desktop` file.

## How the protocol was found (to repeat or extend)
1. Public reverse-engineering: ieremi/osikiri (v2 framing, 56-B records),
   kennedn/sayodevice-controller (a real 2x3 light frame), Kaekey PR #12 docs,
   Sayobot/Sayo_CLI (legacy o2 protocol, Report ID 0x02; NOT used by this device; on some
   models 0x02 is the firmware-flash path, so never send 0x02 frames).
2. The vendor configurator is a Flutter web app: `https://sayodevice.com/main.dart.js` (UI and
   mode tables) and `https://sayodevice.com/pkg/sayo_lib_rs_bg.wasm` (Rust protocol library via
   flutter_rust_bridge). Download them to a scratch directory; analyse offline only.
3. Opcodes: header bytes are built as the constant `(cmd<<8)|0x12`, stored with i32.store or
   i32.store16. Record commands store the cmd byte with i32.store8. API names (e.g.
   `sayo_device_set_password`) appear as strings in dispatcher func 1241. Follow the vtable
   pointers near each name → element table → functions → call tree to find the cmd.
   `tools/trace.py <wasm>` sets up `OPS`, `roots(name)`, `tree(f, depth)`. Checked against the
   known commands 0x0d, 0x10, 0x11, 0x12.

## Safety rules
- Never send 0x05, 0x06, 0x0e or 0x18, or any Report ID 0x02 frame. In the GUI they can't be
  represented. Don't add them to `Cmd`.
- Never probe unidentified opcodes. Identify them in the WASM first.
- Before writing, run `backup` (it includes text and script slots). Use read-modify-write so
  record headers are preserved, and verify writes by readback. Test with `--no-save` first.
- Test GUI changes with `--demo`. Only use the real pad read-only unless the user agrees to a
  write.
