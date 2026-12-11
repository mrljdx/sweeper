#!/usr/bin/env python3
"""Configure a mounted macOS DMG volume with a standard drag-to-Applications layout.

Generates a Retina (1x + 2x) background TIFF with a clean vertical gradient and
centered arrow, copies the volume icon, sets FinderInfo custom-icon flags, hides
auxiliary files, and writes a deterministic `.DS_Store` without invoking Finder
or AppleScript (reliable on headless CI runners).
"""

import math
import os
import plistlib
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

WINDOW_W = 640
WINDOW_H = 400
TITLE_BAR = 28
BG_HEIGHT = 480
WINDOW_X = 200
WINDOW_Y = 120
ICON_SIZE = 128.0
TEXT_SIZE = 12.0
APP_AT = (160, 186)
APPLICATIONS_AT = (480, 186)

MAC_EPOCH = 2_082_844_800.0
HAS_CUSTOM_ICON = 0x0400

HEADER = (0, 5)
TREE = (32, 5)
INFO = (2048, 11)
NODE = (4096, 12)


def _dist_point_to_segment(px: float, py: float, ax: float, ay: float, bx: float, by: float) -> float:
    dx = bx - ax
    dy = by - ay
    denom = dx * dx + dy * dy
    if denom == 0.0:
        return math.hypot(px - ax, py - ay)
    t = max(0.0, min(1.0, ((px - ax) * dx + (py - ay) * dy) / denom))
    return math.hypot(px - (ax + t * dx), py - (ay + t * dy))


