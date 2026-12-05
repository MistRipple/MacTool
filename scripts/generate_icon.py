#!/usr/bin/env python3
"""
Builds a macOS 26/27 HIG-compliant AppIcon.icns for Pano using only macOS built-ins
(sips, iconutil) and Python stdlib.

Uses Apple's official macOS icon grid (824x824 continuous superellipse squircle centered
in a 1024x1024 transparent canvas) with PURE (0,0,0,0) transparency outside the squircle
and NO heavy baked outer black shadow, preventing macOS 26/27 "squircle jail" double-framing
and letting macOS render native Liquid Glass rim lighting and Dock shadows automatically.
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


def read_bmp_rgb(path: str) -> tuple[int, int, bytes]:
    with open(path, "rb") as f:
        data = f.read()
    pixel_offset = struct.unpack_from("<I", data, 10)[0]
    width, height = struct.unpack_from("<ii", data, 18)
    bpp = struct.unpack_from("<H", data, 28)[0]
    top_down = height < 0
    height = abs(height)
    bytes_per_px = bpp // 8
    row_stride = ((width * bytes_per_px + 3) // 4) * 4

    rgb = bytearray(width * height * 3)
    for y in range(height):
        src_y = y if top_down else (height - 1 - y)
        row_start = pixel_offset + src_y * row_stride
        dst_start = y * width * 3
        for x in range(width):
            p = row_start + x * bytes_per_px
            b, g, r = data[p], data[p + 1], data[p + 2]
            d = dst_start + x * 3
            rgb[d] = r
            rgb[d + 1] = g
            rgb[d + 2] = b
    return width, height, bytes(rgb)


def clamp(v: float, lo: float = 0.0, hi: float = 1.0) -> float:
    return lo if v < lo else (hi if v > hi else v)


def smoothstep(e0: float, e1: float, x: float) -> float:
    t = clamp((x - e0) / (e1 - e0))
    return t * t * (3.0 - 2.0 * t)


def apple_squircle_sdf(px: float, py: float, cx: float, cy: float, half: float, radius: float) -> float:
    """
    Smooth Apple HIG continuous-curvature rounded square SDF (matching macOS 824x824,
    corner radius ~185px on a 1024x1024 canvas).
    """
    qx = abs(px - cx) - (half - radius)
    qy = abs(py - cy) - (half - radius)
    # Superellipse corner blend (p = 2.6 approximates Apple's continuous G2 corner curve cleanly)
    mx = max(qx, 0.0)
    my = max(qy, 0.0)
    outside = (mx**2.5 + my**2.5) ** (1.0 / 2.5)
    inside = min(max(qx, qy), 0.0)
    return outside + inside - radius


def apply_apple_hig_squircle(src_w: int, src_h: int, src_rgb: bytes, out_size: int = 1024) -> bytes:
    """
    Masks src_rgb cleanly into Apple's exact 824x824 macOS HIG squircle centered in a
    1024x1024 canvas with pure (0,0,0,0) transparency outside so macOS 26/27 renders native
    Liquid Glass rim lighting & Dock drop shadows without triggering squircle jail.
    """
    out = bytearray(out_size * out_size * 4)
    cx = out_size * 0.5
    cy = out_size * 0.5
    # Official Apple macOS HIG icon plate: 824x824 centered in 1024x1024 (half = 412, r = 185.4)
    half = out_size * (824.0 / 1024.0) * 0.5
    radius = out_size * (185.4 / 1024.0)
    aa = 1.25

    for py in range(out_size):
        sy_f = ((py + 0.5 - (cy - half)) / (half * 2.0)) * (src_h - 1)
        sy0 = int(clamp(math.floor(sy_f), 0, src_h - 1))
        sy1 = min(sy0 + 1, src_h - 1)
        ty = clamp(sy_f - sy0)

        for px in range(out_size):
            d = apple_squircle_sdf(px + 0.5, py + 0.5, cx, cy, half, radius)
            if d >= aa:
                continue

            alpha = 1.0 - smoothstep(-aa, aa, d)
            if alpha <= 0.001:
                continue

            sx_f = ((px + 0.5 - (cx - half)) / (half * 2.0)) * (src_w - 1)
            sx0 = int(clamp(math.floor(sx_f), 0, src_w - 1))
            sx1 = min(sx0 + 1, src_w - 1)
            tx = clamp(sx_f - sx0)

            i00 = (sy0 * src_w + sx0) * 3
            i10 = (sy0 * src_w + sx1) * 3
            i01 = (sy1 * src_w + sx0) * 3
            i11 = (sy1 * src_w + sx1) * 3

            w00 = (1.0 - tx) * (1.0 - ty)
            w10 = tx * (1.0 - ty)
            w01 = (1.0 - tx) * ty
            w11 = tx * ty

            r = (src_rgb[i00] * w00 + src_rgb[i10] * w10 + src_rgb[i01] * w01 + src_rgb[i11] * w11) / 255.0
            g = (src_rgb[i00 + 1] * w00 + src_rgb[i10 + 1] * w10 + src_rgb[i01 + 1] * w01 + src_rgb[i11 + 1] * w11) / 255.0
            b = (src_rgb[i00 + 2] * w00 + src_rgb[i10 + 2] * w10 + src_rgb[i01 + 2] * w01 + src_rgb[i11 + 2] * w11) / 255.0

            # Whisper-subtle Apple inner glass bevel highlight along top edge only (no dark outer border)
            if d > -3.5:
                ny = (py + 0.5 - cy) / half
                top_highlight = clamp(0.6 - ny * 0.6, 0.0, 1.0)
                rim = (1.0 - smoothstep(0.0, 2.8, abs(d + 1.4))) * 0.14 * top_highlight
                r = clamp(r + rim)
                g = clamp(g + rim)
                b = clamp(b + rim)

            idx = (py * out_size + px) * 4
            out[idx] = int(clamp(r) * 255.0 + 0.5)
            out[idx + 1] = int(clamp(g) * 255.0 + 0.5)
            out[idx + 2] = int(clamp(b) * 255.0 + 0.5)
            out[idx + 3] = int(clamp(alpha) * 255.0 + 0.5)

    return bytes(out)


def main() -> None:
    if len(sys.argv) < 2:
        print("Usage: generate_icon.py <output.icns> [source_image] [preview_png]")
        sys.exit(1)

    output_icns = os.path.abspath(sys.argv[1])
    root_dir = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
    src_image = sys.argv[2] if len(sys.argv) >= 3 else os.path.join(root_dir, "assets", "icon_source.jpg")
    preview_png = sys.argv[3] if len(sys.argv) >= 4 else None

    if not os.path.isfile(src_image):
        print(f"Error: source image not found at {src_image}", file=sys.stderr)
        sys.exit(1)

    tmp_dir = tempfile.mkdtemp(prefix="pano_icon_")
    try:
        bmp_path = os.path.join(tmp_dir, "source.bmp")
        subprocess.run(
            ["sips", "-s", "format", "bmp", src_image, "--out", bmp_path],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        sw, sh, srgb = read_bmp_rgb(bmp_path)
        rgba_1024 = apply_apple_hig_squircle(sw, sh, srgb, 1024)

        master_png = os.path.join(tmp_dir, "master_1024.png")
        write_png(master_png, 1024, 1024, rgba_1024)
        if preview_png:
            shutil.copyfile(master_png, preview_png)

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
                shutil.copyfile(master_png, dst)
            else:
                subprocess.run(
                    ["sips", "-z", str(px), str(px), master_png, "--out", dst],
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
