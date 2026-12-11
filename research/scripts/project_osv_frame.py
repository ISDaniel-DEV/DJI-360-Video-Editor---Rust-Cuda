"""Render one dual-fisheye frame to test candidate OSV lens conventions."""

from __future__ import annotations

import argparse
import math
import subprocess
from io import BytesIO
from pathlib import Path

import numpy as np
from PIL import Image

from decode_osv_proto import decode_msg, iter_boxes, parse_proto_schema, read_track_samples


def load_lenses(source: Path) -> tuple[dict, dict]:
    dumps = Path(__file__).resolve().parents[1] / "dumps"
    messages, enums = parse_proto_schema([
        dumps / "proto_library/dvtm_library.proto",
        dumps / "proto_oqb101/dvtm_oqb101.proto",
    ])
    with source.open("rb") as stream:
        moov = next(box for box in iter_boxes(stream, 0, source.stat().st_size) if box[2] == b"moov")
        for _, _, kind, start, end in iter_boxes(stream, *moov[3:]):
            if kind != b"trak":
                continue
            mdia = next(box for box in iter_boxes(stream, start, end) if box[2] == b"mdia")
            hdlr = next(box for box in iter_boxes(stream, *mdia[3:]) if box[2] == b"hdlr")
            stream.seek(hdlr[3] + 8)
            if stream.read(4) != b"meta":
                continue
            stream.seek(hdlr[3] + 24)
            if stream.read(8) != b"CAM meta":
                continue
            sample, = read_track_samples(stream, start, end, count=1)
            meta = decode_msg(sample, ".oqb101.ProductMeta", messages, enums)
            params = meta.get("stream_meta", {}).get("pano_dewarp_params")
            if params:
                return params["native_refine_master"], params["native_refine_slave"]
    raise ValueError("No native_refine master/slave calibration in CAM meta")


def decode_frame(source: Path, ffmpeg: str, stream: int, timestamp: float) -> np.ndarray:
    data = subprocess.run(
        [ffmpeg, "-hide_banner", "-loglevel", "error", "-ss", str(timestamp), "-i",
         str(source), "-map", f"0:v:{stream}", "-frames:v", "1", "-f", "image2pipe",
         "-c:v", "ppm", "-pix_fmt", "rgb24", "pipe:1"],
        stdout=subprocess.PIPE, check=True,
    ).stdout
    if not data:
        raise ValueError(f"No decoded frame for video track {stream} at {timestamp}s")
    with Image.open(BytesIO(data)) as frame:
        return np.asarray(frame.convert("RGB"))


def equirect_rays(width: int) -> np.ndarray:
    height = width // 2
    lon = ((np.arange(width) + 0.5) / width - 0.5) * (2 * np.pi)
    lat = (0.5 - (np.arange(height) + 0.5) / height) * np.pi
    lon, lat = np.meshgrid(lon, lat)
    return np.stack((np.sin(lon) * np.cos(lat), np.cos(lon) * np.cos(lat), np.sin(lat)), axis=-1)


def rotation(lens: dict) -> np.ndarray:
    q = lens["cam_extri_q"]
    values = np.array([q[f"quaternion_{component}"] for component in "wxyz"])
    w, x, y, z = values / np.linalg.norm(values)
    return np.array([
        [1 - 2 * (y*y + z*z), 2 * (x*y - w*z), 2 * (x*z + w*y)],
        [2 * (x*y + w*z), 1 - 2 * (x*x + z*z), 2 * (y*z - w*x)],
        [2 * (x*z - w*y), 2 * (y*z + w*x), 1 - 2 * (x*x + y*y)],
    ])


