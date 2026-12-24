"""Toolpath audit: cuts a job's G-code into a block of stock one move at a time and reports
what each move did to the bit and to the part.

    python toolpath_check.py JOB.json JOB.nc [--res 0.2] [--png OUT.png] [--json OUT.json]

JOB.json is a RouterCraft CAM job (a .gcam, or what `cargo run -p gantry-cam --example audit -- open`
writes) with library feeds already filled in; JOB.nc is the G-code made from it. The job says
which bit each T number is, what each toolpath was asked to do, and so what the stock should
look like afterwards.

What it checks, per move (with its G-code line):
  rapid-cut     a G0 that takes material (a crash)
  fast-plunge   going down into material steeper than 30 degrees, sinking faster than the plunge rate
  fast-descent  a ramp that sinks faster than the plunge rate
  deep-cut      more depth in one go than the toolpath's depth per pass, at more than half width
  slot          full-width cutting (how much, and at what feed)
and for the whole job: cutting, air-cutting and rapid distance, lifts, a time estimate, and the
finished stock against what was drawn: material left where a toolpath should have cut ("left"),
and cuts deeper or wider than drawn ("gouge").

It shares no code with gantry-cam: its own G-code reader, its own bit shapes, its own idea of
what a pocket, contour, drill and V-carve should leave. Needs numpy, numba and shapely.
"""
import argparse, json, math, re, sys
import numpy as np
from numba import njit
from shapely.geometry import Polygon, LineString, Point, MultiPolygon, box
from shapely.ops import unary_union
from shapely import contains_xy, prepare
from shapely.affinity import translate

TOP_Z = 60.0          # stands in for "all the way up" (G53 G0 Z-5)
WORD = re.compile(r'([A-Za-z])\s*([-+]?(?:\d+\.?\d*|\.\d+))')
PATH = re.compile(r'^\(Toolpath: (.*) \[[a-z_ ]+\]\)$')


# ----------------------------------------------------------------------------- G-code

def read_moves(text):
    """[(line, g, x0,y0,z0, x1,y1,z1, feed, tool, (cx,cy,cw)|None, toolpath name)] in work mm."""
    pos = [None, None, None]
    mode, feed, tool, path = 0, 0.0, None, None
    out = []
    for n, raw in enumerate(text.splitlines(), 1):
        named = PATH.match(raw.strip())
        if named:
            path = named.group(1)
        code = re.sub(r'\([^)]*\)', '', raw).split(';')[0].strip().upper()
        if not code:
            continue
        words = [(m.group(1), float(m.group(2))) for m in WORD.finditer(code)]
        g = [v for l, v in words if l == 'G']
        w = {l: v for l, v in words if l != 'G'}
        if 'T' in w:
            tool = int(round(w['T']))
        if 'F' in w:
            feed = w['F']
        for v in g:
            if v in (0, 1, 2, 3):
                mode = int(v)
        if 53 in g:
            # RouterCraft only ever writes "G53 G0 Z-5": all the way up.
            if 'Z' in w:
                if pos[0] is not None and pos[2] is not None:
                    out.append((n, 0, pos[0], pos[1], pos[2], pos[0], pos[1], TOP_Z, 0.0, tool, None, path))
                pos[2] = TOP_Z
            continue
        if 4 in g or not any(a in w for a in 'XYZ'):
            continue
        tgt = [w.get(a, pos[k]) for k, a in enumerate('XYZ')]
        start, pos = pos, tgt
        if None in tgt:
            continue
        if None in start:
            # First move of the program: from straight above.
            start = [tgt[0] if start[0] is None else start[0], tgt[1] if start[1] is None else start[1], TOP_Z if start[2] is None else start[2]]
        arc = None
        if mode in (2, 3):
            arc = (start[0] + w.get('I', 0.0), start[1] + w.get('J', 0.0), mode == 2)
        out.append((n, mode, *start, *tgt, feed, tool, arc, path))
    return out


