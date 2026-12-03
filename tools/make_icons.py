#!/usr/bin/env python3
"""Generate Unlisted's app icons without any third-party imaging library.

Draws the logo in assets/brand/unlisted.svg: a black rounded square holding a
list of two light bars with a blue play mark where the middle bar would be.
Writes the PNG sizes, a multi-size .ico and an .icns.
"""

import os
import struct
import zlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ICONS = os.path.join(ROOT, "icons")

# The logo's own units: a 1024 square, as in assets/brand/unlisted.svg.
TILE = (0, 0, 0)
EDGE = (43, 44, 49)
BAR = (232, 232, 234)
PLAY = (52, 107, 241)
RADIUS = 288
BARS = [(154, 276, 870, 390), (154, 634, 870, 748)]
TRIANGLE = [(158, 440), (346, 512), (158, 584)]


def _inside_rounded(x, y, left, top, right, bottom, radius):
    if x < left or y < top or x > right or y > bottom:
        return False
    cx = min(max(x, left + radius), right - radius)
    cy = min(max(y, top + radius), bottom - radius)
    return (x - cx) ** 2 + (y - cy) ** 2 <= radius ** 2


def _inside_triangle(x, y):
    (ax, ay), (bx, by), (cx, cy) = TRIANGLE
    d1 = (x - bx) * (ay - by) - (ax - bx) * (y - by)
    d2 = (x - cx) * (by - cy) - (bx - cx) * (y - cy)
    d3 = (x - ax) * (cy - ay) - (cx - ax) * (y - ay)
    has_neg = d1 < 0 or d2 < 0 or d3 < 0
    has_pos = d1 > 0 or d2 > 0 or d3 > 0
    return not (has_neg and has_pos)


def _sample(x, y):
    """The colour at a point in logo units, or None outside the tile."""
    if not _inside_rounded(x, y, 0, 0, 1024, 1024, RADIUS):
        return None
    for left, top, right, bottom in BARS:
        if _inside_rounded(x, y, left, top, right, bottom, (bottom - top) / 2):
            return BAR
    if _inside_triangle(x, y):
        return PLAY
    # A hairline edge, so the black tile still shows on a black taskbar.
    if not _inside_rounded(x, y, 6, 6, 1018, 1018, RADIUS - 6):
        return EDGE
    return TILE


def render(size, supersample=4):
    scale = 1024.0 / size
    total = supersample * supersample
    rows = []
    for py in range(size):
        row = []
        for px in range(size):
            r = g = b = hits = 0
            for sy in range(supersample):
                for sx in range(supersample):
                    colour = _sample((px + (sx + 0.5) / supersample) * scale, (py + (sy + 0.5) / supersample) * scale)
                    if colour is None:
                        continue
                    hits += 1
                    r += colour[0]
                    g += colour[1]
                    b += colour[2]
            if hits == 0:
                row.append((0, 0, 0, 0))
            else:
                row.append((r // hits, g // hits, b // hits, round(255 * hits / total)))
        rows.append(row)
    return rows


def write_png(path, size, rows):
    raw = bytearray()
    for row in rows:
        raw.append(0)
        for px in row:
            raw.extend(px)

    def chunk(kind, data):
        out = struct.pack(">I", len(data)) + kind + data
        return out + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + chunk(b"IEND", b"")
    )
    with open(path, "wb") as fh:
        fh.write(png)


def write_ico(path, images):
    """Vista-style .ico holding PNG-compressed images, one per (size, bytes)."""
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = b""
    for size, data in images:
        side = 0 if size >= 256 else size
        entries += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    with open(path, "wb") as fh:
        fh.write(header + entries + b"".join(data for _, data in images))


def write_icns(path, files):
    """ICNS with modern PNG element types, built from generated PNGs."""
    mapping = [
        (b"icp4", 16),
        (b"icp5", 32),
        (b"icp6", 64),
        (b"ic07", 128),
        (b"ic08", 256),
        (b"ic09", 512),
        (b"ic10", 1024),
        (b"ic11", 32),
        (b"ic12", 64),
        (b"ic13", 256),
        (b"ic14", 512),
    ]
    body = b""
    for kind, size in mapping:
        data = files[size]
        body += kind + struct.pack(">I", len(data) + 8) + data
    with open(path, "wb") as fh:
        fh.write(b"icns" + struct.pack(">I", len(body) + 8) + body)


def main():
    os.makedirs(ICONS, exist_ok=True)
    sizes = [16, 32, 48, 64, 128, 256, 512, 1024]
    blobs = {}
    for size in sizes:
        rows = render(size, supersample=4 if size <= 256 else 2)
        blobs[size] = None
        tmp = os.path.join(ICONS, "icon_%d.png" % size)
        write_png(tmp, size, rows)
        with open(tmp, "rb") as fh:
            blobs[size] = fh.read()
        os.remove(tmp)
        write_png(os.path.join(ICONS, "%dx%d.png" % (size, size)), size, rows)

    write_png(os.path.join(ICONS, "icon.png"), 1024, render(1024, supersample=2))
    write_ico(os.path.join(ICONS, "icon.ico"), [(size, blobs[size]) for size in (16, 32, 48, 64, 256)])
    write_icns(os.path.join(ICONS, "icon.icns"), blobs)
    # Tauri's conventional names.
    write_png(os.path.join(ICONS, "32x32.png"), 32, render(32))
    write_png(os.path.join(ICONS, "128x128.png"), 128, render(128))
    write_png(os.path.join(ICONS, "128x128@2x.png"), 256, render(256))
    print("icons written to", ICONS)


if __name__ == "__main__":
    main()
