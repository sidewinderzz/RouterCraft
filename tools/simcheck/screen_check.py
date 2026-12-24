"""Check a screenshot of RouterCraft's cut view against the reference simulation, pixel by pixel.

The 3D view is put straight down on a zone (tools/simcheck/zone.js does it, with ?testhooks),
the cut stock shown in paint (or depth colours) without toolpath lines. Each pixel is then
sorted into "paint left" or "cut through the paint" by its colour (chromaticity, so shading on a
sloped groove wall doesn't count), and compared with what the
reference (ref_sim.py) says at that pixel's spot on the board.

    python screen_check.py SHOT.png SHOT.map.json REF.npy GRID.json JOB.nc --thick 0.05 [--out diff.png]

GRID.json is the grid REF.npy was made on (simdump writes it). Pixels whose reference depth is
within --band of the paint thickness are left out (the edge itself, where one pixel can go
either way). Needs numpy and Pillow.
"""
import argparse, json, re
import numpy as np
from PIL import Image

ap = argparse.ArgumentParser()
ap.add_argument('shot'); ap.add_argument('map'); ap.add_argument('ref'); ap.add_argument('grid'); ap.add_argument('job')
ap.add_argument('--thick', type=float, default=0.05, help='paint thickness (mm)')
ap.add_argument('--band', type=float, default=0.01, help='mm either side of the edge left out')
ap.add_argument('--box', default='30,120,1570,830', help='screen pixels to check: x0,y0,x1,y1 (keeps clear of the overlays)')
ap.add_argument('--out')
a = ap.parse_args()

img = np.asarray(Image.open(a.shot).convert('RGB')).astype(np.float32)
m = json.load(open(a.map))
g = json.load(open(a.grid))
H = np.load(a.ref).astype(np.float64)  # absolute heights, shape (ny, nx)
x0, y0, x1, y1 = m['zone']
(ax, ay), (bx, by) = m['a'], m['b']

# Level map (leveled jobs) from the G-code's comments.
lev = None
txt = open(a.job, errors='replace').read(200000)
mm = re.search(r'\(Gantry level map: x0=(\S+) y0=(\S+) dx=(\S+) dy=(\S+) nx=(\d+) ny=(\d+) ref=(\S+)\)', txt)
if mm:
    lx0, ly0, ldx, ldy = map(float, mm.groups()[:4]); lnx, lny = int(mm.group(5)), int(mm.group(6)); lref = float(mm.group(7))
    rows = {int(r): [float(v) for v in vals.split()] for r, vals in re.findall(r'\(Gantry level map row (\d+): ([^)]*)\)', txt)}
    Z = np.array([rows[j] for j in range(lny)])
    lev = (lx0, ly0, ldx, ldy, lnx, lny, Z, lref)

def level_at(x, y):
    if lev is None:
        return np.zeros_like(x)
    lx0, ly0, ldx, ldy, lnx, lny, Z, lref = lev
    fx = np.clip((x - lx0) / ldx, 0, lnx - 1); fy = np.clip((y - ly0) / ldy, 0, lny - 1)
    ix = np.minimum(np.floor(fx).astype(int), lnx - 2); iy = np.minimum(np.floor(fy).astype(int), lny - 2)
    tx = fx - ix; ty = fy - iy
    za = Z[iy, ix] * (1 - tx) + Z[iy, ix + 1] * tx
    zb = Z[iy + 1, ix] * (1 - tx) + Z[iy + 1, ix + 1] * tx
    return za * (1 - ty) + zb * ty - lref

# The board (from the job's stock comments): pixels off it are the bed, not checked.
sb = re.search(r'\(stockMin:\s*([-\d.]+)mm,\s*([-\d.]+)mm.*?\)\s*\(stockMax:\s*([-\d.]+)mm,\s*([-\d.]+)mm', txt, re.S)
board = tuple(float(v) for v in sb.groups()) if sb else (x0, y0, x1, y1)
top = g.get('top', 0.0)
gx0, gy0, res = g['x0'], g['y0'], g['res']
ny, nx = H.shape
# Reference depth at every node, then bilinear at each pixel (the view does the same between nodes).
jj, ii = np.mgrid[0:ny, 0:nx]
D = np.maximum(top + level_at(gx0 + ii * res, gy0 + jj * res) - H, 0.0)

