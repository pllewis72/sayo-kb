#!/usr/bin/env python3
"""
sayo.py - program a SayoDevice macropad (tested target: 8089:000c "SayoDevice 2x3 RGB").

Linux: pure standard library (usbfs / hidraw).
macOS / Windows: needs hidapi  ->  python3 -m pip install hidapi
Talks the SayoDevice "v2" config protocol:

    64-byte frames on the vendor HID interface (interface 1 on the 2x3)
    [0]    0x21          report id
    [1]    0x12          echo / frame type
    [2:4]  checksum      u16 LE = sum of all 32 LE u16 words of the frame (with this field 0)
    [4:6]  length|status u16 LE: low 10 bits = payload_len + 4, high 6 bits = status (replies)
    [6]    command       0x00 info, 0x01 name, 0x02 system, 0x03 options, 0x0d save,
                         0x10 key binding, 0x11 key light, 0x12 color tables,
                         0x16 passwords (32-byte ASCII, 16 slots), 0x17 strings,
                         0x19 script names, 0x1a scripts (8 slots x 512 B; index = slot;
                         empty payload -> u32 size; payload u32 addr -> addr + 52 bytes;
                         payload u32 addr + data -> write)
                         DANGER: 0x05/0x06 device lock/unlock, 0x0e reboot/recovery/bootloader
    [7]    index         key number
    [8:]   payload       key / light records are 56 bytes: 16-byte header + 5 layers x 8 bytes

Key layer (8 bytes):   [mode, ?, ?, ?, P0, P1, P2, P3]
    mode 0x00 = keyboard: P0 = modifier mask, P1 = HID usage id
    mode 0x01 = keyboard: P0 = modifiers, P1..P3 = up to three keys
    mode 0x08 = one-click password: P0 = password slot, P1 = key sent after (0x28 Enter),
                P2 = interval between chars, P3 = lock case (0/1)
    mode 0x80 = switch to Fn layer P0         (full mode list: KEY_MODES below)
Light layer (8 bytes): [effect|speed, trigger, on_time, off_time, R, G, B, ?]

Protocol details come from the reverse-engineering work in ieremi/osikiri,
kennedn/sayodevice-controller and Kaekey docs. Writes verify by readback;
always run `backup` first.

Access (Linux): the config interface needs write permission. Install a udev rule:
    SUBSYSTEMS=="usb", ATTRS{idVendor}=="8089", MODE="0660", TAG+="uaccess"

Running scripts: `listen` (Linux, evdev) runs shell commands on key combos.
On macOS use `export-hammerspoon` to turn the same JSON map into Hammerspoon Lua.
"""

import argparse
import ctypes
try:
    import fcntl
except ImportError:  # Windows
    fcntl = None
import glob
import json
import os
import re
import select
import struct
import subprocess
import sys
import time

VID = 0x8089
REPORT_ID = 0x21
ECHO = 0x12
FRAME = 64
RECORD = 56
LAYERS = 5

CMD_INFO, CMD_NAME, CMD_SAVE, CMD_KEY, CMD_LIGHT = 0x00, 0x01, 0x0D, 0x10, 0x11
CMD_PASSWORD = 0x16
PWD_LEN = 32
CMD_SCRIPT = 0x1A
SCRIPT_CHUNK = 52
DANGEROUS = {0x05: "lock device", 0x06: "unlock device",
             0x0E: "reboot / factory recovery / bootloader"}

# key modes, from the official configurator's mode table
KEY_MODES = {0: "default", 1: "keyboard", 2: "mouse", 3: "media", 4: "tap/hold key",
             5: "tap/hold media", 6: "two-step key", 7: "key+indicator", 8: "password",
             9: "A+B+C+D", 10: "loop keys", 11: "numlock layers", 12: "lock key",
             13: "shortcut x3", 14: "one-click web", 15: "gamepad", 48: "string (Windows)",
             59: "axis", 63: "device option", 128: "Fn layer", 129: "SW layer",
             130: "bluetooth device"}

# --------------------------------------------------------------------------- keys

MODS = {
    "ctrl": 0x01, "lctrl": 0x01, "control": 0x01, "shift": 0x02, "lshift": 0x02,
    "alt": 0x04, "lalt": 0x04, "gui": 0x08, "win": 0x08, "super": 0x08, "meta": 0x08,
    "cmd": 0x08, "rctrl": 0x10, "rshift": 0x20, "ralt": 0x40, "altgr": 0x40, "rgui": 0x80,
}

HID = {}
for _i, _c in enumerate("abcdefghijklmnopqrstuvwxyz"):
    HID[_c] = 0x04 + _i
for _i, _c in enumerate("1234567890"):
    HID[_c] = 0x1E + _i
for _i in range(12):
    HID[f"f{_i + 1}"] = 0x3A + _i
for _i in range(12):
    HID[f"f{_i + 13}"] = 0x68 + _i
HID.update({
    "enter": 0x28, "return": 0x28, "esc": 0x29, "escape": 0x29, "backspace": 0x2A,
    "tab": 0x2B, "space": 0x2C, "minus": 0x2D, "-": 0x2D, "equal": 0x2E, "=": 0x2E,
    "[": 0x2F, "]": 0x30, "\\": 0x31, ";": 0x33, "'": 0x34, "`": 0x35, ",": 0x36,
    ".": 0x37, "/": 0x38, "capslock": 0x39, "printscreen": 0x46, "scrolllock": 0x47,
    "pause": 0x48, "insert": 0x49, "home": 0x4A, "pageup": 0x4B, "delete": 0x4C,
    "del": 0x4C, "end": 0x4D, "pagedown": 0x4E, "right": 0x4F, "left": 0x50,
    "down": 0x51, "up": 0x52, "numlock": 0x53, "kp/": 0x54, "kp*": 0x55, "kp-": 0x56,
    "kp+": 0x57, "kpenter": 0x58, "kp.": 0x63, "menu": 0x65, "application": 0x65,
})
for _i in range(1, 10):
    HID[f"kp{_i}"] = 0x58 + _i
