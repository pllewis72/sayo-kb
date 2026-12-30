#!/usr/bin/env python3
"""
sayo_secure.py - keep the text slots of a SayoDevice macropad encrypted.

A companion to sayo.py (which it imports for all USB/protocol work). Secrets are encrypted in
memory with a key read from ~/.sayo_key, and the pad's text slots only ever hold the
base64-encoded ciphertext. Without the key file the slots can't be read.

    python3 sayo_secure.py keygen              # once: create ~/.sayo_key
    python3 sayo_secure.py set 0               # prompts for the secret, stores it from slot 0
    python3 sayo_secure.py list                # what's stored (secrets hidden)
    python3 sayo_secure.py show 0              # print the secret
    python3 sayo_secure.py copy 0              # put it on the clipboard
    python3 sayo_secure.py clear 0             # erase it

Note: the pad itself can't decrypt, so a key bound to one of these slots (sayo.py set-text)
would type the base64 text, not the secret.

Encryption (standard library only, since Python has no built-in cipher):
  * two sub-keys derived from the 32-byte key with HMAC-SHA256 (one to encrypt, one to MAC)
  * keystream = HMAC-SHA256(enc_key, nonce || counter), XORed with the UTF-8 text
  * tag = HMAC-SHA256(mac_key, header || nonce || ciphertext), truncated to 16 bytes
    (encrypt-then-MAC: a wrong key or modified slots are detected, never mis-decrypted)
  * a fresh random 16-byte nonce for every write
Record: b"SY" | version 1 | total length | nonce (16) | ciphertext | tag (16), base64-encoded
and split into 32-character pieces over consecutive text slots.
"""

import argparse
import base64
import binascii
import getpass
import hashlib
import hmac
import os
import secrets
import shutil
import stat
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import sayo  # noqa: E402

KEY_FILE = os.environ.get("SAYO_KEY_FILE", os.path.expanduser("~/.sayo_key"))
KEY_LEN = 32
MAGIC = b"SY"
VERSION = 1
NONCE_LEN = 16
TAG_LEN = 16
HEADER_LEN = 4
OVERHEAD = HEADER_LEN + NONCE_LEN + TAG_LEN      # 36 bytes
MAX_BLOB = 255                                    # length must fit in one header byte
MAX_TEXT = MAX_BLOB - OVERHEAD                    # 219 bytes of UTF-8
CHUNK = sayo.PWD_LEN                              # 32 base64 characters per text slot


# ------------------------------------------------------------------------------- key file

def keygen(path=KEY_FILE, force=False):
    """Create a new random key. An existing key is never overwritten: with force it's moved
    aside, because secrets encrypted with it can only be read with it."""
    if os.path.exists(path):
        if not force:
            raise SystemExit(
                f"{path} already exists. Secrets stored with it can only be read with it.\n"
                "Use --force to replace it (the old key is kept as a .bak file).")
        backup = f"{path}.bak-{time.strftime('%Y%m%d-%H%M%S')}"
        os.rename(path, backup)
        print(f"moved the old key to {backup}")
    key = secrets.token_bytes(KEY_LEN)
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(base64.b64encode(key).decode() + "\n")
    print(f"created {path} (readable only by you). Back it up somewhere safe: "
          "without it, the encrypted text slots can't be read.")


def load_key(path=KEY_FILE, required=True):
    """The key, or None if the file doesn't exist and it isn't required."""
    try:
        st = os.stat(path)
    except FileNotFoundError:
        if required:
            raise SystemExit(f"no key file at {path}. Create one with: sayo_secure.py keygen")
        return None
    if st.st_mode & (stat.S_IRWXG | stat.S_IRWXO):
        raise SystemExit(f"{path} is readable by other users; fix it with: chmod 600 {path}")
    if hasattr(os, "getuid") and st.st_uid != os.getuid():
        raise SystemExit(f"{path} belongs to another user")
    with open(path) as f:
        text = f.read().strip()
    try:
        key = base64.b64decode(text, validate=True)
    except binascii.Error:
        key = b""
    if len(key) != KEY_LEN:
        raise SystemExit(f"{path} isn't a valid key file (expected {KEY_LEN} base64-encoded bytes)")
    return key


