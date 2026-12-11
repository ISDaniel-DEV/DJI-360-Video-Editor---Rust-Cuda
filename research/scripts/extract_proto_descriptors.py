"""Extract embedded FileDescriptorProto blobs from compiled C++ *_proto.dll binaries.

Uses only Python stdlib by decoding the Google Protobuf FileDescriptorProto
wire format directly and reconstructing readable .proto syntax.
"""

from __future__ import annotations

import re
import struct
import sys
from pathlib import Path

FIELD_TYPES = {
    1: "double",
    2: "float",
    3: "int64",
    4: "uint64",
    5: "int32",
    6: "fixed64",
    7: "fixed32",
    8: "bool",
    9: "string",
    10: "group",
    11: "message",
    12: "bytes",
    13: "uint32",
    14: "enum",
    15: "sfixed32",
    16: "sfixed64",
    17: "sint32",
    18: "sint64",
}

LABELS = {1: "optional", 2: "required", 3: "repeated"}


def read_varint(buf: bytes, pos: int) -> tuple[int, int]:
    shift = 0
    val = 0
    while pos < len(buf):
        b = buf[pos]
        pos += 1
        val |= (b & 0x7F) << shift
        if not (b & 0x80):
            return val, pos
        shift += 7
    raise ValueError("Truncated varint")


def parse_message(buf: bytes) -> dict[int, list[tuple[int, object]]]:
    fields: dict[int, list[tuple[int, object]]] = {}
    pos = 0
    while pos < len(buf):
        tag, pos = read_varint(buf, pos)
        field_num = tag >> 3
        wire_type = tag & 0x07
        if field_num == 0:
            raise ValueError("Invalid field_num 0")
        if wire_type == 0:
            val, pos = read_varint(buf, pos)
        elif wire_type == 1:
            if pos + 8 > len(buf):
                raise ValueError("Truncated 64-bit")
            val = buf[pos : pos + 8]
            pos += 8
        elif wire_type == 2:
            length, pos = read_varint(buf, pos)
            if pos + length > len(buf):
                raise ValueError("Truncated length-delimited")
            val = buf[pos : pos + length]
            pos += length
        elif wire_type == 5:
            if pos + 4 > len(buf):
                raise ValueError("Truncated 32-bit")
            val = buf[pos : pos + 4]
            pos += 4
        else:
            raise ValueError(f"Unsupported wire type {wire_type}")
        fields.setdefault(field_num, []).append((wire_type, val))
    return fields


def get_str(fields: dict, num: int) -> str:
    vals = fields.get(num, [])
    if not vals:
        return ""
    wt, raw = vals[0]
    return raw.decode("utf-8", errors="replace") if wt == 2 else ""


def get_int(fields: dict, num: int, default: int = 0) -> int:
    vals = fields.get(num, [])
    if not vals:
        return default
    wt, raw = vals[0]
    return int(raw) if wt == 0 else default


def format_enum(raw: bytes, indent: str = "") -> list[str]:
    f = parse_message(raw)
    name = get_str(f, 1)
    lines = [f"{indent}enum {name} {{"]
    for wt, val_raw in f.get(2, []):
        if wt == 2:
            vf = parse_message(val_raw)
            lines.append(f"{indent}  {get_str(vf, 1)} = {get_int(vf, 2)};")
    lines.append(f"{indent}}}")
    return lines


def format_descriptor(raw: bytes, indent: str = "") -> list[str]:
    f = parse_message(raw)
    name = get_str(f, 1)
    lines = [f"{indent}message {name} {{"]

    for wt, enum_raw in f.get(4, []):
        if wt == 2:
            lines.extend(format_enum(enum_raw, indent + "  "))

    for wt, nested_raw in f.get(3, []):
        if wt == 2:
            lines.extend(format_descriptor(nested_raw, indent + "  "))

    oneofs = [get_str(parse_message(r), 1) for wt, r in f.get(8, []) if wt == 2]
    for wt, field_raw in f.get(2, []):
        if wt == 2:
            ff = parse_message(field_raw)
            fname = get_str(ff, 1)
            fnum = get_int(ff, 3)
            label_id = get_int(ff, 4, 1)
            type_id = get_int(ff, 5, 0)
            type_name = get_str(ff, 6)
            ftype = type_name if type_name else FIELD_TYPES.get(type_id, f"type_{type_id}")
            label = "repeated " if label_id == 3 else ""
            oneof_note = ""
            if 9 in ff:
                idx = get_int(ff, 9)
                if 0 <= idx < len(oneofs):
                    oneof_note = f" // oneof {oneofs[idx]}"
            lines.append(f"{indent}  {label}{ftype} {fname} = {fnum};{oneof_note}")

    lines.append(f"{indent}}}")
    return lines