def arc_check(moves):
    """Largest start/end radius mismatch of any arc (Grbl refuses above 0.5 mm or 0.1 %)."""
    worst = 0.0
    for (_n, g, x0, y0, _z0, x1, y1, _z1, _f, _t, arc, _p) in moves:
        if arc:
            r0 = math.hypot(x0 - arc[0], y0 - arc[1])
            r1 = math.hypot(x1 - arc[0], y1 - arc[1])
            worst = max(worst, abs(r0 - r1))
    return worst


def sample(move, spacing):
    """Points along a move no more than `spacing` apart: (x, y, z, ux, uy) with the travel
    direction in X/Y."""
    (_n, g, x0, y0, z0, x1, y1, z1, _f, _t, arc, _p) = move
    if arc is None:
        L = math.sqrt((x1 - x0) ** 2 + (y1 - y0) ** 2 + (z1 - z0) ** 2)
        k = max(1, int(math.ceil(L / spacing)))
        t = np.linspace(0.0, 1.0, k + 1)[1:]
        lxy = math.hypot(x1 - x0, y1 - y0)
        ux, uy = ((x1 - x0) / lxy, (y1 - y0) / lxy) if lxy > 1e-9 else (0.0, 0.0)
        return np.stack([x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, z0 + (z1 - z0) * t, np.full(k, ux), np.full(k, uy)], axis=1), lxy
    cx, cy, cw = arc
    r = math.hypot(x0 - cx, y0 - cy)
    a0 = math.atan2(y0 - cy, x0 - cx)
    a1 = math.atan2(y1 - cy, x1 - cx)
    da = a1 - a0
    if cw:
        if da >= -1e-9:
            da -= 2 * math.pi
    elif da <= 1e-9:
        da += 2 * math.pi
    lxy = abs(da) * r
    L = math.hypot(lxy, z1 - z0)
    k = max(1, int(math.ceil(L / spacing)))
    t = np.linspace(0.0, 1.0, k + 1)[1:]
    a = a0 + da * t
    s = -1.0 if cw else 1.0
    pts = np.stack([cx + r * np.cos(a), cy + r * np.sin(a), z0 + (z1 - z0) * t, -np.sin(a) * s, np.cos(a) * s], axis=1)
    pts[-1, 0], pts[-1, 1] = x1, y1
    return pts, lxy


# ----------------------------------------------------------------------------- bits

def bit_table(tool):
    """(radius, step, heights): the bit's surface above its tip at each distance from its axis."""
    R = tool['diameter'] / 2
    kind = int(tool.get('type', 0))
    if kind == 2:
        t = math.tan(math.radians(tool.get('angle', 45)))     # stored as the half angle
        f = lambda d: d / t
    elif kind == 1:
        f = lambda d: R - math.sqrt(max(R * R - d * d, 0.0))
    else:
        f = lambda d: 0.0
    step = 0.002
    m = int(math.ceil(R / step)) + 2
    return R, step, np.array([f(min(i * step, R)) for i in range(m)])


@njit(cache=True)
def cut_move(H, x0, y0, res, pts, R, step, table, out):
    """Stand the bit at each point in turn. Fills out[k] = (volume removed, thickest layer
    taken off under the bit, cut width across the travel direction) for each point."""
    ny, nx = H.shape
    cell = res * res
    for k in range(pts.shape[0]):
        cx, cy, cz, ux, uy = pts[k, 0], pts[k, 1], pts[k, 2], pts[k, 3], pts[k, 4]
        vol = 0.0
        deep = 0.0
        lo, hi = 1e9, -1e9
        j0 = max(0, int(math.ceil((cy - R - y0) / res)))
        j1 = min(ny - 1, int(math.floor((cy + R - y0) / res)))
        i0 = max(0, int(math.ceil((cx - R - x0) / res)))
        i1 = min(nx - 1, int(math.floor((cx + R - x0) / res)))
        for j in range(j0, j1 + 1):
            dy = y0 + j * res - cy
            for i in range(i0, i1 + 1):
                dx = x0 + i * res - cx
                d = math.sqrt(dx * dx + dy * dy)
                if d > R + 1e-9:
                    continue
                f = min(d, R) / step
                m = int(f)
                z = cz + table[m] + (table[m + 1] - table[m]) * (f - m)
                h = H[j, i]
                if z < h - 1e-9:
                    vol += (h - z) * cell
                    if h - z > 0.02:
                        lat = -dx * uy + dy * ux
                        # Not the kerf's very edge: an edge cell that an earlier pass's points
                        # just missed would read as a full-depth cut.
                        if h - z > deep and abs(lat) < R - res:
                            deep = h - z
                        if lat < lo:
                            lo = lat
                        if lat > hi:
                            hi = lat
                    H[j, i] = z
        out[k, 0] = vol
        out[k, 1] = deep
        out[k, 2] = (hi - lo + res) if hi >= lo else 0.0