# ------------------------------------------------------------------------------- crypto

def _subkeys(key):
    enc = hmac.new(key, b"sayo-secure v1 encrypt", hashlib.sha256).digest()
    mac = hmac.new(key, b"sayo-secure v1 authenticate", hashlib.sha256).digest()
    return enc, mac


def _keystream(enc_key, nonce, n):
    out = bytearray()
    counter = 0
    while len(out) < n:
        out += hmac.new(enc_key, nonce + counter.to_bytes(4, "big"), hashlib.sha256).digest()
        counter += 1
    return bytes(out[:n])


def _xor(a, b):
    return bytes(x ^ y for x, y in zip(a, b))


def encrypt(key, text):
    plain = text.encode("utf-8")
    if not plain:
        raise SystemExit("nothing to store")
    if len(plain) > MAX_TEXT:
        raise SystemExit(f"text is {len(plain)} bytes; at most {MAX_TEXT} fit in one record")
    enc_key, mac_key = _subkeys(key)
    nonce = secrets.token_bytes(NONCE_LEN)
    ct = _xor(plain, _keystream(enc_key, nonce, len(plain)))
    header = MAGIC + bytes((VERSION, OVERHEAD + len(plain)))
    tag = hmac.new(mac_key, header + nonce + ct, hashlib.sha256).digest()[:TAG_LEN]
    return header + nonce + ct + tag


class DecryptError(Exception):
    pass


def decrypt(key, blob):
    if len(blob) < OVERHEAD + 1 or blob[:2] != MAGIC or blob[2] != VERSION or blob[3] != len(blob):
        raise DecryptError("not a sayo_secure record")
    header, nonce = blob[:HEADER_LEN], blob[HEADER_LEN:HEADER_LEN + NONCE_LEN]
    ct, tag = blob[HEADER_LEN + NONCE_LEN:-TAG_LEN], blob[-TAG_LEN:]
    enc_key, mac_key = _subkeys(key)
    expected = hmac.new(mac_key, header + nonce + ct, hashlib.sha256).digest()[:TAG_LEN]
    if not hmac.compare_digest(tag, expected):
        raise DecryptError("wrong key, or the slots were changed")
    return _xor(ct, _keystream(enc_key, nonce, len(ct))).decode("utf-8")


# ------------------------------------------------------------------------------- slots

def _b64(s):
    try:
        return base64.b64decode(s, validate=True)
    except (binascii.Error, ValueError):
        return None


