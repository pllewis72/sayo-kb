# sayo.py: program a SayoDevice 2x3 macropad from the command line

This project was 100% vibe coded. It was tested on the following model and firmware version:

```
model 0x0006  firmware 0x007a
```

`sayo.py` sets what each key on a **SayoDevice 2x3 RGB** macropad does, and its colour, without
the official web configurator. It is a single Python 3 file.

> **Prefer a window?** [`gui/`](gui/README.md) has *Sayo Pad*, a desktop app (Rust) that
> does the same things with buttons and colour pickers, for macOS and Linux.

> **Status.** It has been tested on Linux. The macOS path should work but has not yet been run
> against the real device. The features marked *(untested on hardware)* below have only been
> tried against a simulated device.

---

## 1. Setup

### macOS
```sh
python3 -m venv ~/workspace/venv/sayo          # Homebrew Python needs a venv
~/workspace/venv/sayo/bin/python -m pip install hidapi
alias sayo='~/workspace/venv/sayo/bin/python /path/to/sayo.py'
```
macOS lets programs read the pad's config interface only if the terminal app (Terminal, iTerm,
…) has **Input Monitoring** permission: System Settings → Privacy & Security → Input Monitoring.
Turn it on for your terminal, then quit and reopen the terminal.

### Linux
Linux needs no extra packages, but you have to add a udev rule once:
```sh
echo 'SUBSYSTEMS=="usb", ATTRS{idVendor}=="8089", MODE="0660", TAG+="uaccess"' \
  | sudo tee /etc/udev/rules.d/70-sayodevice.rules
sudo udevadm control --reload
```
Then unplug the pad and plug it back in. **Wait about 40 seconds** before running the tool,
because the kernel takes that long to give up on the config interface.

### Check that it works
```sh
python3 sayo.py info      # model, firmware, number of keys
python3 sayo.py dump      # what every key does right now
```

---

## 2. Before you change anything

```sh
python3 sayo.py backup my-backup.json
```
This saves every key, light, text slot and script slot to a file. To undo all your changes later:
```sh
python3 sayo.py restore my-backup.json
```

### RAM vs. flash
By default every write command also **saves to flash**, so the change survives unplugging.
Add `--no-save` to try a change in RAM only. Unplugging the pad then undoes it. When you're happy
with the result, run:
```sh
python3 sayo.py save
```

---

## 3. Key numbers and layers

```
 ┌───┬───┬───┐
 │ 0 │ 1 │ 2 │   top row
 ├───┼───┼───┤
 │ 3 │ 4 │ 5 │   bottom row
 └───┴───┴───┘
```
Each key can do something different on each of **5 layers** (0-4). Layer 0 is the normal one.
Commands change layer 0 unless you add `--layer N`. Out of the box, keys 0-5 type `1`-`6`.

---

## 4. Common tasks

### Make a key send a key or shortcut
```sh
python3 sayo.py set-key 0 f13
python3 sayo.py set-key 1 ctrl+c
python3 sayo.py set-key 2 cmd+shift+4          # macOS screenshot
python3 sayo.py set-key 3 ctrl+alt+delete
```
A combo is any number of modifiers plus **one** key, joined with `+`.

- **Modifiers:** `ctrl` `shift` `alt` `gui` (also `cmd`, `win`, `super`), and the right-hand
  versions `rctrl` `rshift` `ralt` `rgui`.
- **Keys:** `a`-`z`, `0`-`9`, `f1`-`f24`, `enter` `esc` `tab` `space` `backspace` `delete`
  `insert` `home` `end` `pageup` `pagedown` `up` `down` `left` `right` `capslock`
  `printscreen` `menu`, punctuation such as `-` `=` `[` `]` `;` `'` `,` `.` `/`, the keypad keys
  `kp0`-`kp9` `kpenter` …, or a raw HID code such as `0x68`.

Tip: `f13`-`f24` don't exist on normal keyboards, so they make good keys to bind to actions in
other apps.

### Make a key type some text
```sh
python3 sayo.py set-text 4 "hello world"
python3 sayo.py set-text 4 "me@example.com" --then enter    # press Enter afterwards
```
The text must be 4-32 plain ASCII characters. Longer text needs a script (see below).
`--interval N` slows down the typing.