# ----------------------------------------------------------------------------- what was asked

def kind_of(t):
    return t.replace('_toolpath', '')


def region_of(polys):
    """Closed outlines as a region: outer loops filled, loops inside them holes, and so on."""
    ps = []
    for q in polys:
        if q['closed'] and len(q['pts']) > 2:
            p = Polygon(q['pts'])
            if not p.is_valid:
                p = p.buffer(0)
            if p.area > 1e-6:
                ps.append(p)
    depth = [sum(1 for j, o in enumerate(ps) if j != i and o.contains(p.representative_point()) and o.area > p.area) for i, p in enumerate(ps)]
    reg = Polygon()
    for d in range(0, max(depth, default=0) + 1):
        layer = unary_union([p for p, dd in zip(ps, depth) if dd == d])
        reg = reg.union(layer) if d % 2 == 0 else reg.difference(layer)
    return reg, ps, depth


def op_tabs(job, op):
    """Where a toolpath leaves tabs, by gantry-cam's rules: a shape's placed tabs, each moved onto
    the nearest point of its closed outlines, or, on a shape with none, `tab_count` spread evenly
    round each closed outline starting a quarter step in."""
    by_id = {s['id']: s for s in job['shapes']}
    n = int(round(float(op.get('tab_count') or 0)))
    out = []
    for i in op.get('shapes', []):
        s = by_id.get(i)
        if not s:
            continue
        loops = [q['pts'] + [q['pts'][0]] for q in s['polys'] if q.get('closed') and len(q['pts']) > 2]
        if s.get('tabs'):
            for t in s['tabs']:
                best = None
                for path in loops:
                    for a, b in zip(path, path[1:]):
                        dx, dy = b[0] - a[0], b[1] - a[1]
                        l2 = dx * dx + dy * dy
                        u = 0.0 if l2 < 1e-18 else max(0.0, min(1.0, ((t[0] - a[0]) * dx + (t[1] - a[1]) * dy) / l2))
                        q = (a[0] + dx * u, a[1] + dy * u)
                        d = math.hypot(q[0] - t[0], q[1] - t[1])
                        if best is None or d < best[0]:
                            best = (d, q)
                if best:
                    out.append(best[1])
            continue
        for path in loops:
            total = sum(math.hypot(b[0] - a[0], b[1] - a[1]) for a, b in zip(path, path[1:]))
            if total < 1e-6:
                continue
            for k in range(n):
                want, acc = total * (k + 0.25) / n, 0.0
                for a, b in zip(path, path[1:]):
                    l = math.hypot(b[0] - a[0], b[1] - a[1])
                    if acc + l >= want:
                        u = (want - acc) / l if l > 0 else 0.0
                        out.append((a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u))
                        break
                    acc += l
    return out