def project(rays: np.ndarray, lens: dict, frame: np.ndarray, fov: float,
            terms: int, transpose: bool, tangent: bool) -> tuple[np.ndarray, np.ndarray]:
    height, width = frame.shape[:2]
    if lens["lens_model"] != 8 or (width, height) != (lens["width"], lens["height"]):
        raise ValueError("This experiment expects model 8 and full calibration-size tracks")
    matrix = rotation(lens)
    x, y, z = np.moveaxis(rays @ (matrix if transpose else matrix.T), -1, 0)
    radius = np.hypot(x, y)
    theta = np.arctan2(radius, z)
    radial = theta * np.polynomial.polynomial.polyval(
        theta**2, [1.0, *(lens[f"k{i}"] for i in range(1, terms + 1))],
    )
    radial_scale = np.divide(radial, radius, out=np.zeros_like(radius), where=radius > 1e-12)
    x, y = x * radial_scale, y * radial_scale
    if tangent:
        # Candidate only: Brown tangential distortion applied after the angular polynomial.
        p1, p2 = lens["p"]
        r2 = x*x + y*y
        x, y = x + 2*p1*x*y + p2*(r2 + 2*x*x), y + p1*(r2 + 2*y*y) + 2*p2*x*y
    u = lens["cx"] + lens["fx"] * x
    v = lens["cy"] + lens["fy"] * y

    alpha = np.clip((math.radians(fov / 2) - theta) / math.radians(4), 0, 1)
    alpha = alpha**2 * (3 - 2*alpha)
    alpha *= (u >= 0) & (v >= 0) & (u <= width - 1) & (v <= height - 1)
    u, v = np.clip(u, 0, width - 1), np.clip(v, 0, height - 1)
    x0, y0 = u.astype(np.intp), v.astype(np.intp)
    x1, y1 = np.minimum(x0 + 1, width - 1), np.minimum(y0 + 1, height - 1)
    dx, dy = (u - x0)[..., None], (v - y0)[..., None]
    top = frame[y0, x0] * (1 - dx) + frame[y0, x1] * dx
    bottom = frame[y1, x0] * (1 - dx) + frame[y1, x1] * dx
    return top * (1 - dy) + bottom * dy, alpha


def overlap_score(images: tuple[np.ndarray, ...], alphas: tuple[np.ndarray, ...]) -> tuple[int, float]:
    both = (alphas[0] > 0.15) & (alphas[1] > 0.15)
    # Use horizontal luma gradients to reduce sensitivity to inter-lens exposure.
    # Exclude the bottom third, where the housing or mount may occlude the lenses.
    valid = both[:, 1:] & both[:, :-1]
    valid[2 * len(valid) // 3:] = False
    vectors = []
    for image in images:
        luma = image @ np.array([0.2126, 0.7152, 0.0722])
        values = np.diff(luma, axis=1)[valid]
        vectors.append(values - values.mean() if len(values) else values)
    norm = np.linalg.norm(vectors[0]) * np.linalg.norm(vectors[1])
    return int(valid.sum()), float(vectors[0] @ vectors[1] / norm) if norm else math.nan


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--ffmpeg", default="ffmpeg")
    parser.add_argument("--master-track", type=int, choices=(0, 1), default=1,
                        help="Zero-based video index of the master lens (Osmo 360 default: 1)")
    parser.add_argument("--width", type=int, default=1536)
    parser.add_argument("--time", type=float, default=0.0)
    args = parser.parse_args()
    if args.width < 4 or args.width % 2:
        parser.error("--width must be even and at least 4")
    if not math.isfinite(args.time) or args.time < 0:
        parser.error("--time must be finite and nonnegative")

    lenses = load_lenses(args.source)
    frames = [
        decode_frame(args.source, args.ffmpeg, track, args.time)
        for track in (args.master_track, 1 - args.master_track)
    ]
    rays = equirect_rays(args.width)
    for name, terms, transpose, tangent in [
        ("5 terms / direct quaternion", 5, False, False),
        ("4 terms / direct quaternion", 4, False, False),
        ("5 terms / transposed quaternion", 5, True, False),
        ("5 terms / direct quaternion / Brown candidate", 5, False, True),
    ]:
        colors, alphas = zip(*(
            project(rays, lens, frame, 195.18, terms, transpose, tangent)
            for lens, frame in zip(lenses, frames)
        ))
        count, score = overlap_score(colors, alphas)
        print(f"{name}: overlap={count} gradient_NCC={score:.4f}")
        if terms == 5 and not transpose and not tangent:
            total = (alphas[0] + alphas[1])[..., None]
            merged = colors[0] * alphas[0][..., None] + colors[1] * alphas[1][..., None]
            merged = np.divide(merged, total, out=np.zeros_like(merged), where=total > 0)
            Image.fromarray(np.rint(merged).astype(np.uint8)).save(args.output)
            print(f"Coverage: {100 * np.mean(total > 0):.2f}%")


if __name__ == "__main__":
    main()
