"""Independent reference for RouterCraft's cut preview.

Written from scratch, sharing no code with the Rust simulator (gantry-tools heightmap.rs):
its own G-code reader, its own arc splitting (GRBL's mc_arc rule), its own bit shapes and a
different method. The Rust code works out, for each grid point, the exact lowest point of
each move in closed form. This one does what a machinist would draw by hand: it stands the
real bit at closely spaced points along every move (default 0.01 mm apart, finer near a
sharp V tip) and keeps the lowest bit surface over each grid point. Sampling can only miss
a little material between stands, never cut too much, so the reference sits at or a hair
above the true surface; halving the spacing shows it closing in.

    python ref_sim.py JOB.nc GRID.json OUT.npy --bit 101=ball:3.175 --bit 251=flat:6.35

GRID.json gives the grid to fill (x0, y0, res, nx, ny, top, bottom); simdump writes one.
Needs numpy and numba.
"""
import argparse, json, math, re, sys
import numpy as np
from numba import njit, prange

ARC_TOL = 0.002  # GRBL $12 default, mm

# ----------------------------------------------------------------------------- bits
# A bit is a list of (d, h) points of its side, tip to rim, plus the rim radius. Heights
# between points are interpolated along the true curve by sampling it finely here, so the
# profile function in the hot loop is a plain table lookup with linear interpolation on a
# 0.0005 mm step (error < 1e-6 mm for the shapes below).

def bit_profile(spec):
    k = spec.split(':')
    kind = k[0]
    n = [float(v) for v in k[1:]]
    if kind == 'flat':
        R = n[0] / 2
        f = lambda d: 0.0
    elif kind == 'ball':
        R = n[0] / 2
        f = lambda d: R - math.sqrt(max(R * R - d * d, 0.0))
    elif kind == 'bull':
        R, c = n[0] / 2, n[1]
        f = lambda d: 0.0 if d <= R - c else c - math.sqrt(max(c * c - (d - (R - c)) ** 2, 0.0))
    elif kind == 'v':
        R, ang, tip = n[0] / 2, n[1], (n[2] if len(n) > 2 else 0.0)
        t = math.tan(math.radians(ang / 2))
        f = lambda d: 0.0 if d <= tip / 2 else (d - tip / 2) / t
    elif kind == 'taperball':
        # Ball of radius rb at the tip; a cone of half angle a touches it where the sphere's
        # slope equals the cone's (angle 90-a from straight down).
        R, ang, tip = n[0] / 2, n[1], n[2]
        rb, a = tip / 2, math.radians(n[1] / 2)
        d1 = rb * math.cos(a)
        h1 = rb - math.sqrt(rb * rb - d1 * d1)
        f = lambda d: (rb - math.sqrt(max(rb * rb - d * d, 0.0))) if d <= d1 else h1 + (d - d1) / math.tan(a)
    else:
        sys.exit('unknown bit ' + spec)
    step = 0.0005
    m = int(math.ceil(R / step)) + 2
    table = np.array([f(min(i * step, R)) for i in range(m)], dtype=np.float64)
    return R, step, table

# ----------------------------------------------------------------------------- G-code

WORD = re.compile(r'([A-Za-z])\s*([-+]?(?:\d+\.?\d*|\.\d+))')

def strip(line):
    out, depth = [], 0
    for ch in line:
        if ch == ';' and depth == 0:
            break
        if ch == '(':
            depth += 1
        elif ch == ')':
            depth = max(0, depth - 1)
        elif depth == 0:
            out.append(ch)
    return ''.join(out).strip()