def op_targets(job, op):
    """What one toolpath should leave: [(area that must be cut to `z`, area it may cut to `z`, z)]
    and the areas it must not touch above z_keep."""
    k = kind_of(op['type'])
    tool = op['tool']
    R = tool['diameter'] / 2
    by_id = {s['id']: s for s in job['shapes']}
    shapes = [by_id[i] for i in op.get('shapes', []) if i in by_id]
    polys = [q for s in shapes for q in s['polys']]
    start = float(op.get('start_depth') or 0)
    out = []
    if k == 'pocket':
        reg, _, _ = region_of(polys)
        end = float(op.get('end_depth') or 0)
        reach = reg.buffer(-R, join_style='mitre').buffer(R)
        out.append((reach, reg, -end, None))
    elif k in ('contour', 'cutout'):
        end = float(op.get('cut_depth') or op.get('end_depth') or 0) + float(op.get('break_through') or 0)
        reg, ps, depth = region_of(polys)
        d = int(round(float(op.get('ofset_dir') or op.get('offset_dir') or 0)))
        # Roughing runs this much further out on the waste side before the finish pass.
        extra = float(op.get('stock_to_leave') or 0)
        if k == 'cutout':
            extra += float((op.get('tool') or {}).get('finish_allowance') or 0) if op.get('enable_finish_allowance') else 0.0
        elif d != 0:
            extra += max(0.0, float(op.get('finish_allowance') or 0))
        rings = lambda g: unary_union([q.exterior for q in (g.geoms if isinstance(g, MultiPolygon) else [g])])
        if k == 'contour' and d == 0:
            # On the line: the drawn line itself, closed or not (single-stroke letters are closed
            # lines with no area, so they are not regions).
            for q in polys:
                if len(q['pts']) > 1:
                    line = LineString(q['pts'] + ([q['pts'][0]] if q['closed'] else []))
                    out.append((line.buffer(R), line.buffer(R + 0.01), -end, line))
            return out, start
        for p, dd in zip(ps, depth):
            if k == 'cutout':
                side = -1 if (dd % 2 == 0) != bool(op.get('flip_inside_outside')) else 1
            else:
                side = d
            if side < 0:
                centre = p.buffer(R).exterior
                rough = p.buffer(R + extra).exterior.buffer(R)
            elif side > 0:
                inner = p.buffer(-R)
                if inner.is_empty:
                    continue
                centre = rings(inner)
                far = p.buffer(-R - extra)
                rough = rings(far).buffer(R) if not far.is_empty else Polygon()
            else:
                centre = p.exterior
                rough = Polygon()
            kerf = centre.buffer(R)
            out.append((kerf, kerf.union(rough).buffer(0.01), -end, None))
        for q in polys:
            if not q['closed'] and len(q['pts']) > 1:
                kerf = LineString(q['pts']).buffer(R)
                out.append((kerf, kerf.buffer(0.01), -end, None))
    elif k == 'surface':
        # The whole board (or the area given, or the picked shapes' box), taken down flat.
        end = float(op.get('end_depth') or 0)
        st = job['stock']
        if op.get('area'):
            a = op['area']
            board = box(min(a[0], a[2]), min(a[1], a[3]), max(a[0], a[2]), max(a[1], a[3]))
        elif polys:
            xs = [p[0] for q in polys for p in q['pts']]
            ys = [p[1] for q in polys for p in q['pts']]
            board = box(min(xs), min(ys), max(xs), max(ys))
        else:
            board = box(0, 0, st['width'], st['height'])
        out.append((board.buffer(0.5), board.buffer(4 * R + 60), -end, None))
    elif k == 'drill':
        end = float(op.get('end_depth') or 0)
        for q in polys:
            xs = [p[0] for p in q['pts']]
            ys = [p[1] for p in q['pts']]
            c = Point((min(xs) + max(xs)) / 2, (min(ys) + max(ys)) / 2).buffer(R)
            out.append((c, c.buffer(0.01), -end, None))
    return out, start


def raster(geom, X, Y):
    if geom is None or geom.is_empty:
        return np.zeros((len(Y), len(X)), dtype=bool)
    prepare(geom)
    XX, YY = np.meshgrid(X, Y)
    return contains_xy(geom, XX, YY)


# ----------------------------------------------------------------------------- the audit

