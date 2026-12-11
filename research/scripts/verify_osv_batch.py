"""Batch verify container structure, codecs, calibration, and IMU fields across all .OSV files."""

from __future__ import annotations

import struct
import sys
from pathlib import Path

from decode_osv_proto import decode_msg, iter_boxes, parse_proto_schema, read_track_samples


def summarize_osv(path: Path, messages, enums) -> dict:
    size = path.stat().st_size
    with path.open("rb") as f:
        top_boxes = [bt.decode("latin1") for _, _, bt, _, _ in iter_boxes(f, 0, size)]
        moov = next(x for x in iter_boxes(f, 0, size) if x[2] == b"moov")

        tracks = []
        meta_track_p = None
        for _, _, bt, tp, te in iter_boxes(f, moov[3], moov[4]):
            if bt != b"trak":
                continue
            mdia = next(x for x in iter_boxes(f, tp, te) if x[2] == b"mdia")
            hdlr = next(x for x in iter_boxes(f, mdia[3], mdia[4]) if x[2] == b"hdlr")
            f.seek(hdlr[3] + 8)
            htype = f.read(4).decode("ascii", "replace")
            f.seek(hdlr[3] + 24)
            hname = f.read(hdlr[4] - (hdlr[3] + 24)).split(b"\x00", 1)[0].decode("utf-8", "replace")
            minf = next(x for x in iter_boxes(f, mdia[3], mdia[4]) if x[2] == b"minf")
            stbl = next(x for x in iter_boxes(f, minf[3], minf[4]) if x[2] == b"stbl")
            stsd = next(x for x in iter_boxes(f, stbl[3], stbl[4]) if x[2] == b"stsd")
            f.seek(stsd[3] + 12)
            codec = f.read(4).decode("ascii", "replace")
            tracks.append(f"{htype}:{codec}")
            if htype == "meta" and "meta" in hname and meta_track_p is None:
                meta_track_p = (tp, te)

        summary = {
            "file": path.name,
            "size_mb": round(size / (1024 * 1024), 1),
            "top": ",".join(top_boxes),
            "tracks": len(tracks),
            "track_types": ",".join(tracks),
        }
        if meta_track_p:
            s0 = read_track_samples(f, meta_track_p[0], meta_track_p[1], count=1)[0]
            dec = decode_msg(s0, ".oqb101.ProductMeta", messages, enums)
            cm = dec.get("clip_meta", {})
            sm = dec.get("stream_meta", {})
            vm = sm.get("video_stream_meta", {})
            fm = dec.get("frame_meta", {})
            imu = fm.get("imu_frame_meta", {}).get("IMU_attitude_after_fusion", {}).get("current_frame", {})
            pdp = sm.get("pano_dewarp_params", {})
            summary.update({
                "model": cm.get("clip_meta_header", {}).get("product_name"),
                "fw": cm.get("clip_meta_header", {}).get("product_firmware_version"),
                "res": f"{vm.get('resolution_width')}x{vm.get('resolution_height')}",
                "fps": round(vm.get("framerate", 0), 2),
                "bits": vm.get("bit_depth"),
                "codec": vm.get("video_codec_type"),
                "color": sm.get("color_mode", {}).get("color_mode", "DEFAULT"),
                "eis": cm.get("eis_status", {}).get("status", "OFF"),
                "imu_hz": cm.get("imu_sampling_rate", {}).get("imu_sampling_rate"),
                "readout_ns": cm.get("sensor_readout_time", {}).get("readout_time"),
                "lens_model": pdp.get("native_refine_master", {}).get("lens_model"),
                "pano_profiles": len(pdp),
                "att_per_frame_s0": len(imu.get("attitude", [])),
            })
        return summary


def main() -> int:
    root = Path(sys.argv[1])
    messages, enums = parse_proto_schema([
        Path("research/dumps/proto_library/dvtm_library.proto"),
        Path("research/dumps/proto_oqb101/dvtm_oqb101.proto"),
    ])
    for p in sorted(root.glob("*.OSV")):
        info = summarize_osv(p, messages, enums)
        print(
            f"{info['file']} | {info['size_mb']} MiB | {info['res']}@{info['fps']} {info['bits']}bit "
            f"| color={info['color']} eis={info['eis']} | imu={info['imu_hz']}Hz att0={info['att_per_frame_s0']} "
            f"| lens_model={info['lens_model']} profiles={info['pano_profiles']} | tracks={info['track_types']} | top={info['top']}"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