HID["kp0"] = 0x62
HID_NAME = {}
for _n, _v in HID.items():
    HID_NAME.setdefault(_v, _n)

# Linux evdev codes, for `listen`
EV_MODS = {29: "ctrl", 97: "rctrl", 42: "shift", 54: "rshift", 56: "alt", 100: "ralt",
           125: "gui", 126: "rgui"}
EV_KEYS = {}
for _c, _code in zip("qwertyuiop", range(16, 26)):
    EV_KEYS[_code] = _c
for _c, _code in zip("asdfghjkl", range(30, 39)):
    EV_KEYS[_code] = _c
for _c, _code in zip("zxcvbnm", range(44, 51)):
    EV_KEYS[_code] = _c
for _i, _c in enumerate("1234567890"):
    EV_KEYS[2 + _i] = _c
for _i in range(10):
    EV_KEYS[59 + _i] = f"f{_i + 1}"
EV_KEYS.update({87: "f11", 88: "f12", 1: "esc", 14: "backspace", 15: "tab", 28: "enter",
                57: "space"})
for _i in range(12):
    EV_KEYS[183 + _i] = f"f{_i + 13}"

MOD_ORDER = ["ctrl", "shift", "alt", "gui", "rctrl", "rshift", "ralt", "rgui"]
MOD_BITS = {"ctrl": 0x01, "shift": 0x02, "alt": 0x04, "gui": 0x08,
            "rctrl": 0x10, "rshift": 0x20, "ralt": 0x40, "rgui": 0x80}


def parse_combo(text):
    """'ctrl+shift+f13' -> (mask, usage)."""
    mask, usage = 0, 0
    for part in text.lower().replace(" ", "").split("+"):
        if not part:
            continue
        if part in MODS:
            mask |= MODS[part]
        elif part in HID:
            if usage:
                raise SystemExit(f"only one non-modifier key allowed: {text!r}")
            usage = HID[part]
        elif part.startswith("0x"):
            usage = int(part, 16)
        else:
            raise SystemExit(f"unknown key {part!r}; known: {', '.join(sorted(HID))}")
    return mask, usage


def combo_name(mask, usage):
    parts = [m for m in MOD_ORDER if mask & MOD_BITS[m]]
    if usage:
        parts.append(HID_NAME.get(usage, f"0x{usage:02x}"))
    return "+".join(parts) or "(none)"


def normalize_combo(text):
    mask, usage = parse_combo(text)
    return combo_name(mask, usage)

# --------------------------------------------------------------------------- transport

USBDEVFS_BULK = 0xC0185502
USBDEVFS_CLAIMINTERFACE = 0x8004550F
USBDEVFS_RELEASEINTERFACE = 0x80045510


def _read(path, default=None):
    try:
        with open(path) as f:
            return f.read().strip()
    except OSError:
        return default


def find_device():
    """Return (sysfs usb device dir, config interface dir)."""
    for dev in sorted(glob.glob("/sys/bus/usb/devices/*")):
        if _read(f"{dev}/idVendor") != f"{VID:04x}":
            continue
        for intf in sorted(glob.glob(f"{dev}/{os.path.basename(dev)}:*")):
            if _read(f"{intf}/bInterfaceClass") != "03":
                continue
            # the config interface has an OUT endpoint; the keyboard interface doesn't
            eps = [os.path.basename(e) for e in glob.glob(f"{intf}/ep_*")]
            if any(int(e[3:], 16) < 0x80 for e in eps):
                return dev, intf
    raise SystemExit("no SayoDevice (VID 8089) with a config interface found")


class HidrawTransport:
    def __init__(self, path):
        self.fd = os.open(path, os.O_RDWR | os.O_NONBLOCK)
        self.desc = path

    def write(self, frame):
        os.write(self.fd, frame)

    def read(self, timeout):
        r, _, _ = select.select([self.fd], [], [], timeout)
        if not r:
            return None
        data = os.read(self.fd, FRAME)
        return data

    def close(self):
        os.close(self.fd)


class UsbfsTransport:
    def __init__(self, dev, intf):
        bus, num = int(_read(f"{dev}/busnum")), int(_read(f"{dev}/devnum"))
        path = f"/dev/bus/usb/{bus:03d}/{num:03d}"
        try:
            self.fd = os.open(path, os.O_RDWR)
        except PermissionError:
            raise SystemExit(
                f"permission denied on {path}. Install a udev rule, e.g.\n"
                '  echo \'SUBSYSTEMS=="usb", ATTRS{idVendor}=="8089", MODE="0660", '
                "TAG+=\"uaccess\"' | sudo tee /etc/udev/rules.d/70-sayodevice.rules\n"
                "  sudo udevadm control --reload && sudo udevadm trigger\n"
                "then unplug/replug the device.")
        self.iface = int(_read(f"{intf}/bInterfaceNumber"), 16)
        eps = [int(os.path.basename(e)[3:], 16) for e in glob.glob(f"{intf}/ep_*")]
        self.ep_out = next(e for e in eps if e < 0x80)
        self.ep_in = next(e for e in eps if e >= 0x80)
        fcntl.ioctl(self.fd, USBDEVFS_CLAIMINTERFACE, struct.pack("I", self.iface))
        self.desc = f"{path} interface {self.iface} (usbfs)"

    def _xfer(self, ep, buf, timeout_ms):
        req = struct.pack("III4xQ", ep, len(buf), timeout_ms, ctypes.addressof(buf))
        return fcntl.ioctl(self.fd, USBDEVFS_BULK, bytearray(req))

    def write(self, frame):
        buf = ctypes.create_string_buffer(bytes(frame), FRAME)
        self._xfer(self.ep_out, buf, 1000)

    def read(self, timeout):
        buf = ctypes.create_string_buffer(FRAME)
        try:
            n = self._xfer(self.ep_in, buf, max(1, int(timeout * 1000)))
        except OSError as e:
            if e.errno in (110, 62):  # ETIMEDOUT / ETIME
                return None
            raise
        return buf.raw[:n]

    def close(self):
        try:
            fcntl.ioctl(self.fd, USBDEVFS_RELEASEINTERFACE, struct.pack("I", self.iface))
        finally:
            os.close(self.fd)


