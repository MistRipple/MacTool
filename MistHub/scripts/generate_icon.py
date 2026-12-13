#!/usr/bin/env python3
"""
Generates a macOS HIG-compliant AppIcon.icns for MistHub using the exact MistRipple
brand emblem from assets/AppIcon.svg (matching qulangya.com/favicon.svg), using only
Python stdlib + macOS built-in sips & iconutil.

Design: Apple 824x824 continuous superellipse squircle on a 1024x1024 transparent canvas
with crisp porcelain-white glass backdrop (#FFFFFF -> #EFEFF4) and the exact MistRipple
off-center concentric ripple mark in Apple obsidian (#1D1D1F).
"""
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


def smoothstep(e0: float, e1: float, x: float) -> float:
    t = clamp((x - e0) / (e1 - e0))
    return t * t * (3.0 - 2.0 * t)


def apple_squircle_sdf(px: float, py: float, cx: float, cy: float, half: float, radius: float) -> float:
    qx = abs(px - cx) - (half - radius)
    qy = abs(py - cy) - (half - radius)
    mx = max(qx, 0.0)
    my = max(qy, 0.0)
    outside = (mx**2.5 + my**2.5) ** (1.0 / 2.5)
    inside = min(max(qx, qy), 0.0)
    return outside + inside - radius


def eval_mistripple_mask(ux: float, uy: float, aa_u: float) -> float:
    """Evaluates the exact 5-circle SVG <mask id='mr-fav-mask'> in 0..28 viewBox units."""
    # Exact geometry from favicon.svg:
    # (cx, cy, r, target_value)
    layers = (
        (14.0, 14.0, 11.5, 1.0),
        (11.4, 16.6, 8.2, 0.0),
        (11.4, 16.6, 6.1, 1.0),
        (9.6, 18.4, 3.7, 0.0),
        (9.5, 18.5, 2.0, 1.0),
    )
    m = 0.0
    for lcx, lcy, lr, val in layers:
        dist = math.hypot(ux - lcx, uy - lcy)
        cov = 1.0 - smoothstep(lr - aa_u, lr + aa_u, dist)
        m = m * (1.0 - cov) + val * cov
    return m


def render_misthub_icon(size: int = 1024) -> bytes:
    out = bytearray(size * size * 4)
    cx = size * 0.5
    cy = size * 0.5
    half = size * (824.0 / 1024.0) * 0.5
    radius = size * (185.4 / 1024.0)
    aa = 1.0 * (size / 512.0)

    # Map the 28x28 SVG viewBox centered inside the 824x824 squircle with balanced HIG margins.
    # Outer circle r=11.5 -> ~67% of squircle half-width (~276px radius on 1024 canvas).
    svg_box_px = half * 1.62
    inv_scale = 28.0 / svg_box_px
    aa_u = 0.75 * (size / 512.0) * inv_scale

    # Apple obsidian ink (#1D1D1F) with subtle top-to-bottom depth
    fg_top = (0x24 / 255.0, 0x24 / 255.0, 0x27 / 255.0)
    fg_bot = (0x16 / 255.0, 0x16 / 255.0, 0x18 / 255.0)

    for py in range(size):
        fy = py + 0.5
        ny = (fy - cy) / half
        t = clamp((ny + 1.0) * 0.5)
        uy = 14.0 + (fy - cy) * inv_scale

        # Subtle porcelain-white vertical backdrop (#FFFFFF -> #F0F0F5)
        bg_r = 1.000 * (1.0 - t) + 0.941 * t
        bg_g = 1.000 * (1.0 - t) + 0.941 * t
        bg_b = 1.000 * (1.0 - t) + 0.961 * t

        mk_r = fg_top[0] * (1.0 - t) + fg_bot[0] * t
        mk_g = fg_top[1] * (1.0 - t) + fg_bot[1] * t
        mk_b = fg_top[2] * (1.0 - t) + fg_bot[2] * t

        row_off = py * size * 4
        for px in range(size):
            fx = px + 0.5
            d = apple_squircle_sdf(fx, fy, cx, cy, half, radius)
            if d >= aa:
                continue
            alpha = 1.0 - smoothstep(-aa, aa, d)
            if alpha <= 0.001:
                continue

            r = bg_r
            g = bg_g
            b = bg_b

            # Subtle inner hairline border so the white squircle stays crisp on light wallpapers
            border_w = 2.2 * (size / 512.0)
            if d > -border_w * 2.0:
                edge = 1.0 - smoothstep(0.0, border_w, abs(d + border_w * 0.45))
                r = r * (1.0 - edge * 0.11) + 0.0 * (edge * 0.11)
                g = g * (1.0 - edge * 0.11) + 0.0 * (edge * 0.11)
                b = b * (1.0 - edge * 0.11) + 0.02 * (edge * 0.11)

            ux = 14.0 + (fx - cx) * inv_scale
            if 1.5 <= ux <= 26.5 and 1.5 <= uy <= 26.5:
                m = eval_mistripple_mask(ux, uy, aa_u)
                if m > 0.001:
                    r = r * (1.0 - m) + mk_r * m
                    g = g * (1.0 - m) + mk_g * m
                    b = b * (1.0 - m) + mk_b * m

            idx = row_off + px * 4
            out[idx] = int(clamp(r) * 255.0 + 0.5)
            out[idx + 1] = int(clamp(g) * 255.0 + 0.5)
            out[idx + 2] = int(clamp(b) * 255.0 + 0.5)
            out[idx + 3] = int(clamp(alpha) * 255.0 + 0.5)

    return bytes(out)


def main() -> None:
    if len(sys.argv) < 2:
        print("Usage: generate_icon.py <output.icns> [preview_png]")
        sys.exit(1)

    output_icns = os.path.abspath(sys.argv[1])
    preview_png = os.path.abspath(sys.argv[2]) if len(sys.argv) >= 3 else None

    tmp_dir = tempfile.mkdtemp(prefix="misthub_icon_")
    try:
        rgba = render_misthub_icon(1024)
        master_1024 = os.path.join(tmp_dir, "master_1024.png")
        write_png(master_1024, 1024, 1024, rgba)

        if preview_png:
            os.makedirs(os.path.dirname(preview_png), exist_ok=True)
            shutil.copyfile(master_1024, preview_png)

        iconset_dir = os.path.join(tmp_dir, "AppIcon.iconset")
        os.makedirs(iconset_dir, exist_ok=True)
        sizes = [
            ("icon_16x16.png", 16),
            ("icon_16x16@2x.png", 32),
            ("icon_32x32.png", 32),
            ("icon_32x32@2x.png", 64),
            ("icon_128x128.png", 128),
            ("icon_128x128@2x.png", 256),
            ("icon_256x256.png", 256),
            ("icon_256x256@2x.png", 512),
            ("icon_512x512.png", 512),
            ("icon_512x512@2x.png", 1024),
        ]
        for filename, px in sizes:
            dst = os.path.join(iconset_dir, filename)
            if px == 1024:
                shutil.copyfile(master_1024, dst)
            else:
                subprocess.run(
                    ["sips", "-z", str(px), str(px), master_1024, "--out", dst],
                    check=True,
                    stdout=subprocess.DEVNULL,
                )

        os.makedirs(os.path.dirname(output_icns), exist_ok=True)
        subprocess.run(["iconutil", "-c", "icns", iconset_dir, "-o", output_icns], check=True)
        print(f"Generated {output_icns}")
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
