"""デスクトップ版のアイコン（src-tauri/icons）を作る。標準ライブラリだけ。

    python tools/make_desktop_icon.py

緑の角丸の四角に、白い表（見出し 1 行 + 3 行）。RNE（問い合わせ）→ 表（SQLite）の道具であることを表す。
"""
from __future__ import annotations

import struct
import zlib
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "src-tauri" / "icons"
BG = (15, 107, 92, 255)
FG = (255, 255, 255, 255)
SOFT = (196, 228, 220, 255)
CLEAR = (0, 0, 0, 0)


def pixel(x: float, y: float) -> tuple:
    """0..1 の座標の色。"""
    r = 0.18   # 角の丸み
    m = 0.04   # 外側の余白
    cx = min(max(x, m + r), 1 - m - r)
    cy = min(max(y, m + r), 1 - m - r)
    if (x - cx) ** 2 + (y - cy) ** 2 > r * r or not (m <= x <= 1 - m and m <= y <= 1 - m):
        return CLEAR
    left, right = 0.22, 0.78
    if left <= x <= right:
        if 0.24 <= y <= 0.36:
            return FG                       # 見出し
        for top in (0.44, 0.58, 0.72):
            if top <= y <= top + 0.08:
                return FG if x <= 0.44 or x >= 0.48 else SOFT   # 2 列の区切り
    return BG


def png(size: int) -> bytes:
    rows = []
    for j in range(size):
        row = bytearray([0])
        for i in range(size):
            # 4 点の平均でふちをなめらかにする
            acc = [0, 0, 0, 0]
            for dx, dy in ((0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)):
                c = pixel((i + dx) / size, (j + dy) / size)
                for k in range(4):
                    acc[k] += c[k]
            row += bytes(v // 4 for v in acc)
        rows.append(bytes(row))
    raw = zlib.compress(b"".join(rows), 9)

    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", raw) + chunk(b"IEND", b""))


def ico(images: list) -> bytes:
    """PNG を入れた .ico（Windows Vista 以降が読める形）。"""
    head = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries, blobs = b"", b""
    for size, data in images:
        entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
        blobs += data
        offset += len(data)
    return head + entries + blobs


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    made = {s: png(s) for s in (16, 32, 48, 128, 256)}
    (OUT / "32x32.png").write_bytes(made[32])
    (OUT / "128x128.png").write_bytes(made[128])
    (OUT / "icon.png").write_bytes(made[256])
    (OUT / "icon.ico").write_bytes(ico([(s, made[s]) for s in (16, 32, 48, 256)]))
    print("作りました:", OUT)


if __name__ == "__main__":
    main()
