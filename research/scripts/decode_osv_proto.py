"""Decode ProductMeta protobuf payloads from .OSV djmd tracks and camd box
using the extracted .proto schemas (dvtm_oqb101.proto + dvtm_library.proto).
"""

from __future__ import annotations

import json
import re
import struct
import sys
from pathlib import Path
from typing import Any, BinaryIO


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


def parse_proto_schema(files: list[Path]) -> tuple[dict[str, dict[int, tuple[str, str, bool]]], dict[str, dict[int, str]]]:
    """Minimal parser for our generated .proto files."""
    messages: dict[str, dict[int, tuple[str, str, bool]]] = {}
    enums: dict[str, dict[int, str]] = {}

    for path in files:
        pkg = ""
        stack: list[tuple[str, str]] = []  # ("msg"|"enum", full_name)
        for raw_line in path.read_text(encoding="utf-8").splitlines():
            line = raw_line.split("//", 1)[0].strip()
            if not line:
                continue
            if line.startswith("package "):
                pkg = line[len("package ") :].rstrip(";").strip()
                continue
            m_msg = re.match(r"^message\s+(\w+)\s*\{$", line)
            if m_msg:
                name = m_msg.group(1)
                prefix = stack[-1][1] if stack else pkg
                full = f".{prefix}.{name}" if prefix else f".{name}"
                stack.append(("msg", full))
                messages.setdefault(full, {})
                continue
            m_enum = re.match(r"^enum\s+(\w+)\s*\{$", line)
            if m_enum:
                name = m_enum.group(1)
                prefix = stack[-1][1].lstrip(".") if stack else pkg
                full = f".{prefix}.{name}" if prefix else f".{name}"
                stack.append(("enum", full))
                enums.setdefault(full, {})
                continue
            if line == "}":
                if stack:
                    stack.pop()
                continue
            if not stack:
                continue
            kind, cur_name = stack[-1]
            if kind == "enum":
                m_ev = re.match(r"^(\w+)\s*=\s*(-?\d+);$", line)
                if m_ev:
                    enums[cur_name][int(m_ev.group(2))] = m_ev.group(1)
            elif kind == "msg":
                m_fld = re.match(r"^(repeated\s+)?([\w.]+)\s+(\w+)\s*=\s*(\d+);$", line)
                if m_fld:
                    repeated = bool(m_fld.group(1))
                    ftype = m_fld.group(2)
                    fname = m_fld.group(3)
                    fnum = int(m_fld.group(4))
                    messages[cur_name][fnum] = (fname, ftype, repeated)
    return messages, enums


def decode_msg(
    buf: bytes,
    msg_type: str,
    messages: dict[str, dict[int, tuple[str, str, bool]]],
    enums: dict[str, dict[int, str]],
) -> dict[str, Any]:
    schema = messages.get(msg_type, {})
    out: dict[str, Any] = {}
    pos = 0
    while pos < len(buf):
        tag, pos = read_varint(buf, pos)
        fnum = tag >> 3
        wt = tag & 7
        fname, ftype, repeated = schema.get(fnum, (f"field_{fnum}", "unknown", False))

        if wt == 0:
            val, pos = read_varint(buf, pos)
            if ftype in enums:
                decoded: Any = enums[ftype].get(val, val)
            elif ftype == "bool":
                decoded = bool(val)
            elif ftype in ("sint32", "sint64"):
                decoded = (val >> 1) ^ -(val & 1)
            else:
                decoded = val
        elif wt == 1:
            raw = buf[pos : pos + 8]
            pos += 8
            decoded = struct.unpack("<d", raw)[0] if ftype == "double" else struct.unpack("<Q", raw)[0]
        elif wt == 2:
            ln, pos = read_varint(buf, pos)
            raw = buf[pos : pos + ln]
            pos += ln
            if ftype == "string":
                decoded = raw.decode("utf-8", errors="replace")
            elif ftype == "bytes":
                decoded = raw.hex()
            elif ftype in messages:
                decoded = decode_msg(raw, ftype, messages, enums)
            elif repeated and ftype in ("uint32", "int32", "float", "double"):
                # Packed repeated scalar
                packed = []
                if ftype == "float":
                    for i in range(0, len(raw), 4):
                        packed.append(round(struct.unpack("<f", raw[i : i + 4])[0], 6))
                elif ftype == "double":
                    for i in range(0, len(raw), 8):
                        packed.append(struct.unpack("<d", raw[i : i + 8])[0])
                else:
                    p = 0
                    while p < len(raw):
                        v, p = read_varint(raw, p)
                        packed.append(v)
                out.setdefault(fname, []).extend(packed)
                continue
            else:
                decoded = f"<{len(raw)}B:{raw[:32].hex()}>"
        elif wt == 5:
            raw = buf[pos : pos + 4]
            pos += 4
            decoded = round(struct.unpack("<f", raw)[0], 6) if ftype == "float" else struct.unpack("<I", raw)[0]
        else:
            raise ValueError(f"Unsupported wire type {wt}")

        if repeated:
            out.setdefault(fname, []).append(decoded)
        else:
            out[fname] = decoded
    return out


