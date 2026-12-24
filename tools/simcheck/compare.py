"""Compare RouterCraft's simulated grid (simdump .f32 + .json) with the reference (.npy).

    python compare.py PREFIX REF.npy [--paint 0.02]

Prints how far apart they are at every grid point, and how many points would be coloured
differently (cut through a paint layer `--paint` mm thick or not).

With --job and --radius (a flat bit), points that differ by more than 0.0005 mm are checked
for a rim tie: the point lies exactly on the edge of the bit's footprint (distance to a pass
equal to the radius) at the depth RouterCraft shows. RouterCraft counts that touch; the reference,
standing the bit at separate points, can only land on it by luck.
"""
import argparse, json
import numpy as np

ap = argparse.ArgumentParser()
ap.add_argument('prefix'); ap.add_argument('ref')
ap.add_argument('--paint', type=float, default=0.02)
ap.add_argument('--job', help='the G-code: explain points that differ (rim ties)')
ap.add_argument('--radius', type=float, help='flat bit radius for --job (mm)')
a = ap.parse_args()
g = json.load(open(a.prefix + '.json'))
H = np.fromfile(a.prefix + '.f32', dtype='<f4').reshape(g['ny'], g['nx']).astype(np.float64)
R = np.load(a.ref).astype(np.float64)
d = R - H  # reference minus RouterCraft: >= 0 when RouterCraft is exact and the reference samples
# The uncut top: flat, or the measured surface of a leveled job (simdump writes its map).
S = np.full(H.shape, float(g['top']))
lv = g.get('level')
if lv:
    m = lv['map']
    Z = np.array(m['z'], dtype=np.float64).reshape(m['ny'], m['nx'])
    X = g['x0'] + np.arange(g['nx']) * g['res']
    Y = g['y0'] + np.arange(g['ny']) * g['res']
    fx = np.clip((X - m['x0']) / m['dx'], 0, m['nx'] - 1)[None, :]
    fy = np.clip((Y - m['y0']) / m['dy'], 0, m['ny'] - 1)[:, None]
    ix = np.minimum(np.floor(fx).astype(int), m['nx'] - 2); iy = np.minimum(np.floor(fy).astype(int), m['ny'] - 2)
    tx, ty = fx - ix, fy - iy
    a_ = Z[iy, ix] * (1 - tx) + Z[iy, ix + 1] * tx
    b_ = Z[iy + 1, ix] * (1 - tx) + Z[iy + 1, ix + 1] * tx
    S = S + a_ * (1 - ty) + b_ * ty - lv['ref']
cutmask = (R < S - 1e-4) | (H < S - 1e-4)
print(f"grid {g['nx']} x {g['ny']} = {H.size:,} points at {g['res']:.4f} mm")
print(f"points either one cut: {np.count_nonzero(cutmask):,}")
for lim in (0.0005, 0.001, 0.002, 0.005, 0.01):
    print(f"  differ by more than {lim:.4f} mm: {np.count_nonzero(np.abs(d) > lim):,}")
print(f"largest: reference higher by {d.max():.5f} mm, RouterCraft higher by {-d.min():.5f} mm")
print(f"mean |difference| over cut points: {np.abs(d[cutmask]).mean() if cutmask.any() else 0:.6f} mm")

if a.job and a.radius:
    import sys, os
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    import ref_sim
    jj, ii = np.nonzero(np.abs(d) > 0.0005)
    px = g['x0'] + ii * g['res']; py = g['y0'] + jj * g['res']; hv = H[jj, ii]
    ms = np.array([m[:6] for m in ref_sim.moves(open(a.job).read())])
    ms = ms[np.minimum(ms[:, 2], ms[:, 5]) < S.max() + 0.5] if len(ms) else ms
    gap = np.full(len(px), np.inf)
    for (ax, ay, az, bx, by, bz) in ms:
        vx, vy, vz = bx - ax, by - ay, bz - az; L2 = vx * vx + vy * vy
        t = np.clip(((px - ax) * vx + (py - ay) * vy) / L2, 0, 1) if L2 > 0 else np.zeros_like(px)
        dist = np.hypot(px - (ax + t * vx), py - (ay + t * vy))
        ok = np.abs(np.maximum(az + t * vz, g['bottom']) - hv) < 2e-4
        gap = np.where(ok, np.minimum(gap, np.abs(dist - a.radius)), gap)
    tie = gap < 1e-6
    print(f"of the {len(px):,} points apart by more than 0.0005 mm: {np.count_nonzero(tie):,} are rim ties, {np.count_nonzero(~tie):,} are not")
