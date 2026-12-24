"""PNG frames to WebP, in parallel.  uv run --with pillow python encode.py IN OUT WIDTH QUALITY"""
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from PIL import Image
src, out, width, q = Path(sys.argv[1]), Path(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
out.mkdir(parents=True, exist_ok=True)
def one(f):
    im = Image.open(f).convert("RGB")
    im = im.resize((width, round(im.height * width / im.width)), Image.LANCZOS)
    im.save(out / f"{f.stem[1:]}.webp", quality=q, method=5)
with ThreadPoolExecutor(6) as pool:
    list(pool.map(one, sorted(src.glob("f*.png"))))
print(len(list(out.glob("*.webp"))), "frames,", sum(f.stat().st_size for f in out.glob("*.webp")) // 1024, "KB")