def iter_boxes(f: BinaryIO, start: int, end: int):
    pos = start
    while pos + 8 <= end:
        f.seek(pos)
        sz, btype = struct.unpack(">I4s", f.read(8))
        hlen = 8
        if sz == 1:
            sz = struct.unpack(">Q", f.read(8))[0]
            hlen = 16
        elif sz == 0:
            sz = end - pos
        if sz < hlen or pos + sz > end:
            break
        yield pos, sz, btype, pos + hlen, pos + sz
        pos += sz


def read_track_samples(f: BinaryIO, trak_p: int, trak_e: int, count: int = 2) -> list[bytes]:
    def find(pos, end, t):
        for bs, bsz, bt, ps, be in iter_boxes(f, pos, end):
            if bt == t:
                return ps, be
        return None

    mdia = find(trak_p, trak_e, b"mdia")
    minf = find(mdia[0], mdia[1], b"minf")
    stbl = find(minf[0], minf[1], b"stbl")
    stsz_p, _ = find(stbl[0], stbl[1], b"stsz")
    stco = find(stbl[0], stbl[1], b"stco")
    co64 = find(stbl[0], stbl[1], b"co64")

    f.seek(stsz_p + 4)
    sample_sz, n_samples = struct.unpack(">II", f.read(8))
    sizes = [sample_sz] * n_samples if sample_sz else list(struct.unpack(f">{n_samples}I", f.read(n_samples * 4)))
    if stco is not None:
        f.seek(stco[0] + 4)
        n_chunks = struct.unpack(">I", f.read(4))[0]
        offsets = list(struct.unpack(f">{n_chunks}I", f.read(n_chunks * 4)))
    elif co64 is not None:
        f.seek(co64[0] + 4)
        n_chunks = struct.unpack(">I", f.read(4))[0]
        offsets = list(struct.unpack(f">{n_chunks}Q", f.read(n_chunks * 8)))
    else:
        return []

    out = []
    for i in range(min(count, len(sizes), len(offsets))):
        f.seek(offsets[i])
        out.append(f.read(sizes[i]))
    return out


def main() -> int:
    osv_path = Path(sys.argv[1])
    messages, enums = parse_proto_schema([
        Path("research/dumps/proto_library/dvtm_library.proto"),
        Path("research/dumps/proto_oqb101/dvtm_oqb101.proto"),
    ])

    size = osv_path.stat().st_size
    with osv_path.open("rb") as f:
        moov = next(x for x in iter_boxes(f, 0, size) if x[2] == b"moov")
        meta_traks = []
        for _, _, bt, tp, te in iter_boxes(f, moov[3], moov[4]):
            if bt == b"trak":
                mdia = next(x for x in iter_boxes(f, tp, te) if x[2] == b"mdia")
                hdlr = next(x for x in iter_boxes(f, mdia[3], mdia[4]) if x[2] == b"hdlr")
                f.seek(hdlr[3] + 8)
                htype = f.read(4)
                f.seek(hdlr[3] + 24)
                hname = f.read(hdlr[4] - (hdlr[3] + 24)).split(b"\x00", 1)[0].decode("utf-8", "replace")
                if htype == b"meta" and "meta" in hname:
                    meta_traks.append((hname, tp, te))

        for idx, (hname, tp, te) in enumerate(meta_traks, 1):
            samples = read_track_samples(f, tp, te, count=2)
            print(f"=== djmd Track #{idx} ({hname}) ===")
            for s_idx, raw in enumerate(samples):
                decoded = decode_msg(raw, ".oqb101.ProductMeta", messages, enums)
                print(f"--- Sample {s_idx} ({len(raw)} B) ---")
                print(json.dumps(decoded, indent=2, ensure_ascii=False))

        camd = next((x for x in iter_boxes(f, 0, size) if x[2] == b"camd"), None)
        if camd:
            print(f"\n=== camd embedded container @ 0x{camd[0]:x} ({camd[1]} B) ===")
            c_start, c_end = camd[3], camd[4]
            for bs, bsz, bt, ps, be in iter_boxes(f, c_start, c_end):
                print(f"  0x{bs - c_start:08x} {bt.decode('latin1')} size={bsz}")
                if bt == b"moov":
                    for tbs, tbsz, tbt, tps, tbe in iter_boxes(f, ps, be):
                        print(f"    0x{tbs - c_start:08x} {tbt.decode('latin1')} size={tbsz}")
                        if tbt == b"trak":
                            s = read_track_samples(f, tps, tbe, count=1)
                            if s:
                                # Note: offsets in camd's stco are relative to camd payload start!
                                pass
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
