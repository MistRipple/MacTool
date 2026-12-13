#!/usr/bin/env python3
"""Generates a minimalist macOS AppIcon.icns for Velo using only Python stdlib + iconutil."""
import math
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib


def write_png(path: str, width: int, height: int, rgba: bytes) -> None:
    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    raw = bytearray()
    stride = width * 4
    for y in range(height):
        raw.append(0)
        raw.extend(rgba[y * stride : (y + 1) * stride])

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw), 6))
        + chunk(b"IEND", b"")
    )
    with open(path, "wb") as f:
        f.write(png)


def clamp(v: float, lo: float = 0.0, hi: float = 1.0) -> float:
    return lo if v < lo else (hi if v > hi else v)


def smoothstep(edge0: float, edge1: float, x: float) -> float:
    t = clamp((x - edge0) / (edge1 - edge0))
    return t * t * (3.0 - 2.0 * t)


def render_icon(size: int) -> bytes:
    buf = bytearray(size * size * 4)
    inv = 1.0 / size
    aa = 1.8 * inv

    for py in range(size):
        ny = (py + 0.5) * inv * 2.0 - 1.0  # [-1, 1]
        for px in range(size):
            nx = (px + 0.5) * inv * 2.0 - 1.0

            # macOS continuous superellipse squircle margin ~0.82
            ax, ay = abs(nx), abs(ny)
            squircle = (ax**4.5 + ay**4.5) ** (1.0 / 4.5) - 0.82
            bg_alpha = 1.0 - smoothstep(-aa, aa, squircle)

            if bg_alpha <= 0.001:
                continue

            # Subtle dark obsidian vertical gradient + gentle top-left specular glow
            grad = clamp((ny + 0.82) / 1.64)
            glow = math.exp(-((nx + 0.35) ** 2 + (ny + 0.45) ** 2) * 2.4) * 0.14
            r = 0.09 + 0.04 * (1.0 - grad) + glow * 0.6
            g = 0.10 + 0.04 * (1.0 - grad) + glow * 0.85
            b = 0.13 + 0.06 * (1.0 - grad) + glow * 1.15

            # Hairline inner rim highlight
            rim = 1.0 - smoothstep(0.0, aa * 2.2, abs(squircle + 0.015))
            r += rim * 0.14
            g += rim * 0.15
            b += rim * 0.18

            # Minimalist crisp "V" aperture / frame mark in the center
            # Left wing & right wing of V formed by distance to two segments
            # Segment 1: (-0.36, -0.26) -> (0.0, 0.34)
            # Segment 2: (0.36, -0.26)  -> (0.0, 0.34)
            def seg_dist(x: float, y: float, x1: float, y1: float, x2: float, y2: float) -> float:
                dx, dy = x2 - x1, y2 - y1
                t = clamp(((x - x1) * dx + (y - y1) * dy) / (dx * dx + dy * dy))
                return math.hypot(x - (x1 + t * dx), y - (y1 + t * dy))

            d1 = seg_dist(nx, ny, -0.35, -0.24, 0.0, 0.34)
            d2 = seg_dist(nx, ny, 0.35, -0.24, 0.0, 0.34)
            d_v = min(d1, d2) - 0.082
            v_alpha = 1.0 - smoothstep(-aa, aa, d_v)

            # Luminous cyan-to-silver gradient on the V glyph
            if v_alpha > 0.001:
                vg = clamp((nx + 0.4) / 0.8)
                vr = 0.32 + 0.62 * vg
                vg_c = 0.78 + 0.18 * vg
                vb = 0.98
                r = r * (1.0 - v_alpha) + vr * v_alpha
                g = g * (1.0 - v_alpha) + vg_c * v_alpha
                b = b * (1.0 - v_alpha) + vb * v_alpha

            # Subtle golden viewfinder dot in upper-center
            d_dot = math.hypot(nx, ny + 0.31) - 0.068
            dot_alpha = 1.0 - smoothstep(-aa, aa, d_dot)
            if dot_alpha > 0.001:
                r = r * (1.0 - dot_alpha) + 0.98 * dot_alpha
                g = g * (1.0 - dot_alpha) + 0.74 * dot_alpha
                b = b * (1.0 - dot_alpha) + 0.30 * dot_alpha

            idx = (py * size + px) * 4
            buf[idx] = int(clamp(r) * 255)
            buf[idx + 1] = int(clamp(g) * 255)
            buf[idx + 2] = int(clamp(b) * 255)
            buf[idx + 3] = int(clamp(bg_alpha) * 255)

    return bytes(buf)


def main() -> None:
    if len(sys.argv) != 2:
        print("Usage: generate_icon.py <output.icns>")
        sys.exit(1)

    out_icns = sys.argv[1]
    tmp = tempfile.mkdtemp(prefix="velo_icon_")
    iconset = os.path.join(tmp, "AppIcon.iconset")
    os.makedirs(iconset, exist_ok=True)

    try:
        # Render master 512px icon and scale down cleanly with sips for all macOS iconset slots
        master_512 = os.path.join(tmp, "master_512.png")
        write_png(master_512, 512, 512, render_icon(512))

        slots = [
            ("icon_16x16.png", 16),
            ("icon_16x16@2x.png", 32),
            ("icon_32x32.png", 32),
            ("icon_32x32@2x.png", 64),
            ("icon_128x128.png", 128),
            ("icon_128x128@2x.png", 256),
            ("icon_256x256.png", 256),
            ("icon_256x256@2x.png", 512),
            ("icon_512x512.png", 512),
        ]
        for filename, px in slots:
            dst = os.path.join(iconset, filename)
            if px == 512:
                shutil.copyfile(master_512, dst)
            else:
                subprocess.run(
                    ["sips", "-z", str(px), str(px), master_512, "--out", dst],
                    check=True,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )

        os.makedirs(os.path.dirname(os.path.abspath(out_icns)), exist_ok=True)
        subprocess.run(["iconutil", "-c", "icns", iconset, "-o", out_icns], check=True)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