### Change a key's colour
```sh
python3 sayo.py set-color 0 '#ff0000'                       # key 0 red
python3 sayo.py set-color all '#0000ff' --trigger always    # all keys always lit blue
python3 sayo.py set-color 5 '#ffaa00' --effect breathing
```
- `--trigger`: `always`, `pressed` (lit only while held: the factory setting) or `released`
- `--effect`: `static`, `indicator`, `breathing` or `fadein`

### Make a key switch layers
```sh
python3 sayo.py set-layer 5 1            # key 5 switches to layer 1
python3 sayo.py set-key 0 f14 --layer 1  # on layer 1, key 0 sends F14
```
Remember to give the layer you switch to a key that switches back.

---

## 5. Slots: stored text and scripts

A key has room for only a few bytes, so longer things live in numbered **slots** on the pad:

| Kind | Slots | Holds |
|---|---|---|
| text | 16 (0-15) | 4-32 ASCII characters |
| script | 8 (0-7) | a small program of up to 512 bytes |

A key stores only *which slot to use*. Several keys can use the same slot, and changing a slot
changes every key that points at it.

```sh
python3 sayo.py passwords                # list the text slots
python3 sayo.py scripts                  # list the script slots
python3 sayo.py set-password 3 "secret"  # put text in slot 3 (no key bound yet)
python3 sayo.py set-text 4 "x" --slot 3  # or choose the slot when binding a key
```
Without `--slot`, `set-text` reuses a slot that already holds the same text, or picks the first
empty one.

### Clearing a slot *(untested on hardware)*
First give any key that uses the slot a new job, then clear it:
```sh
python3 sayo.py set-key 4 5
python3 sayo.py clear-slot text 3
python3 sayo.py clear-slot script 0
```
`clear-slot` refuses, and names the keys, if a key still uses the slot. Add `--force` to clear
it anyway. Those keys will then do nothing.

### Scripts *(untested on hardware)*
A script runs on the pad itself and can type long text, hold keys, wait and change LEDs.
Write a script, then bind a key to it:
```sh
python3 sayo.py set-script 0 'TYPE "Hello from the macropad!"; PRESS_GK enter; RELEASE_GK enter'
python3 sayo.py bind-script 2 0          # key 2 runs script slot 0
```
Separate statements with `;` or newlines. `# ` (a hash followed by a space) starts a comment, so colours like `#ff0000` are safe. For longer scripts, put the
statements in a file and run `set-script 0 myscript.txt --file`.

| Statement | Does |
|---|---|
| `TYPE "text" [ms]` | types the text (upper case and symbols are handled; default 15 ms per key) |
| `PRESS_GK key` / `RELEASE_GK key` | press / release a key (`a`, `enter`, `f13`, …) |
| `PRESS_SK mods` / `RELEASE_SK mods` | press / release modifiers, e.g. `ctrl\|shift` |
| `SLEEP ms` | wait (0-65535 ms) |
| `PRESS_MU n` / `RELEASE_MU n` | media key by code |
| `PRESS_MK n` / `RELEASE_MK n` | mouse button |
| `MO_XYZ axis n` | move the mouse (axis 0 = x, 1 = y, 2 = scroll) |
| `LED_CTRL n` / `LED_COL #rrggbb` | pick an LED (255 = give it back) / set its colour |
| `WAIT_IF_PRESS`, `WAIT_IF_RELEASE` | wait while the key is held / released |
| `EXIT_IF_PRESS`, `EXIT_IF_RELEASE` | stop if the key is held / released |
| `JMP_TO_SCRIPT n` | continue in script slot n |
| `EXIT` | stop (added automatically at the end) |
| `DB 11 04 …` | raw bytes, for anything else |

By default, pressing a script key once starts the script and pressing it again stops it.

---

## 6. Running computer commands from a key