class HidapiTransport:
    """Cross-platform transport via the `hidapi` (hid.device) or `hid` (hid.Device) package."""

    def __init__(self):
        try:
            import hid
        except ImportError:
            raise SystemExit("this platform needs hidapi:  python3 -m pip install hidapi")
        infos = [i for i in hid.enumerate(VID, 0)]
        if not infos:
            raise SystemExit("no SayoDevice (VID 8089) found")

        def score(i):  # prefer the 0xFF11 config collection, then interface 1
            up = i.get("usage_page", 0)
            return (up == 0xFF11, i.get("interface_number") == 1, up >= 0xFF00)

        best = max(infos, key=score)
        if not any(score(best)):
            raise SystemExit("SayoDevice found, but not its config interface:\n" + "\n".join(
                f"  {i.get('path')} usage_page=0x{i.get('usage_page', 0):04x} "
                f"interface={i.get('interface_number')}" for i in infos))
        path = best["path"]
        if sys.platform == "darwin":
            # hidapi defaults to seizing the device on macOS; open shared so the
            # pad's keyboard collection (also on interface 1) keeps working.
            try:
                import ctypes
                lib = ctypes.CDLL(hid.__file__)
                lib.hid_init()
                lib.hid_darwin_set_open_exclusive(0)
            except (OSError, AttributeError):
                pass
        try:
            self._open(hid, path)
        except OSError as e:
            if sys.platform == "darwin" and ("not permitted" in str(e) or "E00002E2" in str(e)
                                             or str(e) == "open failed"):
                raise SystemExit(
                    f"macOS refused to open the device ({e}).\n"
                    "The config interface also carries a keyboard collection, so macOS needs\n"
                    "Input Monitoring permission: System Settings > Privacy & Security >\n"
                    "Input Monitoring, enable your terminal app (iTerm, Terminal, ...), then\n"
                    "quit and reopen the terminal.")
            raise
        self.desc = f"{path.decode(errors='replace') if isinstance(path, bytes) else path} (hidapi)"

    def _open(self, hid, path):
        if hasattr(hid, "device"):          # pip install hidapi
            self.dev = hid.device()
            self.dev.open_path(path)
            self._read = lambda ms: self.dev.read(FRAME, ms)
        else:                                # pip install hid
            self.dev = hid.Device(path=path)
            self._read = lambda ms: self.dev.read(FRAME, ms)

    def write(self, frame):
        self.dev.write(bytes(frame))

    def read(self, timeout):
        data = self._read(max(1, int(timeout * 1000)))
        if not data:
            return None
        data = bytes(data)
        if data[0] != REPORT_ID and len(data) < FRAME:
            data = bytes((REPORT_ID,)) + data  # some backends strip the report id
        return data

    def close(self):
        self.dev.close()


def open_transport(force_hidapi=False):
    if force_hidapi or not sys.platform.startswith("linux"):
        return HidapiTransport()
    dev, intf = find_device()
    hidraw = glob.glob(f"{intf}/*/hidraw/hidraw*")
    if hidraw:
        path = "/dev/" + os.path.basename(hidraw[0])
        try:
            return HidrawTransport(path)
        except PermissionError:
            raise SystemExit(f"permission denied on {path}; see the udev rule in --help")
    # kernel's usbhid often times out probing this interface, leaving it unbound
    return UsbfsTransport(dev, intf)

# --------------------------------------------------------------------------- protocol


class DeviceError(Exception):
    pass


def checksum(frame):
    b = bytearray(frame)
    b[2] = b[3] = 0
    return sum(struct.unpack("<32H", bytes(b))) & 0xFFFF


def build(cmd, index, payload=b""):
    if len(payload) > FRAME - 8:
        raise ValueError("payload too long")
    f = bytearray(FRAME)
    f[0], f[1] = REPORT_ID, ECHO
    struct.pack_into("<HBB", f, 4, len(payload) + 4, cmd, index)
    f[8:8 + len(payload)] = payload
    struct.pack_into("<H", f, 2, checksum(f))
    return f