bx0, by0, bx1, by1 = map(int, a.box.split(','))
py, px = np.mgrid[by0:by1, bx0:bx1]
wx = x0 + (px + 0.5 - ax) * (x1 - x0) / (bx - ax)
wy = y0 + (py + 0.5 - ay) * (y1 - y0) / (by - ay)
fx = (wx - gx0) / res; fy = (wy - gy0) / res
inside = (fx >= 0) & (fy >= 0) & (fx <= nx - 1) & (fy <= ny - 1)
fxc = np.clip(fx, 0, nx - 1); fyc = np.clip(fy, 0, ny - 1)
i = np.minimum(np.floor(fxc).astype(int), nx - 2); j = np.minimum(np.floor(fyc).astype(int), ny - 2)
tx = fxc - i; ty = fyc - j
d = (D[j, i] * (1 - tx) + D[j, i + 1] * tx) * (1 - ty) + (D[j + 1, i] * (1 - tx) + D[j + 1, i + 1] * tx) * ty
d[~inside] = 0.0
on_board = (wx > board[0] + 0.2) & (wy > board[1] + 0.2) & (wx < board[2] - 0.2) & (wy < board[3] - 0.2)

pix = img[by0:by1, bx0:bx1]
# Sort pixels by colour, not brightness: paint on the sloped rim of a groove is lit darker but is
# still paint. Chromaticity (r, g, b over their sum) ignores the shading. The two reference
# colours are the median of pixels far from any cut (paint) and well inside cuts (wood).
chroma = pix / (pix.sum(-1, keepdims=True) + 1e-6)
far = (d == 0) & on_board
deep = (d > 2 * a.thick) & on_board
paint = np.median(pix[far], axis=0)
c_paint = np.median(chroma[far], axis=0)
c_wood = np.median(chroma[deep], axis=0) if deep.any() else None
if c_wood is None:
    says_paint = np.sqrt(((chroma - c_paint) ** 2).sum(-1)) < 0.02
else:
    says_paint = ((chroma - c_paint) ** 2).sum(-1) < ((chroma - c_wood) ** 2).sum(-1)
ref_paint = d < a.thick
sure = (np.abs(d - a.thick) > a.band) & on_board
n = int(sure.sum())
wrong = sure & (says_paint != ref_paint)
# Pixels next to the reference's paint edge (screen antialiasing blends those two colours).
edge = np.zeros_like(ref_paint)
for dy, dx in ((0, 1), (1, 0), (1, 1), (1, -1)):
    a1 = ref_paint[max(dy, 0):ref_paint.shape[0], max(dx, 0):ref_paint.shape[1] + min(dx, 0)]
    a2 = ref_paint[0:ref_paint.shape[0] - dy, max(-dx, 0):ref_paint.shape[1] - max(dx, 0)]
    diff = a1 != a2
    edge[max(dy, 0):, max(dx, 0):ref_paint.shape[1] + min(dx, 0)] |= diff
    edge[:ref_paint.shape[0] - dy, max(-dx, 0):ref_paint.shape[1] - max(dx, 0)] |= diff
cut_px = int((sure & ~ref_paint).sum())
print(json.dumps({
    'pixels_checked': n, 'mm_per_pixel': abs((x1 - x0) / (bx - ax)),
    'reference_cut_pixels': cut_px, 'screen_cut_pixels': int((sure & ~says_paint).sum()),
    'disagree': int(wrong.sum()), 'disagree_pct': round(100.0 * wrong.sum() / max(n, 1), 4),
    'shown_paint_where_cut': int((wrong & says_paint).sum()), 'shown_cut_where_paint': int((wrong & ~says_paint).sum()),
    'disagree_away_from_edge': int((wrong & ~edge).sum()),
    'not_checked_off_board_or_at_edge': int((~sure).sum()), 'paint_rgb': [round(float(v)) for v in paint],
    'paint_chroma': [round(float(v), 3) for v in c_paint], 'wood_chroma': None if c_wood is None else [round(float(v), 3) for v in c_wood],
}))
if a.out:
    o = pix.copy() * 0.35
    o[~ref_paint & sure] = [90, 160, 90]
    o[wrong] = [255, 0, 0]
    Image.fromarray(o.astype(np.uint8)).save(a.out)
