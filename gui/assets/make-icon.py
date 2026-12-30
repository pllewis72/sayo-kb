#!/usr/bin/env python3
"""Draw the app icon (assets/icon.png, 1024x1024): a 2x3 keypad with coloured keys.
Standard library only. Run: python3 assets/make-icon.py"""
import os, struct, zlib

N = 1024
px = bytearray(N * N * 4)  # RGBA, transparent


def rrect(x0, y0, x1, y1, r, color):
    """Antialiased rounded rectangle blended over the image."""
    cr, cg, cb = color
    for y in range(max(0, int(y0) - 1), min(N, int(y1) + 2)):
        for x in range(max(0, int(x0) - 1), min(N, int(x1) + 2)):
            # signed distance from the pixel centre to the rounded rectangle
            px_, py_ = x + 0.5, y + 0.5
            dx = max(x0 + r - px_, 0, px_ - (x1 - r))
            dy = max(y0 + r - py_, 0, py_ - (y1 - r))
            d = (dx * dx + dy * dy) ** 0.5 - r
            a = min(1.0, max(0.0, 0.5 - d))
            if a <= 0:
                continue
            i = (y * N + x) * 4
            ba = px[i + 3] / 255
            oa = a + ba * (1 - a)
            for c, v in enumerate((cr, cg, cb)):
                px[i + c] = round((v * a + px[i + c] * ba * (1 - a)) / oa) if oa else 0
            px[i + 3] = round(oa * 255)


# macOS icon grid: the body sits inside ~824 px with a margin
m = 100
rrect(m, m + 70, N - m, N - m - 70, 150, (0x26, 0x2a, 0x31))         # pad body
rrect(m + 6, m + 76, N - m - 6, N - m - 76, 146, (0x30, 0x35, 0x3e))  # top face
colors = [(0x00, 0x99, 0xff), (0x00, 0xcc, 0x66), (0xff, 0x88, 0x00),
          (0x5a, 0x60, 0x6b), (0x5a, 0x60, 0x6b), (0xcc, 0x33, 0xff)]
key, gap = 220, 34
gx = (N - 3 * key - 2 * gap) / 2
gy = (N - 2 * key - gap) / 2
for i, c in enumerate(colors):
    x = gx + (i % 3) * (key + gap)
    y = gy + (i // 3) * (key + gap)
    rrect(x, y + 10, x + key, y + key + 10, 46, tuple(v // 3 for v in c))  # key shadow
    rrect(x, y, x + key, y + key, 46, c)

raw = b"".join(b"\0" + bytes(px[y * N * 4:(y + 1) * N * 4]) for y in range(N))


def chunk(t, d):
    return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)


png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", N, N, 8, 6, 0, 0, 0))
       + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))
out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "icon.png")
with open(out, "wb") as f:
    f.write(png)
print("wrote", out)