def audit(job, gcode, res=0.2, quiet=False):
    moves = read_moves(gcode)
    tools = {}
    ops_by_tool = {}
    by_name = {}
    for op in job['ops']:
        if not op.get('enabled', True):
            continue
        by_name.setdefault(op.get('name'), op)
        for key, sp in (('tool', 'speeds'), ('tool_pocket', 'speeds_pocket')):
            t = op.get(key)
            if isinstance(t, dict) and t.get('diameter'):
                tools[int(t.get('number', 0))] = t
                ops_by_tool.setdefault(int(t.get('number', 0)), []).append((op, op.get(sp) or op.get('speeds') or {}))

    def asked(path, tool):
        """The toolpath a move belongs to (by the G-code's own "(Toolpath: ...)" line, else the
        first one that uses this bit) and the feeds it was given for this bit."""
        op = by_name.get(path)
        if op is None:
            return (ops_by_tool.get(tool) or [(None, {})])[0]
        for key, sp in (('tool', 'speeds'), ('tool_pocket', 'speeds_pocket')):
            t = op.get(key)
            if isinstance(t, dict) and int(t.get('number', -1)) == tool:
                return op, op.get(sp) or op.get('speeds') or {}
        return op, op.get('speeds') or {}

    st = job['stock']
    # A stock measured where it lies: its lower-left corner and top in work coordinates.
    ox, oy, oz = float(st.get('x') or 0), float(st.get('y') or 0), float(st.get('z') or 0)
    m = 8.0
    xs = [v for mv in moves for v in (mv[2], mv[5])]
    ys = [v for mv in moves for v in (mv[3], mv[6])]
    x0 = min(ox, min(xs, default=ox)) - m
    y0 = min(oy, min(ys, default=oy)) - m
    x1 = max(ox + st['width'], max(xs, default=ox)) + m
    y1 = max(oy + st['height'], max(ys, default=oy)) + m
    nx, ny = int(math.ceil((x1 - x0) / res)) + 1, int(math.ceil((y1 - y0) / res)) + 1
    X = x0 + np.arange(nx) * res
    Y = y0 + np.arange(ny) * res
    # Stock: its box at height 0, nothing (far below) outside it.
    H = np.full((ny, nx), -1000.0)
    H[np.ix_((Y >= oy - 1e-9) & (Y <= oy + st['height'] + 1e-9), (X >= ox - 1e-9) & (X <= ox + st['width'] + 1e-9))] = oz
    floor = oz - st['thickness']

    spacing = res * 0.5
    issues = []
    tot = dict(cut=0.0, air=0.0, rapid=0.0, plunge=0.0, slot=0.0, slot_fast=0.0, time=0.0, lifts=0, volume=0.0, lines=len(gcode.splitlines()), moves=len(moves))
    slot_feeds = {}
    for mv in moves:
        (n, g, ax, ay, az, bx, by, bz, feed, tool, _arc, path) = mv
        t = tools.get(tool) or next(iter(tools.values()))
        R, step, table = bit_table(t)
        pts, lxy = sample(mv, spacing)
        L = math.hypot(lxy, bz - az)
        if L < 1e-9:
            continue
        if g == 0 and bz > az + 1e-6 and bz >= oz + 1.0:
            tot['lifts'] += 1
        if min(az, bz) > oz + 1e-6:
            # Above the stock: nothing to cut.
            if g == 0:
                tot['rapid'] += L
                tot['time'] += L / 5000.0
            else:
                tot['air'] += L
                tot['time'] += L / max(feed, 1.0)
            continue
        out = np.zeros((pts.shape[0], 3))
        cut_move(H, x0, y0, res, pts, R, step, table, out)
        vol = float(out[:, 0].sum())
        # Material below the stock's own bottom is spoilboard: don't count cutting it as engagement.
        deep = float(out[:, 1].max())
        wide = float(np.percentile(out[:, 2], 90)) if pts.shape[0] > 3 else float(out[:, 2].max())
        cutting = vol > 0.02 * max(L, 0.2)
        tot['volume'] += vol
        if g == 0:
            tot['rapid'] += L
            tot['time'] += L / 5000.0
            if vol > 0.05:
                issues.append(('rapid-cut', n, f'G0 took {vol:.2f} mm3 (down to Z{min(az, bz):.2f})'))
            continue
        tot['time'] += L / max(feed, 1.0)
        if not cutting:
            tot['air'] += L
            continue
        tot['cut'] += L
        op, sp = asked(path, tool)
        plunge = float(sp.get('plungerate') or 0)
        cutfeed = float(sp.get('feedrate') or 0)
        down = az - bz
        ang = math.degrees(math.atan2(down, lxy)) if down > 1e-6 else 0.0
        if down > 1e-6 and plunge > 0:
            vz = feed * down / L
            if ang > 30.0:
                tot['plunge'] += L
            if vz > plunge * 1.02:
                kind = 'fast-plunge' if ang > 30.0 else 'fast-descent'
                issues.append((kind, n, f'{ang:.0f} deg down into material at F{feed:.0f}: sinking at {vz:.0f} mm/min (plunge rate {plunge:.0f})'))
        dia = 2 * R
        if int(t.get('type', 0)) == 0 and wide >= 0.9 * dia and deep > 0.3 and lxy > dia:
            tot['slot'] += lxy
            slot_feeds[round(feed)] = slot_feeds.get(round(feed), 0.0) + lxy
            if cutfeed > 0 and feed >= cutfeed * 0.98:
                tot['slot_fast'] += lxy
        # Depth per pass.
        if op is not None and int(t.get('type', 0)) != 2:
            dpp = float(op.get('stepdown') or op.get('depth_per_pass') or 0)
            if dpp > 0.05 and deep > dpp * 1.15 + 0.05 and wide > 0.5 * dia and lxy > dia:
                issues.append(('deep-cut', n, f'{deep:.2f} mm deep at {wide:.1f} mm wide (depth per pass {dpp:.2f})'))

    # ---- the finished stock against what was drawn
    must = np.full((ny, nx), oz)       # must be at or below this
    may = np.full((ny, nx), oz)        # may be no lower than this
    keep_mask = np.zeros((ny, nx), dtype=bool)
    vcarve = []
    from scipy.ndimage import distance_transform_edt, label
    tab_tops = []
    for op in job['ops']:
        if not op.get('enabled', True):
            continue
        if kind_of(op['type']) in ('vcarve', 'advanced_vcarve'):
            vcarve.append(op)
            continue
        targets, _start = op_targets(job, op)
        tool = op.get('tool') or {}
        shaped = int(tool.get('type', 0)) in (1, 2)
        lines = [t[3] for t in targets if t[3] is not None]
        if shaped and lines:
            # A ball or V bit run along a line leaves its own shape, not a flat-bottomed slot.
            R = tool['diameter'] / 2
            end = -targets[0][2]
            if int(tool.get('type', 0)) == 2:
                tan = math.tan(math.radians(tool.get('angle', 45)))
                rise = lambda x: np.minimum(x, R) / tan + np.where(x > R, 1e3, 0.0)
            else:
                rise = lambda x: R - np.sqrt(np.maximum(R * R - np.minimum(x, R) ** 2, 0.0)) + np.where(x > R, 1e3, 0.0)
            on = raster(unary_union(lines).buffer(0.75 * res), X, Y)
            dist = distance_transform_edt(~on) * res
            must = np.minimum(must, np.minimum(-(end - rise(dist + 2.0 * res)) + 0.03, 0.0))
            may = np.minimum(may, np.minimum(-(end - rise(np.maximum(dist - 2.0 * res, 0.0))) - 0.03, 0.0))
            continue
        for (reach, allowed, z, _line) in targets:
            z = max(z + oz, floor - 5.0)
            a = raster(translate(reach.buffer(-1.5 * res), ox, oy), X, Y)
            must[a] = np.minimum(must[a], max(z, floor))
            b = raster(translate(allowed.buffer(1.5 * res), ox, oy), X, Y)
            may[b] = np.minimum(may[b], z)
        if kind_of(op['type']) in ('contour', 'cutout') and not op.get('ignore_tabs') and float(op.get('tab_height') or 0) > 0:
            end = float(op.get('cut_depth') or op.get('end_depth') or 0)
            start = float(op.get('start_depth') or 0)
            top = min(end, max(st['thickness'], start)) - float(op['tab_height'])
            if top > start:
                dia = float(tool.get('diameter') or 0)
                # A ramped tab is wider at its foot: the bit climbs onto it and back down at 45 degrees.
                run = 0.0 if op.get('tab_square') else max(0.0, end + float(op.get('break_through') or 0) - top)
                for at in op_tabs(job, op):
                    tab_tops.append(dict(at=(at[0] + ox, at[1] + oy), top=-top + oz, width=float(op.get('tab_width') or 0), dia=dia, run=run, op=op['name']))
    for op in vcarve:
        by_id = {s['id']: s for s in job['shapes']}
        polys = [q for i in op.get('shapes', []) if i in by_id for q in by_id[i]['polys']]
        reg, _, _ = region_of(polys)
        inside = raster(reg, X, Y)
        dist = distance_transform_edt(inside) * res
        tool = op['tool']
        tan = math.tan(math.radians(tool.get('angle', 45)))
        cone = tool['diameter'] / 2 / tan
        flat = float(op.get('end_depth') or 0)
        start = float(op.get('start_depth') or 0)
        maxd = min(flat - start, cone) if flat > 1e-3 else cone
        ideal = -(start + np.minimum(dist / tan, maxd))
        ideal[~inside] = 0.0
        slack = res / tan + 0.05
        must = np.minimum(must, np.where(inside, np.minimum(ideal + slack, 0.0), 0.0))
        may = np.minimum(may, np.where(raster(reg.buffer(1.5 * res), X, Y), ideal - slack, 0.0))
    in_stock = H > -999.0
    Hc = np.maximum(H, floor)
    left = np.where(in_stock, Hc - np.maximum(must, floor), 0.0)
    gouge = np.where(in_stock, may - H, 0.0)
    gouge[H <= floor - 5.0] = 0.0
    tol = 0.08
    left_cells = left > tol
    gouge_cells = gouge > tol
    # Holding tabs are meant to be left. Each one is looked for where the job puts it: stock
    # must stand to the tab's height there. What stands around it up to that height (the tab
    # and, on a ramped tab, the slopes at each end) is the tab, not a miss.
    tabs = 0
    for t in tab_tops:
        ax, ay = t['at']
        near = t['width'] / 2 + t['dia'] + 1.0
        foot = (t['width'] + t['dia']) / 2 + t['run'] + t['dia'] / 2 + 3 * res
        i0, i1 = max(0, int((ax - foot - x0) / res)), min(nx, int((ax + foot - x0) / res) + 2)
        j0, j1 = max(0, int((ay - foot - y0) / res)), min(ny, int((ay + foot - y0) / res) + 2)
        if i1 <= i0 or j1 <= j0:
            issues.append(('missing-tab', 0, f"{t['op']}: the tab at X{ax:.1f} Y{ay:.1f} is off the stock"))
            continue
        gx, gy = np.meshgrid(X[i0:i1], Y[j0:j1])
        d = np.hypot(gx - ax, gy - ay)
        h = Hc[j0:j1, i0:i1]
        if ((d <= near) & (np.abs(h - t['top']) < 0.3)).any():
            tabs += 1
        else:
            issues.append(('missing-tab', 0, f"{t['op']}: no stock stands to tab height at X{ax:.1f} Y{ay:.1f}"))
        mine = (d <= foot) & (h <= t['top'] + 0.3)
        left_cells[j0:j1, i0:i1] &= ~mine
        left[j0:j1, i0:i1] = np.where(mine, 0.0, left[j0:j1, i0:i1])
    report = dict(
        totals=tot,
        slot_feeds=slot_feeds,
        arc_mismatch=arc_check(moves),
        issues=issues,
        left_mm2=float(left_cells.sum() * res * res),
        left_max=float(left.max()),
        tabs=tabs,
        tabs_expected=len(tab_tops),
        gouge_mm2=float(gouge_cells.sum() * res * res),
        gouge_max=float(gouge.max()),
    )
    return report, dict(H=H, X=X, Y=Y, left=left, gouge=gouge, must=must, may=may)


