"""PNG frames to AVIF, in parallel.  uv run --with pillow python encode.py IN OUT WIDTH QUALITY [PREFIX]"""
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from PIL import Image
src, out, width, q = Path(sys.argv[1]), Path(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
prefix = sys.argv[5] if len(sys.argv) > 5 else ""
out.mkdir(parents=True, exist_ok=True)
def one(f):
    im = Image.open(f).convert("RGB")
    if im.width != width:
        im = im.resize((width, round(im.height * width / im.width)), Image.LANCZOS)
    # Full colour detail: small saturated boxes on yellow smear when chroma is halved.
    im.save(out / f"{prefix}{f.stem[1:]}.avif", quality=q, speed=5, subsampling="4:4:4")
with ThreadPoolExecutor(6) as pool:
    list(pool.map(one, sorted(src.glob("f*.png"))))
print(len(list(out.glob("*.avif"))), "frames,", sum(f.stat().st_size for f in out.glob("*.avif")) // 1024, "KB")