class Sayo:
    def __init__(self, debug=False, hidapi=False):
        self.t = open_transport(hidapi)
        self.debug = debug
        self._drain()

    def close(self):
        self.t.close()

    def _drain(self):
        while self.t.read(0.02):
            pass

    def exchange(self, cmd, index=0, payload=b"", timeout=1.0, check=True):
        frame = build(cmd, index, payload)
        if self.debug:
            print(">>", frame.hex(" "), file=sys.stderr)
        self.t.write(frame)
        end = time.monotonic() + timeout
        while (left := end - time.monotonic()) > 0:
            r = self.t.read(left)
            if not r:
                break
            if self.debug:
                print("<<", r.hex(" "), file=sys.stderr)
            if len(r) < 8 or r[0] != REPORT_ID or r[1] == 0x00:
                continue  # not ours (e.g. unsolicited status frames)
            if (r[6], r[7]) != (cmd, index):
                continue
            word = struct.unpack_from("<H", r, 4)[0]
            length, status = word & 0x3FF, word >> 10
            if checksum(r) != struct.unpack_from("<H", r, 2)[0]:
                raise DeviceError(f"bad checksum in reply to cmd 0x{cmd:02x}")
            # high bits of the length word: 0x10 with no payload = index doesn't
            # exist; other values (0, 2, 3, 0x11) are seen on valid replies
            if status & 0x10 and length <= 4 and check:
                raise DeviceError(f"cmd 0x{cmd:02x} index {index}: status 0x{status:02x}")
            return bytes(r[8:8 + max(0, length - 4)])
        raise DeviceError(f"no reply to cmd 0x{cmd:02x} index {index}")

    # records -------------------------------------------------------------
    def read_record(self, cmd, index, size=RECORD):
        data = self.exchange(cmd, index)
        if len(data) < size:
            raise DeviceError(f"short record ({len(data)} bytes) for cmd 0x{cmd:02x}")
        return bytearray(data[:size])

    def write_record(self, cmd, index, rec):
        self.exchange(cmd, index, bytes(rec), check=False)  # verified below
        back = self.read_record(cmd, index, len(rec))
        if back != rec:
            raise DeviceError(f"readback mismatch on cmd 0x{cmd:02x} key {index}:\n"
                              f"  sent {bytes(rec).hex(' ')}\n  got  {back.hex(' ')}")

    def count_keys(self, limit=64):
        n = 0
        while n < limit:
            try:
                self.read_record(CMD_KEY, n)
            except DeviceError:
                break
            n += 1
        return n

    def passwords(self):
        out = []
        for i in range(64):
            try:
                rec = self.read_record(CMD_PASSWORD, i, PWD_LEN)
            except DeviceError:
                break
            out.append(rec.split(b"\0")[0].decode("ascii", "replace"))
        return out

    def set_password(self, slot, text):
        if not (4 <= len(text) <= PWD_LEN) or not text.isascii():
            raise SystemExit(f"text must be 4-{PWD_LEN} ASCII characters (device limit)")
        self.write_record(CMD_PASSWORD, slot, bytearray(text.encode().ljust(PWD_LEN, b"\0")))

    def write_password_raw(self, slot, data):
        """Write a raw 32-byte password record (no length check; all zeros = empty)."""
        self.write_record(CMD_PASSWORD, slot, bytearray(bytes(data).ljust(PWD_LEN, b"\0")))

    def script_size(self, slot):
        d = self.exchange(CMD_SCRIPT, slot)
        if len(d) < 4:
            raise DeviceError(f"bad script size reply for slot {slot}")
        return struct.unpack_from("<I", d)[0]

    def script_slots(self):
        n = 0
        while n < 64:
            try:
                self.script_size(n)
            except DeviceError:
                break
            n += 1
        return n

    def read_script(self, slot, length=None):
        size = self.script_size(slot) if length is None else length
        out = bytearray()
        while len(out) < size:
            d = self.exchange(CMD_SCRIPT, slot, struct.pack("<I", len(out)))
            if len(d) < 5 or struct.unpack_from("<I", d)[0] != len(out):
                raise DeviceError(f"bad script read reply at {len(out)}")
            out += d[4:]
        return bytes(out[:size])

    def write_script(self, slot, code):
        size = self.script_size(slot)
        code = code + bytes(-len(code) % 4)  # device writes whole 4-byte words
        if len(code) > size:
            raise SystemExit(f"script is {len(code)} bytes; slot holds {size}")
        for addr in range(0, len(code), SCRIPT_CHUNK):
            chunk = code[addr:addr + SCRIPT_CHUNK]
            self.exchange(CMD_SCRIPT, slot, struct.pack("<I", addr) + chunk, check=False)
        back = self.read_script(slot, len(code))
        if back != code:
            raise DeviceError(f"script readback mismatch:\n  sent {code.hex(' ')}\n"
                              f"  got  {back.hex(' ')}")

    def save(self):
        self.exchange(CMD_SAVE, 0, bytes((0x96, 0x72)), timeout=3.0, check=False)

# --------------------------------------------------------------------------- decoding

EFFECTS = {"static": 0, "indicator": 1, "breathing": 2, "fadein": 15}
EFFECT_NAME = {v: k for k, v in EFFECTS.items()}
TRIGGERS = {"always": 0, "pressed": 1, "released": 2}


def describe_key_layer(l, pwds=None):
    mode, p = l[0], l[4:8]
    if mode == 0x00:
        return f"key  {combo_name(p[0], p[1])}"
    if mode == 0x01:
        extra = "".join(f"+{HID_NAME.get(k, hex(k))}" for k in p[2:4] if k)
        return f"keys {combo_name(p[0], p[1])}{extra}"
    if mode == 0x08:
        txt = f" {pwds[p[0]]!r}" if pwds and p[0] < len(pwds) else ""
        after = f" +{HID_NAME.get(p[1], hex(p[1]))}" if p[1] else ""
        return f"text slot {p[0]}{txt}{after}"
    if mode in (0x80, 0x81):
        return f"{KEY_MODES[mode]} {p[0]}"
    if 64 <= mode < 128:
        return f"script slot {mode - 64} args {bytes(p).hex(':')}"
    if mode == 240:
        return f"script (240) args {bytes(p).hex(':')}"
    return f"{KEY_MODES.get(mode, f'mode 0x{mode:02x}')} {bytes(p).hex(':')}"


def describe_light_layer(l):
    eff = EFFECT_NAME.get(l[0] & 0x0F, f"effect{l[0] & 0x0F}")
    return f"{eff:<9} #{l[4]:02x}{l[5]:02x}{l[6]:02x} trig={l[1]} on={l[2]} off={l[3]}"


def layer_slice(layer):
    if not 0 <= layer < LAYERS:
        raise SystemExit(f"layer must be 0..{LAYERS - 1}")
    o = 16 + 8 * layer
    return slice(o, o + 8)