def show(report, name=''):
    t = report['totals']
    print(f"== {name}")
    print(f"   {t['lines']} lines, {t['moves']} moves; cutting {t['cut'] / 1000:.2f} m, air at feed {t['air'] / 1000:.2f} m, rapids {t['rapid'] / 1000:.2f} m, {t['lifts']} lifts, about {t['time']:.1f} min, {t['volume'] / 1000:.1f} cm3 removed")
    print(f"   straight or steep plunges into material: {t['plunge']:.1f} mm")
    if t['slot'] > 0:
        feeds = ', '.join(f"F{f}: {l / 1000:.2f} m" for f, l in sorted(report['slot_feeds'].items()))
        print(f"   full-width cutting {t['slot'] / 1000:.2f} m ({feeds}); {t['slot_fast'] / 1000:.2f} m of it at the full cutting feed")
    print(f"   arcs: worst radius mismatch {report['arc_mismatch']:.5f} mm")
    tabs = f"; {report['tabs']} of {report['tabs_expected']} holding tabs standing" if report.get('tabs_expected') else ''
    print(f"   left standing: {report['left_mm2']:.1f} mm2 (worst {report['left_max']:.2f} mm); gouged: {report['gouge_mm2']:.1f} mm2 (worst {report['gouge_max']:.2f} mm){tabs}")
    kinds = {}
    for k, n, text in report['issues']:
        kinds.setdefault(k, []).append((n, text))
    for k, v in kinds.items():
        print(f"   {k}: {len(v)}  e.g. line {v[0][0]}: {v[0][1]}")