def moves(text):
    """Straight moves (x0,y0,z0,x1,y1,z1,tool) the machine makes, arcs split as GRBL does.
    Positions unknown after G53/G28/G30 until every axis is given again."""
    pos = [None, None, None]
    mode, absolute, inch, tool, plane = 0, True, False, None, 17
    out = []
    for raw in text.splitlines():
        code = strip(raw).upper()
        if not code or code.startswith('%') or code.startswith('$'):
            continue
        words = [(m.group(1).upper(), float(m.group(2))) for m in WORD.finditer(code)]
        g = [v for l, v in words if l == 'G']
        w = {l: v for l, v in words if l != 'G'}
        if 'T' in w:
            tool = int(round(w['T']))
        for v in g:
            if v in (0, 1, 2, 3):
                mode = int(v)
            elif v == 90: absolute = True
            elif v == 91: absolute = False
            elif v == 20: inch = True
            elif v == 21: inch = False
            elif v in (17, 18, 19): plane = int(v)
            elif v in (92, 10) or 38 <= v < 39:
                raise SystemExit('ref_sim: unsupported G%s in %r' % (v, raw))
        sc = 25.4 if inch else 1.0
        machine = any(v in (53, 28, 30, 28.1, 30.1) for v in g)
        axes = [w.get(a) for a in 'XYZ']
        if machine:
            for k, a in enumerate(axes):
                if a is not None:
                    pos[k] = None
            continue
        if any(v == 4 for v in g) or all(a is None for a in axes) and not ('I' in w or 'J' in w or 'R' in w):
            continue
        tgt = []
        for k, a in enumerate(axes):
            if a is None: tgt.append(pos[k])
            elif absolute: tgt.append(a * sc)
            else: tgt.append(None if pos[k] is None else pos[k] + a * sc)
        start = pos
        pos = tgt
        if None in start or None in tgt:
            continue
        if mode in (0, 1):
            out.append((*start, *tgt, tool))
            continue
        if plane != 17:
            raise SystemExit('ref_sim: arcs only in G17')
        sx, sy, sz = start
        ex, ey, ez = tgt
        cw = mode == 2
        if 'R' in w:
            r = w['R'] * sc
            dx, dy = ex - sx, ey - sy
            d = math.hypot(dx, dy)
            h = -math.sqrt(max(4 * r * r - d * d, 0.0)) / d
            if not cw: h = -h
            if r < 0: h = -h
            cx, cy = sx + 0.5 * (dx - dy * h), sy + 0.5 * (dy + dx * h)
        else:
            cx, cy = sx + w.get('I', 0.0) * sc, sy + w.get('J', 0.0) * sc
        rx, ry = sx - cx, sy - cy
        tx, ty = ex - cx, ey - cy
        rad = math.hypot(rx, ry)
        ang = math.atan2(rx * ty - ry * tx, rx * tx + ry * ty)
        if cw:
            if ang >= -5e-7: ang -= 2 * math.pi
        elif ang <= 5e-7:
            ang += 2 * math.pi
        segs = int(math.floor(abs(0.5 * ang * rad) / math.sqrt(ARC_TOL * (2 * rad - ARC_TOL)))) if 2 * rad > ARC_TOL else 0
        segs = max(segs, 1)
        a0 = math.atan2(ry, rx)
        px, py, pz = sx, sy, sz
        for i in range(1, segs + 1):
            if i == segs:
                qx, qy = ex, ey
            else:
                qx, qy = cx + rad * math.cos(a0 + ang * i / segs), cy + rad * math.sin(a0 + ang * i / segs)
            qz = sz + (ez - sz) * i / segs
            out.append((px, py, pz, qx, qy, qz, tool))
            px, py, pz = qx, qy, qz
    return out

def level_map(text):
    head = re.search(r'\(Gantry level map: x0=(\S+) y0=(\S+) dx=(\S+) dy=(\S+) nx=(\d+) ny=(\d+) ref=(\S+)\)', text)
    if not head:
        return None
    x0, y0, dx, dy = (float(head.group(i)) for i in range(1, 5))
    nx, ny, ref = int(head.group(5)), int(head.group(6)), float(head.group(7))
    z = np.zeros((ny, nx))
    for m in re.finditer(r'\(Gantry level map row (\d+): ([^)]*)\)', text):
        z[int(m.group(1))] = [float(v) for v in m.group(2).split()]
    return x0, y0, dx, dy, nx, ny, ref, z

def surface(lm, X, Y):
    """Offset of the measured top at points X, Y (bilinear, held flat outside the map)."""
    x0, y0, dx, dy, nx, ny, ref, z = lm
    fx = np.clip((X - x0) / dx, 0, nx - 1)
    fy = np.clip((Y - y0) / dy, 0, ny - 1)
    ix = np.minimum(np.floor(fx).astype(int), nx - 2)
    iy = np.minimum(np.floor(fy).astype(int), ny - 2)
    tx, ty = fx - ix, fy - iy
    a = z[iy, ix] * (1 - tx) + z[iy, ix + 1] * tx
    b = z[iy + 1, ix] * (1 - tx) + z[iy + 1, ix + 1] * tx
    return a * (1 - ty) + b * ty - ref