# --------------------------------------------------------------------------- scripts
# Sayo script VM (SayoDevice manual, script.md). Operands little-endian.

SCRIPT_OPS = {  # mnemonic: (opcode, operand kind)
    "END": (0x00, None), "NOP": (0x01, None), "EXIT": (0xFF, None), "RES": (0xFE, None),
    "PRESS_SK": (0x10, "mod"), "PRESS_GK": (0x11, "key"), "PRESS_MK": (0x12, "u8"),
    "PRESS_MU": (0x13, "u8"), "RELEASE_SK": (0x18, "mod"), "RELEASE_GK": (0x19, "key"),
    "RELEASE_MK": (0x1A, "u8"), "RELEASE_MU": (0x1B, "u8"), "SLEEP": (None, "sleep"),
    "MO_XYZ": (0x21, "axis"), "LED_CTRL": (0xE0, "u8"), "LED_COL": (0xE1, "rgb"),
    "WAIT_IF_RELEASE": (0xF9, None), "WAIT_IF_PRESS": (0xFA, None),
    "EXIT_IF_RELEASE": (0xFB, None), "EXIT_IF_PRESS": (0xFC, None), "MODE_JOG": (0xF8, None),
    "JMP_TO_SCRIPT": (0xF5, "u8"),
}
SHIFTED = dict(zip('!@#$%^&*()_+{}|:"~<>?', '1234567890-=[]\\;\'`,./'))


def _num(t):
    return int(t, 0)


def _type_text(text, delay):
    out = bytearray()
    for ch in text:
        shift = False
        if ch == "\n":
            key = "enter"
        elif ch == " ":
            key = "space"
        elif ch.isupper():
            key, shift = ch.lower(), True
        elif ch in SHIFTED:
            key, shift = SHIFTED[ch], True
        else:
            key = ch
        if key not in HID:
            raise SystemExit(f"can't type {ch!r} in a script")
        if shift:
            out += bytes((0x10, 0x02))
        out += bytes((0x11, HID[key], 0x06, delay, 0x19, HID[key], 0x06, delay))
        if shift:
            out += bytes((0x18, 0x02))
    return out


def assemble(src):
    """Assemble ';'/newline separated statements. Extras: TYPE "text" [delay_ms],
    raw hex bytes via DB 11 04 ..., SLEEP n (picks SLEEP or SLEEP_U16)."""
    import shlex
    code = bytearray()
    last = None
    for stmt in src.replace("\n", ";").split(";"):
        # comment = '#' at the start or followed by a space, so LED_COL #rrggbb still works
        stmt = re.sub(r"(^|\s)#(\s.*)?$", "", stmt).strip()
        if not stmt:
            continue
        tok = shlex.split(stmt)
        op, args = tok[0].upper(), tok[1:]
        last = op
        if op == "TYPE":
            code += _type_text(args[0], _num(args[1]) if len(args) > 1 else 15)
            continue
        if op == "DB":
            code += bytes(_num(a) if a.startswith("0x") else int(a, 16) for a in args)
            continue
        if op not in SCRIPT_OPS:
            raise SystemExit(f"unknown script op {op!r}; known: TYPE DB {' '.join(SCRIPT_OPS)}")
        opc, kind = SCRIPT_OPS[op]
        if kind is None:
            code.append(opc)
        elif kind == "sleep":
            ms = _num(args[0])
            code += bytes((0x06, ms)) if ms < 256 else bytes((0x0D,)) + struct.pack("<H", ms)
        elif kind == "key":
            a = args[0].lower()
            code += bytes((opc, HID[a] if a in HID else _num(a)))
        elif kind == "mod":
            m = 0
            for part in args[0].lower().split("|"):
                m |= MODS[part] if part in MODS else _num(part)
            code += bytes((opc, m))
        elif kind == "u8":
            code += bytes((opc, _num(args[0]) & 0xFF))
        elif kind == "axis":
            code += bytes((opc, _num(args[0]), _num(args[1]) & 0xFF))
        elif kind == "rgb":
            code += bytes((opc,)) + bytes.fromhex(args[0].lstrip("#"))
    if last not in ("EXIT", "END"):
        code.append(0xFF)  # always terminate (checks the last op, not the last byte)
    return bytes(code)

# --------------------------------------------------------------------------- commands


def cmd_info(s, a):
    print("transport:", s.t.desc)
    try:
        d = s.exchange(CMD_INFO, check=False)
        print("info raw: ", d.hex(" "))
        if len(d) >= 4:
            m, v = struct.unpack_from("<HH", d)
            print(f"model 0x{m:04x}  firmware 0x{v:04x}")
    except DeviceError as e:
        print("info:", e)
    try:
        d = s.exchange(CMD_NAME, check=False)
        print("name:", d.decode("utf-16-le", "replace").split("\0")[0])
    except DeviceError as e:
        print("name:", e)
    print("keys:", s.count_keys())


def cmd_dump(s, a):
    n = s.count_keys()
    pwds = s.passwords()
    for k in range(n):
        kr, lr = s.read_record(CMD_KEY, k), None
        try:
            lr = s.read_record(CMD_LIGHT, k)
        except DeviceError:
            pass
        print(f"key {k}")
        if a.raw:
            print("   key  ", kr.hex(" "))
            if lr:
                print("   light", lr.hex(" "))
        for L in range(LAYERS if a.all_layers else 1):
            line = f"   L{L}  {describe_key_layer(kr[layer_slice(L)], pwds):<34}"
            if lr:
                line += describe_light_layer(lr[layer_slice(L)])
            print(line)


