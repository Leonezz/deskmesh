#!/usr/bin/env python3
"""Generate crisp DeskMesh app icon assets (PNG + multi-size Windows ICO) using stdlib only."""

import math
import pathlib
import struct
import zlib


def encode_png(width: int, height: int, rgba: bytearray) -> bytes:
    def chunk(ctype: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(ctype + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + ctype + data + struct.pack(">I", crc)

    raw = bytearray()
    stride = width * 4
    for y in range(height):
        raw.append(0)
        raw.extend(rgba[y * stride : (y + 1) * stride])

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw), level=9))
        + chunk(b"IEND", b"")
    )


def dist_to_segment(px: float, py: float, x1: float, y1: float, x2: float, y2: float) -> float:
    dx, dy = x2 - x1, y2 - y1
    denom = dx * dx + dy * dy
    if denom == 0:
        return math.hypot(px - x1, py - y1)
    t = max(0.0, min(1.0, ((px - x1) * dx + (py - y1) * dy) / denom))
    return math.hypot(px - (x1 + t * dx), py - (y1 + t * dy))


def rounded_rect_sdf(x: float, y: float, half: float, radius: float) -> float:
    qx = abs(x) - (half - radius)
    qy = abs(y) - (half - radius)
    return math.hypot(max(qx, 0.0), max(qy, 0.0)) + min(max(qx, qy), 0.0) - radius


def render_icon(size: int) -> bytes:
    # Work in normalized [0, 1] space
    rgba = bytearray(size * size * 4)

    # Mesh topology (triangle + center hub)
    nodes = [
        (0.50, 0.23, 0.068, (56, 189, 248)),   # top cyan
        (0.24, 0.67, 0.068, (129, 140, 248)),  # bottom-left indigo
        (0.76, 0.67, 0.068, (52, 211, 153)),   # bottom-right emerald
        (0.50, 0.52, 0.088, (248, 250, 252)),  # center hub white
    ]
    edges = [
        (0, 1, (99, 102, 241)),
        (1, 2, (45, 212, 191)),
        (2, 0, (56, 189, 248)),
        (0, 3, (125, 211, 252)),
        (1, 3, (165, 180, 252)),
        (2, 3, (110, 231, 183)),
    ]

    aa = max(1.0 / size, 0.0025)
    half = 0.44
    radius = 0.11

    for y in range(size):
        ny = (y + 0.5) / size
        cy = ny - 0.5
        for x in range(size):
            nx = (x + 0.5) / size
            cx = nx - 0.5
            idx = (y * size + x) * 4

            sdf = rounded_rect_sdf(cx, cy, half, radius)
            if sdf > aa:
                rgba[idx : idx + 4] = b"\x00\x00\x00\x00"
                continue

            mask = max(0.0, min(1.0, 0.5 - sdf / (2.0 * aa)))

            # Deep slate-to-indigo diagonal gradient background
            g = (nx * 0.45 + ny * 0.55)
            r = 12.0 + 18.0 * g
            gr = 18.0 + 24.0 * g
            b = 34.0 + 52.0 * g

            # Subtle inner border highlight
            border = math.exp(-((sdf + 0.006) / 0.007) ** 2) * 0.28
            r += 90.0 * border
            gr += 160.0 * border
            b += 255.0 * border

            # Soft ambient glow around center hub
            hub_d = math.hypot(nx - 0.50, ny - 0.52)
            glow = math.exp(-(hub_d / 0.30) ** 2) * 0.26
            r += 35.0 * glow
            gr += 120.0 * glow
            b += 220.0 * glow

            # Edges (glow + crisp core)
            for a_i, b_i, col in edges:
                ax, ay = nodes[a_i][0], nodes[a_i][1]
                bx, by = nodes[b_i][0], nodes[b_i][1]
                d = dist_to_segment(nx, ny, ax, ay, bx, by)
                eglow = math.exp(-(d / 0.022) ** 2) * 0.22
                ecore = max(0.0, min(1.0, 1.0 - (d - 0.011) / (2.0 * aa)))
                r = r * (1.0 - eglow) + col[0] * eglow
                gr = gr * (1.0 - eglow) + col[1] * eglow
                b = b * (1.0 - eglow) + col[2] * eglow
                if ecore > 0.0:
                    ea = ecore * 0.88
                    r = r * (1.0 - ea) + col[0] * ea
                    gr = gr * (1.0 - ea) + col[1] * ea
                    b = b * (1.0 - ea) + col[2] * ea

            # Nodes (halo + dark ring + colored core)
            for px, py, pr, col in nodes:
                d = math.hypot(nx - px, ny - py)
                nhalo = math.exp(-(d / (pr * 2.2)) ** 2) * 0.25
                r = r * (1.0 - nhalo) + col[0] * nhalo
                gr = gr * (1.0 - nhalo) + col[1] * nhalo
                b = b * (1.0 - nhalo) + col[2] * nhalo

                outer_a = max(0.0, min(1.0, 1.0 - (d - (pr + 0.014)) / (2.0 * aa)))
                if outer_a > 0.0:
                    r = r * (1.0 - outer_a) + 14.0 * outer_a
                    gr = gr * (1.0 - outer_a) + 23.0 * outer_a
                    b = b * (1.0 - outer_a) + 42.0 * outer_a

                inner_a = max(0.0, min(1.0, 1.0 - (d - pr) / (2.0 * aa)))
                if inner_a > 0.0:
                    r = r * (1.0 - inner_a) + col[0] * inner_a
                    gr = gr * (1.0 - inner_a) + col[1] * inner_a
                    b = b * (1.0 - inner_a) + col[2] * inner_a

            rgba[idx] = max(0, min(255, int(round(r))))
            rgba[idx + 1] = max(0, min(255, int(round(gr))))
            rgba[idx + 2] = max(0, min(255, int(round(b))))
            rgba[idx + 3] = max(0, min(255, int(round(mask * 255.0))))

    return encode_png(size, size, rgba)


def encode_ico(entries: list[tuple[int, bytes]]) -> bytes:
    header = struct.pack("<HHH", 0, 1, len(entries))
    offset = 6 + 16 * len(entries)
    dir_entries = bytearray()
    payload = bytearray()
    for size, png_bytes in entries:
        dim = 0 if size >= 256 else size
        dir_entries.extend(
            struct.pack(
                "<BBBBHHII",
                dim,
                dim,
                0,
                0,
                1,
                32,
                len(png_bytes),
                offset,
            )
        )
        payload.extend(png_bytes)
        offset += len(png_bytes)
    return header + bytes(dir_entries) + bytes(payload)


def main() -> None:
    out_dir = pathlib.Path(__file__).resolve().parent
    png_1024 = render_icon(1024)
    png_256 = render_icon(256)
    png_64 = render_icon(64)
    png_32 = render_icon(32)
    png_16 = render_icon(16)

    (out_dir / "deskmesh.png").write_bytes(png_1024)
    (out_dir / "deskmesh-256.png").write_bytes(png_256)
    (out_dir / "deskmesh.ico").write_bytes(
        encode_ico([(16, png_16), (32, png_32), (64, png_64), (256, png_256)])
    )
    print(
        f"Generated icons in {out_dir}: "
        f"deskmesh.png ({len(png_1024)} B), "
        f"deskmesh-256.png ({len(png_256)} B), "
        f"deskmesh.ico ({(out_dir / 'deskmesh.ico').stat().st_size} B)"
    )


if __name__ == "__main__":
    main()
