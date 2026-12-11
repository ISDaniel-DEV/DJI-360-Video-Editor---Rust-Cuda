"""Inspect tracks, stsd/hvcC details, udta/meta/ilst, djmd/dbgi samples, and camd box in .OSV."""

from __future__ import annotations

import struct
import sys
from pathlib import Path
from typing import BinaryIO


def iter_boxes(f: BinaryIO, start: int, end: int):
    pos = start
    while pos + 8 <= end:
        f.seek(pos)
        hdr = f.read(8)
        if len(hdr) < 8:
            break
        sz, btype = struct.unpack(">I4s", hdr)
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


def read_box(f: BinaryIO, pos: int, end: int, target: bytes):
    for b_start, b_sz, b_type, p_start, b_end in iter_boxes(f, pos, end):
        if b_type == target:
            return b_start, b_sz, p_start, b_end
    return None


def parse_stco(f: BinaryIO, p_start: int) -> list[int]:
    f.seek(p_start)
    ver_flags = f.read(4)
    cnt = struct.unpack(">I", f.read(4))[0]
    return list(struct.unpack(f">{cnt}I", f.read(cnt * 4)))


def parse_stsz(f: BinaryIO, p_start: int) -> list[int]:
    f.seek(p_start)
    _vf = f.read(4)
    sample_size, cnt = struct.unpack(">II", f.read(8))
    if sample_size != 0:
        return [sample_size] * cnt
    return list(struct.unpack(f">{cnt}I", f.read(cnt * 4)))


def parse_stts(f: BinaryIO, p_start: int) -> list[tuple[int, int]]:
    f.seek(p_start)
    _vf = f.read(4)
    cnt = struct.unpack(">I", f.read(4))[0]
    return [struct.unpack(">II", f.read(8)) for _ in range(cnt)]