def cmd_backup(s, a):
    out = {"device": s.t.desc, "keys": {}, "lights": {}, "passwords": {}, "scripts": {}}
    for k in range(s.count_keys()):
        out["keys"][k] = s.read_record(CMD_KEY, k).hex()
        try:
            out["lights"][k] = s.read_record(CMD_LIGHT, k).hex()
        except DeviceError:
            pass
    for i in range(len(s.passwords())):
        out["passwords"][i] = s.read_record(CMD_PASSWORD, i, PWD_LEN).hex()
    for i in range(s.script_slots()):
        out["scripts"][i] = s.read_script(i).rstrip(b"\0").hex()  # trailing zeros implied
    with open(a.file, "w") as f:
        json.dump(out, f, indent=1)
    print(f"saved {len(out['keys'])} key, {len(out['lights'])} light, "
          f"{len(out['passwords'])} text-slot and {len(out['scripts'])} script-slot "
          f"records to {a.file}")


def cmd_restore(s, a):
    with open(a.file) as f:
        data = json.load(f)
    for name, cmd in (("keys", CMD_KEY), ("lights", CMD_LIGHT)):
        for k, h in data.get(name, {}).items():
            rec = bytearray.fromhex(h)
            if s.read_record(cmd, int(k)) != rec:
                s.write_record(cmd, int(k), rec)
                print(f"restored {name[:-1]} {k}")
    for k, h in data.get("passwords", {}).items():
        rec = bytearray.fromhex(h)
        if s.read_record(CMD_PASSWORD, int(k), PWD_LEN) != rec:
            s.write_password_raw(int(k), rec)
            print(f"restored text slot {k}")
    for k, h in data.get("scripts", {}).items():
        code = bytes.fromhex(h)
        if s.read_script(int(k)).rstrip(b"\0") != code:
            s.write_script(int(k), code.ljust(s.script_size(int(k)), b"\0"))
            print(f"restored script slot {k}")
    if not ("passwords" in data or "scripts" in data):
        print("note: this backup has no text/script slots; those were left as they are")
    finish(s, a)


def slot_users(s, kind, slot):
    """(key, layer) pairs whose binding points at text or script slot `slot`."""
    users = []
    for k in range(s.count_keys()):
        rec = s.read_record(CMD_KEY, k)
        for L in range(LAYERS):
            l = rec[layer_slice(L)]
            if (kind == "text" and l[0] == 8 and l[4] == slot) or \
               (kind == "script" and l[0] == 64 + slot):
                users.append((k, L))
    return users


def cmd_clear_slot(s, a):
    users = slot_users(s, a.kind, a.slot)
    if users:
        where = ", ".join(f"key {k} layer {L}" for k, L in users)
        if not a.force:
            raise SystemExit(f"{a.kind} slot {a.slot} is still used by {where}.\n"
                             f"Rebind those keys first (e.g. `set-key K 1`), "
                             f"or pass --force to clear it anyway.")
        print(f"warning: {where} still point(s) at this slot and will do nothing")
    if a.kind == "text":
        s.write_password_raw(a.slot, b"")
    else:
        s.write_script(a.slot, bytes(s.script_size(a.slot)))
    print(f"{a.kind} slot {a.slot} cleared")
    finish(s, a)


def finish(s, a):
    if a.no_save:
        print("written to RAM only (not saved; lost on unplug)")
        return
    s.save()
    print("saved to flash")


def cmd_set_key(s, a):
    mask, usage = parse_combo(a.combo)
    rec = s.read_record(CMD_KEY, a.key)
    sl = layer_slice(a.layer)
    layer = bytearray(rec[sl])
    layer[0] = 0x00
    layer[4:8] = bytes((mask, usage, 0, 0))
    rec[sl] = layer
    s.write_record(CMD_KEY, a.key, rec)
    print(f"key {a.key} layer {a.layer} -> {combo_name(mask, usage)}")
    finish(s, a)


def cmd_set_layer(s, a):
    rec = s.read_record(CMD_KEY, a.key)
    sl = layer_slice(a.layer)
    layer_slice(a.target)
    layer = bytearray(rec[sl])
    layer[0] = 0x80
    layer[4:8] = bytes((a.target, 0, 0, 0))
    rec[sl] = layer
    s.write_record(CMD_KEY, a.key, rec)
    print(f"key {a.key} layer {a.layer} -> switch to Fn layer {a.target}")
    finish(s, a)


def cmd_set_raw(s, a):
    vals = [int(x, 16) for x in a.bytes.replace(" ", ":").split(":") if x]
    if len(vals) not in (5, 8):
        raise SystemExit("give MODE:P0:P1:P2:P3 (5 bytes) or all 8 layer bytes")
    cmd = CMD_LIGHT if a.light else CMD_KEY
    rec = s.read_record(cmd, a.key)
    sl = layer_slice(a.layer)
    layer = bytearray(rec[sl])
    if len(vals) == 5:
        layer[0] = vals[0]
        layer[4:8] = bytes(vals[1:])
    else:
        layer[:] = bytes(vals)
    rec[sl] = layer
    s.write_record(cmd, a.key, rec)
    print(f"{'light' if a.light else 'key'} {a.key} layer {a.layer} -> {layer.hex(':')}")
    finish(s, a)


def cmd_set_color(s, a):
    c = a.color.lstrip("#")
    if len(c) != 6:
        raise SystemExit("color must be #rrggbb")
    rgb = bytes.fromhex(c)
    keys = range(s.count_keys()) if a.key == "all" else [int(a.key)]
    for k in keys:
        rec = s.read_record(CMD_LIGHT, k)
        sl = layer_slice(a.layer)
        layer = bytearray(rec[sl])
        if a.effect:
            layer[0] = (layer[0] & 0xF0) | EFFECTS[a.effect]
        if a.trigger:
            layer[1] = TRIGGERS[a.trigger]
        layer[4:7] = rgb
        rec[sl] = layer
        s.write_record(CMD_LIGHT, k, rec)
        print(f"key {k} layer {a.layer} light -> {describe_light_layer(layer)}")
    finish(s, a)