def slots_for_length(blob_len):
    b64_len = 4 * -(-blob_len // 3)
    return -(-b64_len // CHUNK)


def to_slots(blob):
    s = base64.b64encode(blob).decode("ascii")
    return [s[i:i + CHUNK] for i in range(0, len(s), CHUNK)]


def scan(texts):
    """Interpret the text slots. Returns one entry per slot:
    ("record", nslots, blob) at the first slot of an encrypted record,
    ("part", start) for its other slots, ("plain", text), ("empty",) or ("broken", reason)."""
    out = [None] * len(texts)
    i = 0
    while i < len(texts):
        t = texts[i]
        head = _b64(t) if t and len(t) % 4 == 0 else None
        if head and head[:3] == MAGIC + bytes((VERSION,)) and len(head) >= HEADER_LEN:
            n = slots_for_length(head[3])
            blob = _b64("".join(texts[i:i + n])) if i + n <= len(texts) else None
            if blob is not None and len(blob) == head[3]:
                out[i] = ("record", n, blob)
                for j in range(i + 1, i + n):
                    out[j] = ("part", i)
                i += n
                continue
            out[i] = ("broken", "incomplete record: later slots are missing or were changed")
        else:
            out[i] = ("plain", t) if t else ("empty",)
        i += 1
    return out


def key_users(s, slots):
    """Keys (key, layer) set to type one of these text slots (mode 8)."""
    users = []
    for k in range(s.count_keys()):
        rec = s.read_record(sayo.CMD_KEY, k)
        for L in range(sayo.LAYERS):
            layer = rec[sayo.layer_slice(L)]
            if layer[0] == 8 and layer[4] in slots:
                users.append((k, L))
    return users


def record_at(entries, slot):
    if not 0 <= slot < len(entries):
        raise SystemExit(f"slot must be 0-{len(entries) - 1}")
    e = entries[slot]
    if e[0] == "record":
        return e
    if e[0] == "part":
        raise SystemExit(f"slot {slot} is part of the secret stored at slot {e[1]}")
    if e[0] == "broken":
        raise SystemExit(f"slot {slot}: {e[1]}")
    raise SystemExit(f"slot {slot} holds no encrypted secret")


def read_secret(s, slot, key):
    entries = scan(s.passwords())
    _, _, blob = record_at(entries, slot)
    try:
        return decrypt(key, blob)
    except DecryptError as e:
        raise SystemExit(f"slot {slot}: can't decrypt ({e})")


# ------------------------------------------------------------------------------- commands

def cmd_keygen(a):
    keygen(force=a.force)


def cmd_list(s, a):
    key = load_key(required=False)
    if key is None:
        print(f"(no key file at {KEY_FILE}: encrypted slots can't be read)")
    texts = s.passwords()
    for i, e in enumerate(scan(texts)):
        kind = e[0]
        if kind == "record":
            span = f"slots {i}-{i + e[1] - 1}"
            if key is None:
                desc = "encrypted (unreadable without the key)"
            else:
                try:
                    text = decrypt(key, e[2])
                    desc = repr(text) if a.reveal else f"encrypted secret, {len(text)} characters"
                except DecryptError as err:
                    desc = f"encrypted, can't decrypt ({err})"
            print(f"slot {i:2}: {desc}  [{span}]")
        elif kind == "part":
            print(f"slot {i:2}: (part of slot {e[1]})")
        elif kind == "plain":
            print(f"slot {i:2}: plain text {e[1]!r}  (not encrypted)")
        elif kind == "broken":
            print(f"slot {i:2}: {e[1]}")
        else:
            print(f"slot {i:2}: (empty)")


def cmd_show(s, a):
    print(read_secret(s, a.slot, load_key()))


def cmd_copy(s, a):
    text = read_secret(s, a.slot, load_key())
    for cmd in (["pbcopy"], ["wl-copy"], ["xclip", "-selection", "clipboard"], ["xsel", "-ib"]):
        if shutil.which(cmd[0]):
            subprocess.run(cmd, input=text.encode("utf-8"), check=True)
            print(f"copied slot {a.slot} to the clipboard")
            return
    raise SystemExit("no clipboard tool found (pbcopy, wl-copy, xclip or xsel)")


def cmd_set(s, a):
    key = load_key()
    text = a.text
    if text is None:
        text = getpass.getpass("secret: ")
        if getpass.getpass("again:  ") != text:
            raise SystemExit("the two entries didn't match; nothing stored")
    blob = encrypt(key, text)
    pieces = to_slots(blob)
    texts = s.passwords()
    entries = scan(texts)
    target = range(a.slot, a.slot + len(pieces))
    if a.slot < 0 or target.stop > len(texts):
        raise SystemExit(f"needs {len(pieces)} slots from slot {a.slot}, but the pad has slots "
                         f"0-{len(texts) - 1}")
    # slots we may overwrite: empty ones, and an existing record that starts at a.slot
    old = entries[a.slot]
    replaceable = set()
    if old[0] == "record":
        replaceable = set(range(a.slot, a.slot + old[1]))
    clash = [i for i in target if entries[i][0] != "empty" and i not in replaceable]
    if clash and not a.force:
        raise SystemExit(f"this secret needs slots {target.start}-{target.stop - 1}, but slot(s) "
                         f"{', '.join(map(str, clash))} hold other data. Pick another slot, or "
                         "use --force to overwrite.")
    users = key_users(s, set(target))
    if users:
        where = ", ".join(f"key {k} layer {L}" for k, L in users)
        print(f"warning: {where} type(s) one of these slots, so pressing it would type "
              "the encrypted text")
    for i, piece in zip(target, pieces):
        s.write_password_raw(i, piece.encode("ascii"))
    for i in sorted(replaceable - set(target)):  # leftovers of a longer old secret
        s.write_password_raw(i, b"")
    if read_secret(s, a.slot, key) != text:  # read back from the pad and decrypt
        raise SystemExit("verification failed: the pad doesn't hold what was written")
    print(f"stored an encrypted secret ({len(text)} characters) in slots "
          f"{target.start}-{target.stop - 1}")
    sayo.finish(s, a)


def cmd_clear(s, a):
    entries = scan(s.passwords())
    if not 0 <= a.slot < len(entries):
        raise SystemExit(f"slot must be 0-{len(entries) - 1}")
    e = entries[a.slot]
    if e[0] == "part":
        raise SystemExit(f"slot {a.slot} is part of the secret stored at slot {e[1]}; clear that")
    slots = list(range(a.slot, a.slot + e[1])) if e[0] == "record" else [a.slot]
    for i in slots:
        s.write_password_raw(i, b"")
    print(f"cleared slot{'s' if len(slots) > 1 else ''} {slots[0]}"
          + (f"-{slots[-1]}" if len(slots) > 1 else ""))
    sayo.finish(s, a)


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[1].strip(),
                                formatter_class=argparse.RawDescriptionHelpFormatter,
                                epilog=f"Key file: {KEY_FILE} (override with SAYO_KEY_FILE). "
                                       "Everything else: use sayo.py.")
    p.add_argument("--debug", action="store_true", help="print raw frames")
    p.add_argument("--hidapi", action="store_true", help="use hidapi even on Linux")
    sub = p.add_subparsers(dest="cmd", required=True)
    x = sub.add_parser("keygen", help=f"create the key file {KEY_FILE}")
    x.add_argument("--force", action="store_true", help="replace an existing key (kept as .bak)")
    x = sub.add_parser("list", help="list the text slots (secrets hidden)")
    x.add_argument("--reveal", action="store_true", help="show the decrypted secrets")
    for name, help_ in (("show", "print a secret"), ("copy", "copy a secret to the clipboard")):
        x = sub.add_parser(name, help=help_)
        x.add_argument("slot", type=int, help="the slot the secret starts at (see list)")
    x = sub.add_parser("set", help="encrypt and store a secret, starting at SLOT")
    x.add_argument("slot", type=int)
    x.add_argument("text", nargs="?", help="the secret (omit to be prompted, which keeps it "
                                           "out of your shell history)")
    x.add_argument("--force", action="store_true", help="overwrite slots holding other data")
    x.add_argument("--no-save", action="store_true", help="don't commit to flash")
    x = sub.add_parser("clear", help="erase the secret (or plain text) at SLOT")
    x.add_argument("slot", type=int)
    x.add_argument("--no-save", action="store_true", help="don't commit to flash")
    a = p.parse_args()

    if a.cmd == "keygen":
        return cmd_keygen(a)
    s = sayo.Sayo(debug=a.debug, hidapi=a.hidapi)
    try:
        {"list": cmd_list, "show": cmd_show, "copy": cmd_copy, "set": cmd_set,
         "clear": cmd_clear}[a.cmd](s, a)
    except sayo.DeviceError as e:
        raise SystemExit(f"device error: {e}")
    finally:
        s.close()


if __name__ == "__main__":
    main()