The pad can only send keystrokes. To run a program, bind a key to an unused combo such as `f13`
and have the computer react to that combo. Describe it once in a JSON file:
```json
{
  "f13": "open -a Safari",
  "ctrl+f14": "say hello"
}
```
- **macOS:** `python3 sayo.py export-hammerspoon map.json` prints Lua code for
  [Hammerspoon](https://www.hammerspoon.org/). Paste it into `~/.hammerspoon/init.lua` and
  choose *Reload Config*.
- **Linux:** `python3 sayo.py listen map.json` runs the commands while it is running. By default
  it takes the pad's keystrokes for itself; `--no-grab` lets other apps see them too.

---

## 6b. Encrypted text slots (`sayo_secure.py`)

`sayo_secure.py` stores text in the pad **encrypted**. The key lives in `~/.sayo_key` on your
computer, so anyone who reads the pad (with `sayo.py`, or by borrowing it) sees only base64
gibberish. Without the key file, the text can't be read.

```sh
python3 sayo_secure.py keygen          # once: create ~/.sayo_key (readable only by you)
python3 sayo_secure.py set 0           # asks for the secret twice, stores it from slot 0
python3 sayo_secure.py list            # what's stored; add --reveal to show the secrets
python3 sayo_secure.py show 0          # print one secret
python3 sayo_secure.py copy 0          # copy it to the clipboard
python3 sayo_secure.py clear 0         # erase it
```

- **Back up `~/.sayo_key`** somewhere safe. If you lose it, the stored secrets are gone for
  good. `keygen` refuses to replace an existing key; `keygen --force` keeps the old one as
  `~/.sayo_key.bak-…`.
- Encryption adds 36 bytes, so a secret spans several text slots: up to 12 characters take 2
  slots, up to 36 take 3. One secret can be at most 219 characters. `list` shows which slots
  each secret uses.
- `set` without the text prompts for it, which keeps it out of your shell history.
- **A pad key can't type these secrets.** The pad can't decrypt, so a key set to one of these
  slots (`sayo.py set-text`) would type the base64 text. Use `show` or `copy` instead.
- Encryption uses Python's standard library only (HMAC-SHA256 as the cipher and to detect
  tampering). The secret exists unencrypted only in the program's memory while it runs, and on
  your screen or clipboard if you `show` or `copy` it.

## 7. Command reference

| Command | Purpose |
|---|---|
| `info` | device model, firmware, key count |
| `dump [--all-layers] [--raw]` | show what each key does and its light |
| `backup FILE` / `restore FILE` | save / restore keys, lights, text and script slots |
| `save` | commit everything currently in RAM to flash |
| `set-key K COMBO` | key sends a shortcut |
| `set-text K TEXT [--slot N] [--then KEY] [--interval N]` | key types text |
| `set-layer K TARGET` | key switches to layer TARGET |
| `set-color K\|all #RRGGBB [--effect E] [--trigger T]` | key light |
| `passwords` / `set-password SLOT TEXT` | list / fill text slots |
| `scripts` / `set-script SLOT SRC [--file]` | list / fill script slots |
| `bind-script K SLOT [--args a,b,c,d]` | key runs a script slot |
| `clear-slot text\|script SLOT [--force]` | empty a slot |
| `set-raw K MODE:P0:P1:P2:P3 [--light]` | write raw bytes (experts) |
| `send OPCODE INDEX [HEX]` | send a raw protocol command (experts) |
| `export-hammerspoon MAP` / `listen MAP` | run computer commands from keys |
| `sayo_secure.py keygen\|set\|list\|show\|copy\|clear` | encrypted text slots (section 6b) |

Key commands also take `--layer N`, and every write command takes `--no-save`.
Put the global options **before** the command: `--debug` shows the raw USB frames, and
`--hidapi` forces the hidapi backend on Linux. Example: `python3 sayo.py --debug info`.
Run `python3 sayo.py COMMAND -h` for details.

---

## 8. Troubleshooting

| Problem | Fix |
|---|---|
| macOS: `not permitted` / `0xE00002E2` | give your terminal **Input Monitoring** permission, then reopen it |
| `this platform needs hidapi` | install `hidapi` into the Python you're running (see Setup) |
| `no SayoDevice (VID 8089) found` | check the cable; plug the pad in directly rather than through a hub |
| `SayoDevice found, but not its config interface` | the tool lists every interface it sees; send that list to whoever maintains the script |
| Linux: permission denied | install the udev rule, then replug and wait about 40 s |
| A change disappeared after unplugging | it was written with `--no-save`; run `save` |
| Everything is a mess | `python3 sayo.py restore my-backup.json` |

## Safety

The `send` command can reach dangerous commands (device lock with a PIN, reboot into the
bootloader). It refuses `0x05`, `0x06` and `0x0e` unless you add `--force`. **Don't use
`--force`.** Stick to the normal commands above. They check every write by reading it back.