def try_decode_file_descriptor_at(data: bytes, start: int) -> tuple[str, list[str]] | None:
    # A FileDescriptorProto starts with tag 0x0a (<len> <name.proto>)
    # Walk valid protobuf fields from start until an invalid tag/truncation, or find minimal complete prefix
    pos = start
    end_limit = min(len(data), start + 512 * 1024)
    last_good = start
    try:
        while pos < end_limit:
            tag, next_pos = read_varint(data, pos)
            fn = tag >> 3
            wt = tag & 7
            if fn == 0 or fn > 20:
                break
            if wt == 0:
                _, pos = read_varint(data, next_pos)
            elif wt == 1:
                pos = next_pos + 8
            elif wt == 2:
                ln, pos = read_varint(data, next_pos)
                if pos + ln > len(data):
                    break
                pos += ln
            elif wt == 5:
                pos = next_pos + 4
            else:
                break
            last_good = pos
            # FileDescriptorProto in C++ static arrays is null-terminated or padded; check if next byte is 0x00
            if pos < len(data) and data[pos] == 0:
                # Peek if valid fields continue (unlikely if 0x00 tag)
                break
    except ValueError:
        pass

    if last_good <= start + 10:
        return None
    blob = data[start:last_good]
    try:
        top = parse_message(blob)
    except ValueError:
        return None
    name = get_str(top, 1)
    if not name.endswith(".proto"):
        return None
    pkg = get_str(top, 2)
    syntax = get_str(top, 12) or "proto2"
    lines = [f"// Extracted from binary ({len(blob)} bytes)", f'syntax = "{syntax}";']
    if pkg:
        lines.append(f"package {pkg};")
    for wt, dep_raw in top.get(3, []):
        if wt == 2:
            lines.append(f'import "{dep_raw.decode("utf-8", errors="replace")}";')
    lines.append("")
    for wt, enum_raw in top.get(5, []):
        if wt == 2:
            lines.extend(format_enum(enum_raw))
            lines.append("")
    for wt, msg_raw in top.get(4, []):
        if wt == 2:
            lines.extend(format_descriptor(msg_raw))
            lines.append("")
    return name, lines


def main() -> int:
    if len(sys.argv) < 2:
        print("Usage: python extract_proto_descriptors.py <path-to-dll> [out_dir]", file=sys.stderr)
        return 2
    dll_path = Path(sys.argv[1])
    out_dir = Path(sys.argv[2]) if len(sys.argv) >= 3 else None
    data = dll_path.read_bytes()

    found = {}
    for m in re.finditer(rb"\x0a([\x05-\x7f])([A-Za-z0-9_./-]+\.proto)", data):
        name_len = m.group(1)[0]
        proto_name = m.group(2)
        if len(proto_name) != name_len:
            continue
        res = try_decode_file_descriptor_at(data, m.start())
        if res is not None:
            name, lines = res
            found[name] = lines
            print(f"Found: {name} at 0x{m.start():08x} ({len(lines)} lines)")
            if out_dir is not None:
                out_dir.mkdir(parents=True, exist_ok=True)
                target = out_dir / Path(name).name
                target.write_text("\n".join(lines) + "\n", encoding="utf-8")
            else:
                print("\n".join(lines[:120]))
                if len(lines) > 120:
                    print(f"... ({len(lines) - 120} more lines)")
                print("-" * 60)
    if not found:
        print("No embedded FileDescriptorProto found.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