def _write_png(path: Path, width: int, height: int, rows: list[bytes]) -> None:
    raw = b"".join(b"\x00" + row for row in rows)

    def chunk(kind: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(kind + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )
    path.write_bytes(png)


def _render_background_png(path: Path, scale: int) -> None:
    w = WINDOW_W * scale
    h = BG_HEIGHT * scale
    fade = float(WINDOW_H * scale)

    top_rgb = (0xFC, 0xFC, 0xFD)
    bot_rgb = (0xEC, 0xEE, 0xF2)
    arrow_rgb = (0x9E, 0xA5, 0xB2)

    cx = ((APP_AT[0] + APPLICATIONS_AT[0]) / 2.0) * scale
    cy = float(APP_AT[1] * scale)
    x0 = cx - 32.0 * scale
    x1 = cx + 32.0 * scale
    x2 = cx + 20.0 * scale
    y0 = cy - 12.0 * scale
    y1 = cy + 12.0 * scale
    radius = 2.0 * scale

    segments = [
        (x0, cy, x1, cy),
        (x2, y0, x1, cy),
        (x2, y1, x1, cy),
    ]
    bx0 = max(0, int(math.floor(x0 - radius - 2)))
    bx1 = min(w - 1, int(math.ceil(x1 + radius + 2)))
    by0 = max(0, int(math.floor(y0 - radius - 2)))
    by1 = min(h - 1, int(math.ceil(y1 + radius + 2)))

    rows: list[bytes] = []
    for y in range(h):
        t = min(1.0, y / fade)
        br = int(round(top_rgb[0] + (bot_rgb[0] - top_rgb[0]) * t))
        bg = int(round(top_rgb[1] + (bot_rgb[1] - top_rgb[1]) * t))
        bb = int(round(top_rgb[2] + (bot_rgb[2] - top_rgb[2]) * t))
        base = bytes((br, bg, bb)) * w
        if by0 <= y <= by1:
            row = bytearray(base)
            py = y + 0.5
            for x in range(bx0, bx1 + 1):
                px = x + 0.5
                d = min(_dist_point_to_segment(px, py, *seg) for seg in segments)
                alpha = max(0.0, min(1.0, radius + 0.5 - d))
                if alpha > 0.0:
                    idx = x * 3
                    row[idx] = int(round(br * (1.0 - alpha) + arrow_rgb[0] * alpha))
                    row[idx + 1] = int(round(bg * (1.0 - alpha) + arrow_rgb[1] * alpha))
                    row[idx + 2] = int(round(bb * (1.0 - alpha) + arrow_rgb[2] * alpha))
            rows.append(bytes(row))
        else:
            rows.append(base)
    _write_png(path, w, h, rows)


def _create_background_tiff(output: Path) -> None:
    with tempfile.TemporaryDirectory(prefix="sweeper-dmg-bg-") as tmp:
        one = Path(tmp) / "background.png"
        two = Path(tmp) / "background@2x.png"
        _render_background_png(one, 1)
        _render_background_png(two, 2)
        res = subprocess.run(
            ["/usr/bin/tiffutil", "-cathidpicheck", str(one), str(two), "-out", str(output)],
            capture_output=True,
            text=True,
        )
        if res.returncode != 0:
            raise RuntimeError(f"tiffutil failed ({res.returncode}): {res.stderr.strip()}")


def _mac_time(st: os.stat_result) -> float:
    birth = getattr(st, "st_birthtime", None)
    unix_ts = birth if birth is not None else st.st_mtime
    return float(unix_ts) + MAC_EPOCH


def _pascal(text: str, field_len: int) -> bytes:
    raw = text.encode("utf-8")
    if len(raw) > field_len - 1:
        raw = raw[: field_len - 1]
        while raw and (raw[-1] & 0xC0) == 0x80:
            raw = raw[:-1]
    return bytes([len(raw)]) + raw + b"\x00" * (field_len - 1 - len(raw))


def _alias_tag(tag_id: int, data: bytes) -> bytes:
    pad = b"\x00" if len(data) % 2 == 1 else b""
    return struct.pack(">HH", tag_id, len(data)) + data + pad


def _alias_unicode(text: str) -> bytes:
    encoded = text.replace(":", "/").encode("utf-16-be")
    return struct.pack(">H", len(encoded) // 2) + encoded


def _build_alias(volume: Path, vol_name: str, mount_point: str, target: Path) -> bytes:
    relative = target.relative_to(volume)
    parent = target.parent
    file_name = target.name
    folder_name = parent.name

    vol_st = os.stat(volume)
    par_st = os.stat(parent)
    tgt_st = os.stat(target)

    vol_date = _mac_time(vol_st)
    tgt_date = _mac_time(tgt_st)

    cnid_path: list[int] = []
    cur = parent
    while cur != volume and cur != cur.parent:
        cnid_path.append(os.stat(cur).st_ino & 0xFFFFFFFF)
        cur = cur.parent

    parts = [p.replace(":", "/") for p in relative.parts]

    out = bytearray()
    out += b"\x00" * 4  # user type
    out += b"\x00" * 2  # total length placeholder
    out += struct.pack(">HH", 2, 0)  # version 2, target is file
    out += _pascal(vol_name.replace(":", "/"), 28)
    out += struct.pack(">I", int(vol_date) & 0xFFFFFFFF)
    out += b"H+"
    out += struct.pack(">H", 5)  # ejectable disk image
    out += struct.pack(">I", par_st.st_ino & 0xFFFFFFFF)
    out += _pascal(file_name.replace(":", "/"), 64)
    out += struct.pack(">I", tgt_st.st_ino & 0xFFFFFFFF)
    out += struct.pack(">I", int(tgt_date) & 0xFFFFFFFF)
    out += b"\x00" * 8  # creator & file type
    out += struct.pack(">hh", -1, -1)
    out += b"\x00" * (4 + 2 + 10)

    out += _alias_tag(0, folder_name.replace(":", "/").encode("utf-8"))
    out += _alias_tag(16, struct.pack(">Q", int(vol_date * 65536.0) & 0xFFFFFFFFFFFFFFFF))
    out += _alias_tag(17, struct.pack(">Q", int(tgt_date * 65536.0) & 0xFFFFFFFFFFFFFFFF))
    out += _alias_tag(1, b"".join(struct.pack(">I", c) for c in cnid_path))
    carbon = f"{vol_name.replace(':', '/')}:{':'.join(parts)}"
    out += _alias_tag(2, carbon.encode("utf-8"))
    out += _alias_tag(14, _alias_unicode(file_name))
    out += _alias_tag(15, _alias_unicode(vol_name))
    posix = "/" + "/".join(relative.parts)
    out += _alias_tag(18, posix.encode("utf-8"))
    out += _alias_tag(19, mount_point.encode("utf-8"))
    out += struct.pack(">hH", -1, 0)

    struct.pack_into(">H", out, 4, len(out))
    return bytes(out)


def _encode_record(name: str, code: bytes, kind: bytes, payload: bytes) -> bytes:
    u16 = name.encode("utf-16-be")
    out = bytearray()
    out += struct.pack(">I", len(u16) // 2)
    out += u16
    out += code
    out += kind
    if kind == b"blob":
        out += struct.pack(">I", len(payload))
    out += payload
    return bytes(out)


def _icon_location_record(name: str, xy: tuple[int, int]) -> tuple[str, bytes, bytes, bytes]:
    blob = struct.pack(">IIII", xy[0], xy[1], 0xFFFFFFFF, 0xFFFF0000)
    return (name, b"Iloc", b"blob", blob)


def _free_blocks(block: tuple[int, int], used: list[tuple[int, int]], free: list[list[int]]) -> None:
    offset, log2 = block
    end = offset + (1 << log2)
    if block in used:
        return
    if not any(offset <= o < end for o, _ in used):
        free[log2].append(offset)
        return
    half = 1 << (log2 - 1)
    _free_blocks((offset, log2 - 1), used, free)
    _free_blocks((offset + half, log2 - 1), used, free)


def _build_ds_store(records: list[tuple[str, bytes, bytes, bytes]]) -> bytes:
    records = sorted(records, key=lambda r: (r[0].lower(), r[1]))
    node = bytearray()
    node += struct.pack(">II", 0, len(records))
    for rec in records:
        node += _encode_record(*rec)
    if len(node) > (1 << NODE[1]):
        raise RuntimeError(f".DS_Store leaf node overflow ({len(node)} bytes)")

    blocks = [INFO, TREE, NODE]
    info = bytearray()
    info += struct.pack(">II", len(blocks), 0)
    for i in range(256):
        if i < len(blocks):
            off, log2 = blocks[i]
            info += struct.pack(">I", off | log2)
        else:
            info += struct.pack(">I", 0)
    info += struct.pack(">I", 1)
    info += bytes([4]) + b"DSDB"
    info += struct.pack(">I", 1)

    free: list[list[int]] = [[] for _ in range(32)]
    _free_blocks((0, 31), [HEADER, TREE, INFO, NODE], free)
    for offsets in free:
        info += struct.pack(">I", len(offsets))
        for off in offsets:
            info += struct.pack(">I", off)

    tree = struct.pack(">IIIII", 2, 0, len(records), 1, 0x1000)

    end = NODE[0] + (1 << NODE[1])
    buf = bytearray(4 + end)

    def put(block: tuple[int, int], data: bytes) -> None:
        start = 4 + block[0]
        buf[start : start + len(data)] = data

    put(TREE, tree)
    put(INFO, info)
    put(NODE, node)
    struct.pack_into(">I", buf, 0, 1)
    buf[4:8] = b"Bud1"
    struct.pack_into(">III", buf, 8, INFO[0], 1 << INFO[1], INFO[0])
    return bytes(buf)


def _set_finder_flags(path: Path, flags: int) -> None:
    info = bytearray(32)
    struct.pack_into(">H", info, 8, flags)
    subprocess.run(
        ["/usr/bin/xattr", "-wx", "com.apple.FinderInfo", info.hex(), str(path)],
        check=True,
    )


def main() -> int:
    if len(sys.argv) != 5:
        print(
            "Usage: configure-dmg.py <mounted-volume> <volume-name> <app-bundle-name> <icns-path>",
            file=sys.stderr,
        )
        return 2

    volume = Path(sys.argv[1])
    vol_name = sys.argv[2]
    app_bundle = sys.argv[3]
    icon_src = Path(sys.argv[4])

    hidden_dir = volume / ".background"
    hidden_dir.mkdir(exist_ok=True)
    bg_tiff = hidden_dir / "background.tiff"
    _create_background_tiff(bg_tiff)

    vol_icon = volume / ".VolumeIcon.icns"
    shutil.copyfile(icon_src, vol_icon)

    never_index = volume / ".metadata_never_index"
    never_index.write_bytes(b"")

    _set_finder_flags(volume, HAS_CUSTOM_ICON)
    subprocess.run(
        ["/usr/bin/chflags", "hidden", str(hidden_dir), str(vol_icon), str(never_index)],
        check=True,
    )

    mount_point = f"/Volumes/{vol_name}"
    alias_data = _build_alias(volume, vol_name, mount_point, bg_tiff)

    window_plist = plistlib.dumps(
        {
            "ContainerShowSidebar": False,
            "PreviewPaneVisibility": False,
            "ShowPathbar": False,
            "ShowSidebar": False,
            "ShowStatusBar": False,
            "ShowTabView": False,
            "ShowToolbar": False,
            "SidebarWidth": 0,
            "WindowBounds": f"{{{{{WINDOW_X}, {WINDOW_Y}}}, {{{WINDOW_W}, {WINDOW_H + TITLE_BAR}}}}}",
        },
        fmt=plistlib.FMT_BINARY,
    )
    view_plist = plistlib.dumps(
        {
            "arrangeBy": "none",
            "backgroundColorBlue": 1.0,
            "backgroundColorGreen": 1.0,
            "backgroundColorRed": 1.0,
            "backgroundImageAlias": alias_data,
            "backgroundType": 2,
            "gridOffsetX": 0.0,
            "gridOffsetY": 0.0,
            "gridSpacing": 100.0,
            "iconSize": ICON_SIZE,
            "labelOnBottom": True,
            "showIconPreview": True,
            "showItemInfo": False,
            "textSize": TEXT_SIZE,
            "viewOptionsVersion": 1,
        },
        fmt=plistlib.FMT_BINARY,
    )

    ds_store_bytes = _build_ds_store(
        [
            (".", b"bwsp", b"blob", window_plist),
            (".", b"icvp", b"blob", view_plist),
            (".", b"vstl", b"type", b"icnv"),
            (".", b"vSrn", b"long", struct.pack(">I", 1)),
            _icon_location_record(app_bundle, APP_AT),
            _icon_location_record("Applications", APPLICATIONS_AT),
        ]
    )
    (volume / ".DS_Store").write_bytes(ds_store_bytes)

    fsevents = volume / ".fseventsd"
    if fsevents.exists():
        shutil.rmtree(fsevents, ignore_errors=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
