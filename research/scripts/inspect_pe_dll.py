"""Inspect PE exports and targeted ASCII strings inside Windows DLLs (stdlib only)."""

from __future__ import annotations

import re
import struct
import sys
from pathlib import Path


def rva_to_offset(sections: list[tuple[int, int, int, int]], rva: int) -> int | None:
    for v_addr, v_size, raw_ptr, raw_size in sections:
        span = max(v_size, raw_size)
        if v_addr <= rva < v_addr + span:
            return raw_ptr + (rva - v_addr)
    return None


def parse_pe_exports(data: bytes) -> list[str]:
    if data[:2] != b"MZ":
        return []
    pe_off = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe_off : pe_off + 4] != b"PE\x00\x00":
        return []
    coff_off = pe_off + 4
    _machine, num_sections, _ts, _sym_ptr, _num_sym, opt_size, _chars = struct.unpack_from("<HHIIIHH", data, coff_off)
    opt_off = coff_off + 20
    magic = struct.unpack_from("<H", data, opt_off)[0]
    if magic == 0x20B:  # PE32+
        export_rva, export_sz = struct.unpack_from("<II", data, opt_off + 112)
    elif magic == 0x10B:  # PE32
        export_rva, export_sz = struct.unpack_from("<II", data, opt_off + 96)
    else:
        return []

    sec_off = opt_off + opt_size
    sections = []
    for i in range(num_sections):
        s = sec_off + i * 40
        v_size, v_addr, raw_size, raw_ptr = struct.unpack_from("<IIII", data, s + 8)
        sections.append((v_addr, v_size, raw_ptr, raw_size))

    if export_rva == 0 or export_sz == 0:
        return []
    exp_off = rva_to_offset(sections, export_rva)
    if exp_off is None:
        return []

    _flags, _ts, _maj, _min, _name_rva, _base, _num_funcs, num_names, _funcs_rva, names_rva, _ords_rva = (
        struct.unpack_from("<IIHHIIIIIII", data, exp_off)
    )
    names_off = rva_to_offset(sections, names_rva)
    if names_off is None:
        return []

    exports = []
    for i in range(num_names):
        nrva = struct.unpack_from("<I", data, names_off + i * 4)[0]
        noff = rva_to_offset(sections, nrva)
        if noff is not None:
            end = data.find(b"\x00", noff, noff + 512)
            if end != -1:
                exports.append(data[noff:end].decode("utf-8", errors="replace"))
    return exports


def find_interesting_strings(data: bytes, pattern: re.Pattern[bytes], limit: int = 120) -> list[str]:
    seen: list[str] = []
    seen_set: set[str] = set()
    for m in re.finditer(rb"[\x20-\x7e\r\n\t]{8,2000}", data):
        chunk = m.group(0)
        if pattern.search(chunk):
            s = chunk.decode("utf-8", errors="replace").strip()
            if s not in seen_set:
                seen_set.add(s)
                seen.append(s)
                if len(seen) >= limit:
                    break
    return seen


def main() -> int:
    if len(sys.argv) < 2:
        print("Usage: python inspect_pe_dll.py <dll-path> [regex]")
        return 2
    path = Path(sys.argv[1])
    kw = sys.argv[2] if len(sys.argv) >= 3 else r"(lens_model|dewarp|fisheye|equirect|stitch|seam|blend|shader|glsl|__global__|pano|eis|imu|vsync|readout|itd|lro|kannala|kb8|mei|omni)"
    data = path.read_bytes()
    exports = parse_pe_exports(data)
    print(f"=== {path.name} ({len(data)} B) | exports={len(exports)} ===")
    for e in exports[:120]:
        print(f"  EXP: {e}")
    if len(exports) > 120:
        print(f"  ... ({len(exports) - 120} more exports)")

    pat = re.compile(kw.encode("utf-8"), re.IGNORECASE)
    strs = find_interesting_strings(data, pat, limit=100)
    print(f"\n--- Matching strings ({len(strs)}) ---")
    for s in strs:
        print(f"  STR: {s[:240]}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