def picture(grids, path, title=''):
    import matplotlib
    matplotlib.use('Agg')
    import matplotlib.pyplot as plt
    H, X, Y = grids['H'], grids['X'], grids['Y']
    fig, ax = plt.subplots(1, 2, figsize=(14, 6))
    ext = [X[0], X[-1], Y[0], Y[-1]]
    lo = max(H[H > -999].min(), -30)
    im = ax[0].imshow(np.where(H > -999, H, np.nan), origin='lower', extent=ext, cmap='viridis', vmin=lo, vmax=0)
    ax[0].set_title(f'{title}: finished stock (mm)')
    plt.colorbar(im, ax=ax[0], shrink=0.8)
    d = np.where(grids['left'] > 0.08, grids['left'], 0) - np.where(grids['gouge'] > 0.08, grids['gouge'], 0)
    v = max(0.5, float(np.abs(d).max()))
    im = ax[1].imshow(d, origin='lower', extent=ext, cmap='RdBu_r', vmin=-v, vmax=v)
    ax[1].set_title('red = left standing, blue = gouged (mm)')
    plt.colorbar(im, ax=ax[1], shrink=0.8)
    fig.tight_layout()
    fig.savefig(path, dpi=110)
    plt.close(fig)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('job')
    ap.add_argument('gcode')
    ap.add_argument('--res', type=float, default=0.2)
    ap.add_argument('--png')
    ap.add_argument('--json')
    a = ap.parse_args()
    job = json.load(open(a.job))
    report, grids = audit(job, open(a.gcode).read(), a.res)
    show(report, a.gcode)
    if a.png:
        picture(grids, a.png, a.gcode.split('/')[-1])
    if a.json:
        json.dump(report, open(a.json, 'w'), indent=1)
    bad = [i for i in report['issues'] if i[0] in ('rapid-cut', 'fast-plunge')]
    sys.exit(1 if bad or report['gouge_mm2'] > 1.0 else 0)


if __name__ == '__main__':
    main()