def cmd_passwords(s, a):
    for i, p in enumerate(s.passwords()):
        print(f"slot {i:2}: {p!r}" if p else f"slot {i:2}: (empty)")


def cmd_set_password(s, a):
    s.set_password(a.slot, a.text)
    print(f"password slot {a.slot} -> {a.text!r}")
    finish(s, a)


def cmd_set_text(s, a):
    """Make a key type a string: store it in a password slot + key mode 8."""
    pwds = s.passwords()
    slot = a.slot
    if slot is None:
        slot = pwds.index(a.text) if a.text in pwds else (pwds.index("") if "" in pwds else None)
        if slot is None:
            raise SystemExit("all password slots are used; pick one with --slot")
    if pwds[slot] != a.text:
        s.set_password(slot, a.text)
    after = 0
    if a.then:
        mask, after = parse_combo(a.then)
        if mask:
            raise SystemExit("--then takes a single key, e.g. enter or tab")
    rec = s.read_record(CMD_KEY, a.key)
    sl = layer_slice(a.layer)
    layer = bytearray(rec[sl])
    layer[0] = 0x08
    layer[4:8] = bytes((slot, after, a.interval, 0))
    rec[sl] = layer
    s.write_record(CMD_KEY, a.key, rec)
    print(f"key {a.key} layer {a.layer} -> types {a.text!r} (password slot {slot})"
          + (f" then {a.then}" if a.then else ""))
    finish(s, a)


def cmd_scripts(s, a):
    for slot in range(s.script_slots()):
        code = s.read_script(slot).rstrip(b"\0")
        print(f"slot {slot}: " + (f"{len(code)} bytes  {code[:48].hex(' ')}"
                                   f"{' ...' if len(code) > 48 else ''}" if code else "(empty)"))


def cmd_set_script(s, a):
    src = open(a.source).read() if a.file else a.source
    code = assemble(src)
    old = s.read_script(a.slot)
    s.write_script(a.slot, code + bytes(max(0, len(old.rstrip(b"\0")) - len(code))))
    print(f"script slot {a.slot}: {len(code)} bytes  {code.hex(' ')}")
    finish(s, a)


def cmd_bind_script(s, a):
    args = [int(x, 0) for x in a.args.split(",")] if a.args else [0, 0, 0, 0]
    if len(args) != 4:
        raise SystemExit("--args takes four comma-separated bytes")
    rec = s.read_record(CMD_KEY, a.key)
    sl = layer_slice(a.layer)
    layer = bytearray(rec[sl])
    layer[0] = 64 + a.slot
    layer[4:8] = bytes(args)
    rec[sl] = layer
    s.write_record(CMD_KEY, a.key, rec)
    print(f"key {a.key} layer {a.layer} -> run script slot {a.slot} (mode {64 + a.slot})")
    finish(s, a)


def cmd_save(s, a):
    s.save()
    print("saved to flash")


def cmd_send(s, a):
    op = int(a.opcode, 0)
    if op in DANGEROUS and not a.force:
        raise SystemExit(f"opcode 0x{op:02x} is {DANGEROUS[op]}; refusing without --force")
    payload = bytes.fromhex(a.payload) if a.payload else b""
    d = s.exchange(int(a.opcode, 0), a.index, payload, check=False)
    print(d.hex(" "))

# --------------------------------------------------------------------------- listen


EVIOCGRAB = 0x40044590


HS_MODS = {"ctrl": "ctrl", "rctrl": "ctrl", "shift": "shift", "rshift": "shift",
           "alt": "alt", "ralt": "alt", "gui": "cmd", "rgui": "cmd"}


def cmd_export_hammerspoon(a):
    """Print Hammerspoon Lua binding the same combos -> shell commands (macOS)."""
    with open(a.config) as f:
        cfg = json.load(f)
    print("-- generated by sayo.py; paste into ~/.hammerspoon/init.lua and Reload Config")
    for combo, cmd in cfg.items():
        parts = normalize_combo(combo).split("+")
        mods = sorted({HS_MODS[p] for p in parts if p in HS_MODS})
        key = [p for p in parts if p not in HS_MODS][0]
        print(f'hs.hotkey.bind({{{", ".join(json.dumps(m) for m in mods)}}}, '
              f'{json.dumps(key)}, function() hs.task.new("/bin/sh", nil, '
              f'{{"-c", {json.dumps(cmd)}}}):start() end)')


def cmd_listen(a):
    """Run shell commands when the pad sends configured key combos."""
    if not sys.platform.startswith("linux"):
        raise SystemExit("`listen` uses Linux evdev. On macOS run "
                         "`sayo.py export-hammerspoon MAP.json` instead.")
    with open(a.config) as f:
        cfg = {normalize_combo(k): v for k, v in json.load(f).items()}
    nodes = glob.glob("/dev/input/by-id/usb-SayoDevice*-event-kbd")
    if not nodes:
        raise SystemExit("SayoDevice keyboard event node not found")
    try:
        fd = os.open(nodes[0], os.O_RDONLY)
    except PermissionError:
        raise SystemExit(f"permission denied on {nodes[0]} (add yourself to group 'input' "
                         "or extend the udev rule)")
    if not a.no_grab:
        fcntl.ioctl(fd, EVIOCGRAB, 1)  # keystrokes from the pad go only to us
    print(f"listening on {nodes[0]}; bindings: {', '.join(cfg)}")
    held = set()
    ev = struct.Struct("llHHi")
    while True:
        data = os.read(fd, ev.size * 64)
        for off in range(0, len(data), ev.size):
            _, _, typ, code, val = ev.unpack_from(data, off)
            if typ != 1:  # EV_KEY
                continue
            if code in EV_MODS:
                (held.add if val else held.discard)(EV_MODS[code])
                continue
            if val != 1 or code not in EV_KEYS:
                continue
            combo = "+".join([m for m in MOD_ORDER if m in held] + [EV_KEYS[code]])
            cmd = cfg.get(combo)
            print(f"{combo}: {cmd or '(unbound)'}", flush=True)
            if cmd:
                subprocess.Popen(cmd, shell=True, start_new_session=True)