def inspect_osv(path: Path) -> None:
    size = path.stat().st_size
    with path.open("rb") as f:
        moov = read_box(f, 0, size, b"moov")
        if not moov:
            print("No moov box!")
            return
        _, _, m_p, m_end = moov

        # mvhd
        mvhd = read_box(f, m_p, m_end, b"mvhd")
        if mvhd:
            f.seek(mvhd[2])
            ver = f.read(1)[0]
            f.seek(mvhd[2] + (12 if ver == 0 else 20))
            timescale, duration = struct.unpack(">II" if ver == 0 else ">IQ", f.read(8 if ver == 0 else 12))
            print(f"mvhd: timescale={timescale}, duration={duration} ({duration / timescale:.3f}s)")

        # tracks
        t_idx = 0
        for _, _, b_type, t_p, t_end in iter_boxes(f, m_p, m_end):
            if b_type != b"trak":
                continue
            t_idx += 1
            tkhd = read_box(f, t_p, t_end, b"tkhd")
            tid = width = height = 0
            if tkhd:
                f.seek(tkhd[2])
                ver = f.read(1)[0]
                f.seek(tkhd[2] + (12 if ver == 0 else 20))
                tid = struct.unpack(">I", f.read(4))[0]
                f.seek(tkhd[3] - 8)
                w_fx, h_fx = struct.unpack(">II", f.read(8))
                width, height = w_fx / 65536.0, h_fx / 65536.0

            mdia = read_box(f, t_p, t_end, b"mdia")
            if not mdia:
                continue
            mdhd = read_box(f, mdia[2], mdia[3], b"mdhd")
            md_ts = md_dur = 0
            if mdhd:
                f.seek(mdhd[2])
                ver = f.read(1)[0]
                f.seek(mdhd[2] + (12 if ver == 0 else 20))
                md_ts, md_dur = struct.unpack(">II" if ver == 0 else ">IQ", f.read(8 if ver == 0 else 12))

            hdlr = read_box(f, mdia[2], mdia[3], b"hdlr")
            h_type = h_name = ""
            if hdlr:
                f.seek(hdlr[2] + 8)
                h_type = f.read(4).decode("ascii", errors="replace")
                f.seek(hdlr[2] + 24)
                h_name = f.read(max(0, hdlr[3] - (hdlr[2] + 24))).split(b"\x00", 1)[0].decode("utf-8", errors="replace")

            minf = read_box(f, mdia[2], mdia[3], b"minf")
            stbl = read_box(f, minf[2], minf[3], b"stbl") if minf else None
            codec = ""
            extra = ""
            stts_entries = []
            sample_sizes = []
            chunk_offsets = []
            if stbl:
                stsd = read_box(f, stbl[2], stbl[3], b"stsd")
                if stsd:
                    f.seek(stsd[2] + 8)
                    entry_hdr = f.read(8)
                    e_sz, e_type = struct.unpack(">I4s", entry_hdr)
                    codec = e_type.decode("ascii", errors="replace")
                    if e_type in (b"hvc1", b"hev1", b"avc1"):
                        f.seek(stsd[2] + 8 + 32)
                        vw, vh = struct.unpack(">HH", f.read(4))
                        extra = f"coded={vw}x{vh}"
                        # Find hvcC inside sample entry
                        for _, _, sub_t, sub_p, sub_e in iter_boxes(f, stsd[2] + 8 + 86, stsd[2] + 8 + e_sz):
                            if sub_t == b"hvcC":
                                f.seek(sub_p)
                                hvcc = f.read(min(32, sub_e - sub_p))
                                prof_idc = hvcc[1] & 0x1F
                                bit_luma = (hvcc[16] & 0x07) + 8
                                bit_chroma = (hvcc[17] & 0x07) + 8
                                extra += f" hvcC(profile={prof_idc}, bit_depth={bit_luma}/{bit_chroma})"
                            elif sub_t == b"colr":
                                f.seek(sub_p)
                                colr = f.read(min(16, sub_e - sub_p))
                                extra += f" colr={colr[:4].decode('ascii', 'replace')}:{colr[4:].hex()}"

                stts = read_box(f, stbl[2], stbl[3], b"stts")
                if stts:
                    stts_entries = parse_stts(f, stts[2])
                stsz = read_box(f, stbl[2], stbl[3], b"stsz")
                if stsz:
                    sample_sizes = parse_stsz(f, stsz[2])
                stco = read_box(f, stbl[2], stbl[3], b"stco")
                if stco:
                    chunk_offsets = parse_stco(f, stco[2])

            print(
                f"\nTrack #{t_idx} (id={tid}): handler={h_type} ({h_name!r}) codec={codec} "
                f"tkhd={width:.0f}x{height:.0f} ts={md_ts} dur={md_dur} ({md_dur / md_ts if md_ts else 0:.3f}s) "
                f"samples={len(sample_sizes)} chunks={len(chunk_offsets)} stts={stts_entries[:4]} {extra}"
            )
            if sample_sizes:
                print(
                    f"  sample_sizes: min={min(sample_sizes)} max={max(sample_sizes)} "
                    f"first5={sample_sizes[:5]}"
                )
            if h_type == "meta" and chunk_offsets and sample_sizes:
                f.seek(chunk_offsets[0])
                s0 = f.read(min(sample_sizes[0], 160))
                print(f"  sample[0] @ 0x{chunk_offsets[0]:x} ({sample_sizes[0]} B): hex={s0[:64].hex()}")
                ascii_s0 = "".join(chr(b) if 32 <= b <= 126 else "." for b in s0)
                print(f"  sample[0] ascii: {ascii_s0}")

        # udta/meta/ilst
        udta = read_box(f, m_p, m_end, b"udta")
        if udta:
            print("\n--- udta inspection ---")
            for _, b_sz, b_type, p_s, b_e in iter_boxes(f, udta[2], udta[3]):
                tname = b_type.decode("latin1")
                if b_type == b"meta":
                    ilst = read_box(f, p_s + 4, b_e, b"ilst")
                    if ilst:
                        print(f"udta/meta/ilst ({ilst[1]} B):")
                        for _, i_sz, i_type, ip_s, ip_e in iter_boxes(f, ilst[2], ilst[3]):
                            key = i_type.decode("latin1")
                            f.seek(ip_s)
                            raw = f.read(min(i_sz - 8, 200))
                            txt = "".join(chr(b) if 32 <= b <= 126 else "." for b in raw)
                            print(f"  item {key!r} ({i_sz} B): {txt[:120]}")
                elif b_type == b"Xtra":
                    f.seek(p_s)
                    raw = f.read(b_e - p_s)
                    txt = "".join(chr(b) if 32 <= b <= 126 else "." for b in raw)
                    print(f"udta/Xtra ({b_sz} B): {txt}")
                else:
                    f.seek(p_s)
                    raw = f.read(min(b_e - p_s, 128))
                    txt = "".join(chr(b) if 32 <= b <= 126 else "." for b in raw)
                    print(f"udta/{tname!r} ({b_sz} B): {txt}")

        # Top-level camd
        camd = read_box(f, 0, size, b"camd")
        if camd:
            print(f"\n--- camd top-level box @ 0x{camd[0]:x} ({camd[1]} B) ---")
            f.seek(camd[2])
            head = f.read(256)
            print(f"  head hex: {head[:64].hex()}")
            print(f"  head ascii: {''.join(chr(b) if 32 <= b <= 126 else '.' for b in head)}")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        print("Usage: python inspect_osv_payloads.py <path-to-osv>")
        raise SystemExit(2)
    inspect_osv(Path(sys.argv[1]))
