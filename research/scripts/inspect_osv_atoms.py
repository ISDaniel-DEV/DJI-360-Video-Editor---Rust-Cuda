"""Lightweight ISOBMFF/MP4 atom tree inspector for DJI .OSV / .LRF files.

Reads only box headers (skipping mdat payloads via seek) and prints the atom
hierarchy, sizes, offsets, and brief previews for small metadata/handler boxes.
"""

from __future__ import annotations

import struct
import sys
from pathlib import Path
from typing import BinaryIO

CONTAINER_BOXES = {
    b"moov",
    b"trak",
    b"edts",
    b"mdia",
    b"minf",
    b"dinf",
    b"stbl",
    b"udta",
    b"mvex",
    b"moof",
    b"traf",
    b"sinf",
    b"schi",
    b"wave",
    b"gmhd",
}

FULLBOX_CONTAINERS = {
    b"meta",  # 4-byte version/flags before child boxes (unless Apple QuickTime style)
    b"iref",
}


def format_fourcc(raw: bytes) -> str:
    return "".join(chr(b) if 32 <= b <= 126 else f"\\x{b:02x}" for b in raw)


def preview_box(f: BinaryIO, box_type: bytes, payload_offset: int, payload_size: int) -> str:
    if payload_size <= 0:
        return ""
    sample_len = min(payload_size, 256)
    f.seek(payload_offset)
    data = f.read(sample_len)

    if box_type == b"ftyp" and len(data) >= 8:
        major = format_fourcc(data[0:4])
        minor = struct.unpack(">I", data[4:8])[0]
        compat = [format_fourcc(data[i : i + 4]) for i in range(8, len(data) - (len(data) % 4), 4)]
        return f"major={major} minor={minor} compat={compat}"

    if box_type == b"hdlr" and len(data) >= 12:
        handler_type = format_fourcc(data[8:12])
        name = data[24:].split(b"\x00", 1)[0].decode("utf-8", errors="replace") if len(data) > 24 else ""
        return f"handler={handler_type} name={name!r}"

    if box_type == b"stsd" and len(data) >= 16:
        entry_count = struct.unpack(">I", data[4:8])[0]
        first_codec = format_fourcc(data[12:16])
        return f"entries={entry_count} first={first_codec}"

    if box_type in (b"mvhd", b"tkhd", b"mdhd") and len(data) >= 4:
        version = data[0]
        return f"version={version}"

    if box_type == b"uuid" and len(data) >= 16:
        return f"uuid={data[:16].hex()}"

    if payload_size <= 256:
        printable = "".join(chr(b) if 32 <= b <= 126 else "." for b in data)
        if any(32 <= b <= 126 for b in data):
            return f"preview={printable[:80]!r}"
    return ""


def walk_boxes(f: BinaryIO, start: int, end: int, depth: int = 0, max_depth: int = 8) -> None:
    pos = start
    indent = "  " * depth
    while pos + 8 <= end:
        f.seek(pos)
        header = f.read(8)
        if len(header) < 8:
            break
        size32, box_type = struct.unpack(">I4s", header)
        header_len = 8

        if size32 == 1:
            ext = f.read(8)
            if len(ext) < 8:
                break
            box_size = struct.unpack(">Q", ext)[0]
            header_len = 16
        elif size32 == 0:
            box_size = end - pos
        else:
            box_size = size32

        if box_size < header_len or pos + box_size > end:
            print(f"{indent}[INVALID] offset=0x{pos:08x} type={format_fourcc(box_type)} size={box_size}")
            break

        payload_offset = pos + header_len
        payload_size = box_size - header_len
        info = preview_box(f, box_type, payload_offset, payload_size)
        suffix = f"  [{info}]" if info else ""
        print(f"{indent}0x{pos:010x}  {format_fourcc(box_type):<8}  size={box_size:>12}{suffix}")

        if depth < max_depth:
            if box_type in CONTAINER_BOXES:
                walk_boxes(f, payload_offset, pos + box_size, depth + 1, max_depth)
            elif box_type in FULLBOX_CONTAINERS and payload_size >= 12:
                # Try ISO FullBox (+4 bytes) vs QuickTime container (+0 bytes)
                f.seek(payload_offset + 4)
                probe_full = f.read(8)
                f.seek(payload_offset)
                probe_qt = f.read(8)
                full_sz = struct.unpack(">I", probe_full[:4])[0] if len(probe_full) == 8 else 0
                qt_sz = struct.unpack(">I", probe_qt[:4])[0] if len(probe_qt) == 8 else 0
                if 8 <= full_sz <= payload_size - 4 and all(32 <= b <= 126 for b in probe_full[4:8]):
                    walk_boxes(f, payload_offset + 4, pos + box_size, depth + 1, max_depth)
                elif 8 <= qt_sz <= payload_size and all(32 <= b <= 126 for b in probe_qt[4:8]):
                    walk_boxes(f, payload_offset, pos + box_size, depth + 1, max_depth)
            elif box_type == b"stsd" and payload_size >= 16:
                # stsd has 4B version/flags + 4B entry_count, then sample entry boxes
                walk_boxes(f, payload_offset + 8, pos + box_size, depth + 1, max_depth)

        pos += box_size


def main() -> int:
    if len(sys.argv) < 2:
        print("Usage: python inspect_osv_atoms.py <path-to-osv-or-lrf>", file=sys.stderr)
        return 2
    target = Path(sys.argv[1])
    size = target.stat().st_size
    print(f"File: {target} ({size} bytes)")
    with target.open("rb") as f:
        walk_boxes(f, 0, size)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
