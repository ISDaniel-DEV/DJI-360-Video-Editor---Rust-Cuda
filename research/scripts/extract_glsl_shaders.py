"""Extract embedded GLSL shader sources from DLLs into research/dumps/shaders/."""

from __future__ import annotations

import re
import sys
from pathlib import Path


def extract_shaders(dll_path: Path, out_dir: Path) -> int:
    data = dll_path.read_bytes()
    out_dir.mkdir(parents=True, exist_ok=True)
    # Match null-terminated or printable blocks containing '#version' or 'void main()' with GLSL keywords
    shaders = []
    for m in re.finditer(rb"[\x09\x0a\x0d\x20-\x7e]{60,32000}", data):
        text = m.group(0).decode("utf-8", errors="replace")
        if ("#version " in text or ("void main()" in text and ("uniform " in text or "gl_Position" in text or "fragColor" in text or "imageStore" in text))):
            shaders.append((m.start(), text.strip()))

    print(f"{dll_path.name}: extracted {len(shaders)} shader blocks -> {out_dir}")
    for idx, (off, src) in enumerate(shaders, 1):
        ext = "comp" if "local_size_x" in src else ("vert" if "gl_Position" in src else "frag")
        first_line = src.splitlines()[0][:80]
        fname = out_dir / f"{dll_path.stem}_{idx:03d}_0x{off:06x}.{ext}"
        fname.write_text(src + "\n", encoding="utf-8")
        print(f"  [{idx:03d}] {fname.name} ({len(src)} chars) | {first_line}")
    return len(shaders)


if __name__ == "__main__":
    out_base = Path("research/dumps/shaders")
    for p in sys.argv[1:]:
        dp = Path(p)
        extract_shaders(dp, out_base / dp.stem)
