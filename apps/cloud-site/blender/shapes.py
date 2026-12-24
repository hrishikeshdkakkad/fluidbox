"""The neck between two boxes as they part, as meshes. Writes shapes.npz.

  uv run --with numpy --with scikit-image python shapes.py OUT.npz
"""
import sys
import numpy as np
from skimage.measure import marching_cubes

HALF, ROUND, K, N = 0.5, 0.13, 0.40, 46
WALL = 0.03                                 # the case has thickness: an outer and an inner face
DS = np.linspace(0, 1.36, N)


def box(x, y, z):
    q = [np.abs(v) - (HALF - ROUND) for v in (x, y, z)]
    out = np.sqrt(sum(np.maximum(v, 0) ** 2 for v in q))
    return out + np.minimum(np.maximum(np.maximum(*q[:2]), q[2]), 0) - ROUND


def smin(a, b, k):
    h = np.maximum(k - np.abs(a - b), 0) / k
    return np.minimum(a, b) - h * h * k / 4


step = 0.02
xs = np.arange(-1.34, 1.34 + step, step)
ys = np.arange(-0.64, 0.64 + step, step)
X, Y, Z = np.meshgrid(xs, ys, ys, indexing="ij")
out = {"ds": DS}
for i, d in enumerate(DS):
    # A smooth union swells where the boxes coincide; take that back.
    ease = np.clip(d / 0.9, 0, 1)
    ease = ease * ease * (3 - 2 * ease)
    f = smin(box(X - d / 2, Y, Z), box(X + d / 2, Y, Z), K) + (1 - ease) * K / 4
    v, t, n, _ = marching_cubes(f, 0.0, spacing=(step,) * 3)
    w, u, m, _ = marching_cubes(f, -WALL, spacing=(step,) * 3)
    # The inner face looks inward, and its normals come from the field, not the triangles.
    out[f"v{i}"] = (np.concatenate([v, w]) + np.array([xs[0], ys[0], ys[0]])).astype("f4")
    out[f"f{i}"] = np.concatenate([t, u[:, ::-1] + len(v)]).astype("i4")
    out[f"n{i}"] = np.concatenate([n, -m]).astype("f4")
np.savez_compressed(sys.argv[1], **out)