# ----------------------------------------------------------------------------- stamping

@njit(parallel=True, cache=True)
def stamp_all(H, x0, y0, res, stands, R, step, table, top_max, bands):
    ny, nx = H.shape
    rows = (ny + bands - 1) // bands
    for b in prange(bands):
        lo, hi = b * rows, min(ny, (b + 1) * rows)
        for k in range(stands.shape[0]):
            cx, cy, cz = stands[k, 0], stands[k, 1], stands[k, 2]
            if cz >= top_max:
                continue
            j0 = max(lo, int(math.ceil((cy - R - y0) / res)))
            j1 = min(hi - 1, int(math.floor((cy + R - y0) / res)))
            if j0 > j1:
                continue
            i0 = max(0, int(math.ceil((cx - R - x0) / res)))
            i1 = min(nx - 1, int(math.floor((cx + R - x0) / res)))
            for j in range(j0, j1 + 1):
                dy = y0 + j * res - cy
                for i in range(i0, i1 + 1):
                    dx = x0 + i * res - cx
                    d = math.sqrt(dx * dx + dy * dy)
                    # A grid point exactly on the rim (common: straight passes on round
                    # numbers) is a tie; count it as touched, as RouterCraft does, not lost to
                    # rounding in the last digit.
                    if d > R + 1e-9:
                        continue
                    d = min(d, R)
                    f = d / step
                    m = int(f)
                    z = cz + table[m] + (table[m + 1] - table[m]) * (f - m)
                    if z < H[j, i]:
                        H[j, i] = z

def stands_for(ms, spacing, top_max, R):
    """Points along every move, no more than `spacing` apart, skipping moves above the stock."""
    pts = []
    for (ax, ay, az, bx, by, bz, _t) in ms:
        if min(az, bz) >= top_max:
            continue
        L = math.sqrt((bx - ax) ** 2 + (by - ay) ** 2 + (bz - az) ** 2)
        n = max(1, int(math.ceil(L / spacing)))
        t = np.linspace(0.0, 1.0, n + 1)
        pts.append(np.stack([ax + (bx - ax) * t, ay + (by - ay) * t, az + (bz - az) * t], axis=1))
    return np.concatenate(pts) if pts else np.zeros((0, 3))

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('job'); ap.add_argument('grid'); ap.add_argument('out')
    ap.add_argument('--bit', action='append', default=[], help='T=spec, e.g. 101=ball:3.175')
    ap.add_argument('--default', default='flat:6.35')
    ap.add_argument('--spacing', type=float, default=0.01, help='mm between bit stands')
    ap.add_argument('--flat-top', action='store_true')
    a = ap.parse_args()
    text = open(a.job).read()
    g = json.load(open(a.grid))
    nx, ny, x0, y0, res = g['nx'], g['ny'], g['x0'], g['y0'], g['res']
    top, bottom = g['top'], g['bottom']
    bits = {int(k): v for k, v in (b.split('=') for b in a.bit)}
    X = x0 + np.arange(nx) * res
    Y = y0 + np.arange(ny) * res
    lm = None if a.flat_top else level_map(text)
    if lm is None:
        H = np.full((ny, nx), top, dtype=np.float64)
        top_max = top
    else:
        XX, YY = np.meshgrid(X, Y)
        H = top + surface(lm, XX, YY)
        top_max = top + max(0.0, float((lm[7] - lm[6]).max()))
    ms = moves(text)
    by_tool = {}
    for m in ms:
        by_tool.setdefault(m[6], []).append(m)
    for t, mlist in by_tool.items():
        spec = bits.get(t, a.default)
        R, step, table = bit_profile(spec)
        spacing = a.spacing
        if spec.startswith('v'):
            spacing = min(spacing, 0.004)  # a sharp tip needs closer stands for the same error
        st = stands_for(mlist, spacing, top_max, R)
        stamp_all(H, x0, y0, res, st, R, step, table, top_max, 64)
        print(f'tool {t}: {spec}, {len(mlist)} moves, {len(st)} stands', file=sys.stderr)
    np.maximum(H, bottom, out=H)
    np.save(a.out, H.astype(np.float32))

if __name__ == '__main__':
    main()
