"""Generate the app icon (Dusk waveform).

No dependencies. Writes:
  assets/ytmusic.ico     multi-size icon (PNG entries) embedded in the exe by build.rs
  assets/icon64.rgba     raw 64x64 RGBA for the window/taskbar icon at runtime

Run from the project root:  python assets/make_icon.py
"""
import struct
import zlib
from pathlib import Path

OUT = Path(__file__).resolve().parent
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]

DISK = (24, 21, 31)
RIM = (111, 80, 83)
MARK = (255, 151, 103)
HEIGHTS = (7, 17, 25, 14, 8)  # Match the five strokes in src/app/dusk.rs.


def sample(x, y, size):
    dx, dy = x - 0.5, y - 0.5
    r = (dx * dx + dy * dy) ** 0.5
    if r > 0.5:
        return None
    if r > 0.5 - max(0.012, 0.65 / size):
        return RIM
    # Snap tiny icons to pixel centres to keep the gaps visible.
    spacing = round(size * 0.15) / size if size <= 24 else 0.15
    center = 0.5 / size if size <= 24 else 0
    bar = round((dx - center) / spacing)
    if abs(bar) <= 2 and abs(dx - center - bar * spacing) <= max(0.04, 0.5 / size):
        if abs(dy) <= HEIGHTS[bar + 2] * 0.015:
            return MARK
    return DISK


def render(size):
    ss = 8 if size <= 64 else 4
    px = bytearray()
    for j in range(size):
        for i in range(size):
            acc = [0, 0, 0]
            n = 0
            for sj in range(ss):
                for si in range(ss):
                    c = sample((i + (si + 0.5) / ss) / size, (j + (sj + 0.5) / ss) / size, size)
                    if c:
                        n += 1
                        acc[0] += c[0]; acc[1] += c[1]; acc[2] += c[2]
            if n:
                px += bytes((acc[0] // n, acc[1] // n, acc[2] // n, round(255 * n / (ss * ss))))
            else:
                px += b"\0\0\0\0"
    return bytes(px)


def png(size, rgba):
    raw = b"".join(b"\0" + rgba[y * size * 4:(y + 1) * size * 4] for y in range(size))

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))


def main():
    images = {s: render(s) for s in SIZES}
    pngs = [png(s, images[s]) for s in SIZES]
    head = struct.pack("<HHH", 0, 1, len(SIZES))
    off = 6 + 16 * len(SIZES)
    dirs = b""
    for s, data in zip(SIZES, pngs):
        dirs += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(data), off)
        off += len(data)
    (OUT / "ytmusic.ico").write_bytes(head + dirs + b"".join(pngs))
    (OUT / "icon64.rgba").write_bytes(images[64])
    (OUT / "preview256.png").write_bytes(pngs[-1])
    print("wrote", OUT / "ytmusic.ico")


if __name__ == "__main__":
    main()