# --------------------------------------------------------------------------- main


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0],
                                formatter_class=argparse.RawDescriptionHelpFormatter,
                                epilog="Run `%(prog)s backup before.json` before writing.")
    p.add_argument("--debug", action="store_true", help="print raw frames")
    p.add_argument("--hidapi", action="store_true",
                   help="use hidapi even on Linux (default on macOS/Windows)")
    sub = p.add_subparsers(dest="cmd", required=True)

    sub.add_parser("info", help="device info and key count")
    d = sub.add_parser("dump", help="show key bindings and lighting")
    d.add_argument("--all-layers", action="store_true")
    d.add_argument("--raw", action="store_true", help="also print raw record bytes")
    x = sub.add_parser("backup", help="save keys, lights, text and script slots to JSON")
    x.add_argument("file")
    x = sub.add_parser("restore", help="write a backup JSON back to the device")
    x.add_argument("file")
    x.add_argument("--no-save", action="store_true", help="don't commit to flash")
    x = sub.add_parser("clear-slot", help="empty a text (password) or script slot")
    x.add_argument("kind", choices=("text", "script"))
    x.add_argument("slot", type=int)
    x.add_argument("--force", action="store_true", help="clear even if a key still uses it")
    x.add_argument("--no-save", action="store_true", help="don't commit to flash")
    sub.add_parser("save", help="commit current settings to flash")
    sub.add_parser("passwords", help="list the stored text/password slots")
    sub.add_parser("scripts", help="list on-device script slots")
    x = sub.add_parser("set-script", help='assemble + upload a script, e.g. \'TYPE "hi"; EXIT\'')
    x.add_argument("slot", type=int)
    x.add_argument("source", help="script text, or a file with --file")
    x.add_argument("--file", action="store_true")
    x.add_argument("--no-save", action="store_true")

    def writer(name, help_):
        x = sub.add_parser(name, help=help_)
        x.add_argument("key", help="key index (see `dump`)")
        x.add_argument("--layer", type=int, default=0, help="Fn layer 0-4 (default 0)")
        x.add_argument("--no-save", action="store_true", help="don't commit to flash")
        return x

    x = writer("set-key", "bind a key to a key combo, e.g. ctrl+shift+f13")
    x.add_argument("combo")
    x = writer("set-text", "make a key type a string (4-32 ASCII chars)")
    x.add_argument("text")
    x.add_argument("--slot", type=int, help="password slot 0-15 (default: first free)")
    x.add_argument("--then", help="key to press after the text, e.g. enter or tab")
    x.add_argument("--interval", type=int, default=0, help="delay between chars (0-255)")
    x = sub.add_parser("set-password", help="store text in a password slot")
    x.add_argument("slot", type=int)
    x.add_argument("text")
    x.add_argument("--no-save", action="store_true")
    x = writer("bind-script", "make a key run an on-device script slot")
    x.add_argument("slot", type=int)
    x.add_argument("--args", help="four bytes passed to the script, e.g. 1,0,0,0")
    x = writer("set-layer", "make a key switch to another Fn layer")
    x.add_argument("target", type=int)
    x = writer("set-raw", "write raw layer bytes MODE:P0:P1:P2:P3 (or 8 bytes)")
    x.add_argument("bytes")
    x.add_argument("--light", action="store_true", help="write the light record instead")
    x = writer("set-color", "set a key's LED colour (key may be 'all')")
    x.add_argument("color", help="#rrggbb")
    x.add_argument("--effect", choices=EFFECTS)
    x.add_argument("--trigger", choices=TRIGGERS)
    x = sub.add_parser("send", help="send a raw command (expert): send 0x00 0 [hexpayload]")
    x.add_argument("opcode")
    x.add_argument("index", type=int)
    x.add_argument("payload", nargs="?")
    x.add_argument("--force", action="store_true", help="allow dangerous opcodes")
    x = sub.add_parser("export-hammerspoon",
                       help="print Hammerspoon Lua for a listen JSON map (macOS)")
    x.add_argument("config")
    x = sub.add_parser("listen", help="run shell commands on key combos from a JSON map")
    x.add_argument("config", help='JSON like {"ctrl+f13": "notify-send hi"}')
    x.add_argument("--no-grab", action="store_true",
                   help="don't grab the pad (its keys also reach other apps)")

    a = p.parse_args()
    if a.cmd == "listen":
        return cmd_listen(a)
    if a.cmd == "export-hammerspoon":
        return cmd_export_hammerspoon(a)
    for attr in ("key",):
        if hasattr(a, attr) and a.key != "all":
            a.key = int(a.key)
    s = Sayo(debug=a.debug, hidapi=a.hidapi)
    try:
        {"info": cmd_info, "dump": cmd_dump, "backup": cmd_backup, "restore": cmd_restore,
         "save": cmd_save, "set-key": cmd_set_key, "set-layer": cmd_set_layer,
         "set-raw": cmd_set_raw, "set-color": cmd_set_color, "send": cmd_send,
         "passwords": cmd_passwords, "set-password": cmd_set_password,
         "set-text": cmd_set_text, "scripts": cmd_scripts, "set-script": cmd_set_script,
         "bind-script": cmd_bind_script, "clear-slot": cmd_clear_slot}[a.cmd](s, a)
    except DeviceError as e:
        raise SystemExit(f"device error: {e}")
    finally:
        s.close()


if __name__ == "__main__":
    main()
