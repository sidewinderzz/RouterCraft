// MOCK ONLY. Rough stand-ins for gantry-tools so every panel can be clicked through in a
// browser. The real implementations live in Rust (crates/gantry-tools).
import type { Screw, ScrewHit, ToolInfo, Vec3 } from "../types";
import type { HeightmapWire } from "../../viewer/heightmap";
import { analyzeMock, type MockAnalysis } from "./analyze";

export const MOCK_TOOLS: ToolInfo[] = [
  {
    id: "trace", name: "Full dry run", summary: "Every XY move, spindle off, bit hovering above Z0", builtin: true, kind: "transform",
    inputs: [
      { id: "hover_in", label: "Hover above Z0", type: "number", default: 0.5, unit: "in" },
      { id: "feed_ipm", label: "Feed (0 = file's)", type: "number", default: 150, unit: "in", help: "in/min for cutting moves" },
    ],
  },
  {
    id: "perimeter", name: "Trace", summary: "The bit follows an outline with the spindle off, hovering above the stock: around the whole cut area, around each part, or around the stock.", builtin: true, kind: "generate",
    inputs: [
      { id: "kind", label: "Follow", type: "select", default: "organic", options: ["organic", "parts", "stock"] },
      { id: "hover", label: "Hover above Z0", type: "number", default: 12.7, unit: "mm", help: "Height of the bit tip above work Z0 for the lap." },
      { id: "feed", label: "Trace feed", type: "number", default: 3810, unit: "mm/min", help: "How fast it drives the lap." },
      { id: "offset", label: "Extra clearance", type: "number", default: 0, unit: "mm", help: "Push the lap this far outside." },
      { id: "hug", label: "Hug gaps up to", type: "number", default: 25.4, unit: "mm", help: "Organic: how closely the lap hugs the job." },
      { id: "part_gap", label: "Parts closer than", type: "number", default: 6.35, unit: "mm", help: "Parts: cuts closer together than this count as one part." },
    ],
  },
  {
    id: "retract", name: "Faster retracts", summary: "Lower safe height, rapids instead of slow air moves", builtin: true, kind: "transform",
    inputs: [
      { id: "safe_in", label: "New safe height", type: "number", default: 0.1, unit: "in" },
      { id: "slow_in", label: "Slow down above stock", type: "number", default: 0.02, unit: "in" },
    ],
  },
  {
    id: "rotate", name: "Square to stock", summary: "Turn the job about X0 Y0 to match angled stock", builtin: true, kind: "transform",
    inputs: [
      { id: "p1", label: "Point 1 on the front edge", type: "position", help: "Jog over the edge and use current position" },
      { id: "p2", label: "Point 2 on the same edge", type: "position" },
      { id: "angle", label: "Angle (deg, 0 = from points)", type: "number", default: 0, help: "+ is counter-clockwise from above" },
    ],
  },
  {
    id: "surfacing", name: "Surfacing", summary: "Flatten the spoilboard or stock (plug-in)", builtin: false, kind: "generate",
    inputs: [
      { id: "width", label: "Width (X)", type: "number", default: 300, unit: "mm" },
      { id: "height", label: "Height (Y)", type: "number", default: 200, unit: "mm" },
      { id: "depth", label: "Depth", type: "number", default: 0.5, unit: "mm" },
      { id: "stepover", label: "Stepover", type: "select", options: ["40%", "50%", "60%", "75%"], default: "50%" },
      { id: "direction", label: "Direction", type: "select", options: ["X", "Y"], default: "X" },
      { id: "spindle_on", label: "Start spindle (M3 S18000)", type: "bool", default: true },
    ],
  },
  {
    id: "dup_check", name: "Job sanity check", summary: "Feeds, plunges and spindle start", builtin: true, kind: "check",
    inputs: [{ id: "max_plunge", label: "Max plunge feed", type: "number", default: 500, unit: "mm" }],
  },
  {
    id: "probe_z", name: "Z probe", summary: "Touch plate on top of the stock", builtin: true, kind: "generate",
    inputs: [{ id: "plate_mm", label: "Plate thickness", type: "number", default: 15, unit: "mm" }],
  },
  {
    id: "probe_xyz", name: "XYZ corner", summary: "Corner touch plate, front-left", builtin: true, kind: "generate",
    inputs: [
      { id: "plate_mm", label: "Plate thickness", type: "number", default: 15, unit: "mm" },
      { id: "bit_dia_mm", label: "Bit diameter", type: "number", default: 6.35, unit: "mm" },
      { id: "corner", label: "Corner", type: "select", options: ["front-left", "front-right", "back-left", "back-right"], default: "front-left" },
    ],
  },
  { id: "bitsetter_first", name: "BitSetter: first bit", summary: "Measure the reference tool length", builtin: true, kind: "generate", inputs: [] },
  { id: "bitsetter_new", name: "BitSetter: new bit", summary: "Measure a new bit and keep Z zero", builtin: true, kind: "generate", inputs: [] },
  { id: "screw_check", name: "Screw check", summary: "", builtin: true, kind: "check", inputs: [] },
  { id: "heightmap", name: "Material removal", summary: "", builtin: true, kind: "check", inputs: [] },
];

const stem = (n: string) => n.replace(/\.[^.]+$/, "");
const ext = (n: string) => /\.[^.]+$/.exec(n)?.[0] ?? ".nc";
const fx = (v: number) => (Math.round(v * 1000) / 1000).toString();
const num = (v: unknown, d: number) => (typeof v === "number" && Number.isFinite(v) ? v : Number(v) || d);

function fileScale(text: string) {
  return /G20/i.test(text) ? 1 / 25.4 : 1; // mm -> file units
}

export function traceJob(job: MockAnalysis, inputs: Record<string, unknown>) {
  const s = fileScale(job.text);
  const hover = num(inputs.hover_in, 0.5) * 25.4 * s;
  const feed = num(inputs.feed_ipm, 0) * 25.4 * s;
  const text = job.text
    .split(/\r?\n/)
    .map((l) => {
      let o = l.replace(/M0?[34]\b/gi, "M5").replace(/S\d+(\.\d+)?/gi, "");
      o = o.replace(/Z\s*([-+]?[\d.]+)/gi, (m, v) => (Number(v) < hover ? `Z${fx(hover)}` : m));
      if (feed > 0) o = o.replace(/F\s*[\d.]+/gi, `F${fx(feed)}`);
      return o;
    })
    .join("\n");
  return analyzeMock(`${stem(job.name)}-trace${ext(job.name)}`, text);
}

export function retractJob(job: MockAnalysis, inputs: Record<string, unknown>) {
  const s = fileScale(job.text);
  const safe = num(inputs.safe_in, 0.1) * 25.4 * s;
  const lines = job.text.split(/\r?\n/);
  let orig = -Infinity;
  for (const l of lines) {
    const m = /^G0\b.*Z\s*([-+]?[\d.]+)/i.exec(l.trim());
    if (m) orig = Math.max(orig, Number(m[1]));
  }
  let changed = 0;
  const last = lines.length - 6;
  const text = lines
    .map((l, i) => {
      if (i > last || /M6/i.test(lines[i + 1] ?? "")) return l;
      return l.replace(/^(G0\b.*Z\s*)([-+]?[\d.]+)/i, (m, a, v) => (Number(v) === orig && orig > safe ? (changed++, `${a}${fx(safe)}`) : m));
    })
    .join("\n");
  const a = analyzeMock(`${stem(job.name).replace(/-fast$/, "")}-fast${ext(job.name)}`, text);
  const saved = Math.max(0, job.est_ms - a.est_ms);
  return { a, message: `Changed ${changed} retracts from ${fx(orig / s)} mm to ${fx(safe / s)} mm. Saves about ${Math.round(saved / 1000)} s.` };
}

export function rotateJob(job: MockAnalysis, inputs: Record<string, unknown>) {
  let angle = num(inputs.angle, 0);
  const p1 = inputs.p1 as Vec3 | undefined, p2 = inputs.p2 as Vec3 | undefined;
  if (!angle && p1 && p2) {
    const dx = p2[0] - p1[0], dy = p2[1] - p1[1];
    angle = Math.abs(dx) >= Math.abs(dy) ? (Math.atan2(dy, dx) * 180) / Math.PI : (Math.atan2(dy, dx) * 180) / Math.PI - 90;
    if (Math.hypot(dx, dy) < 50) throw new Error("The two points are less than 50 mm apart. Mark them farther apart.");
  }
  if (!angle) throw new Error("Set an angle or mark two points first.");
  const a = (angle * Math.PI) / 180, c = Math.cos(a), sn = Math.sin(a);
  let x = 0, y = 0;
  const text = job.text
    .split(/\r?\n/)
    .map((l) => {
      const code = l.replace(/\(.*?\)|;.*$/g, "");
      const mx = /X\s*([-+]?[\d.]+)/i.exec(code), my = /Y\s*([-+]?[\d.]+)/i.exec(code);
      if (!mx && !my) return l;
      if (mx) x = Number(mx[1]);
      if (my) y = Number(my[1]);
      const rx = x * c - y * sn, ry = x * sn + y * c;
      let o = code.replace(/X\s*[-+]?[\d.]+/i, "").replace(/Y\s*[-+]?[\d.]+/i, "");
      const mi = /I\s*([-+]?[\d.]+)/i.exec(o), mj = /J\s*([-+]?[\d.]+)/i.exec(o);
      if (mi || mj) {
        const i = Number(mi?.[1] ?? 0), j = Number(mj?.[1] ?? 0);
        o = o.replace(/I\s*[-+]?[\d.]+/i, "").replace(/J\s*[-+]?[\d.]+/i, "") + ` I${fx(i * c - j * sn)} J${fx(i * sn + j * c)}`;
      }
      return `${o.trim()} X${fx(rx)} Y${fx(ry)}`.replace(/\s+/g, " ").trim();
    })
    .join("\n");
  return { a: analyzeMock(`${stem(job.name)}-rot${ext(job.name)}`, text), angle };
}

export function surfacing(inputs: Record<string, unknown>) {
  const w = num(inputs.width, 300), h = num(inputs.height, 200), d = num(inputs.depth, 0.5);
  const step = (25.4 * Number(String(inputs.stepover ?? "50").replace("%", ""))) / 100;
  const out = ["(Surfacing, 1in bit)", "G21 G90", inputs.spindle_on === false ? "(spindle left off)" : "M3 S18000", "G0 Z5", "G0 X0 Y0", `G1 Z${fx(-d)} F500`];
  const alongX = inputs.direction !== "Y";
  let k = 0;
  for (let t = 0; t <= (alongX ? h : w) + 1e-6; t += step, k++) {
    if (alongX) out.push(`G1 Y${fx(t)} F2500`, `G1 X${k % 2 ? 0 : w}`);
    else out.push(`G1 X${fx(t)} F2500`, `G1 Y${k % 2 ? 0 : h}`);
  }
  out.push("G0 Z5", "M5");
  return out.join("\n");
}

export function probeGcode(id: string, inputs: Record<string, unknown>): string {
  const plate = num(inputs.plate_mm, 15);
  if (id === "probe_z")
    return ["G21 G91", "G38.2 Z-25 F200", "G0 Z2", "G38.2 Z-5 F40", `G10 L20 P0 Z${fx(plate)}`, "G0 Z5", "G90"].join("\n");
  if (id === "probe_xyz") {
    const r = num(inputs.bit_dia_mm, 6.35) / 2;
    return [
      "G21 G91", "G38.2 Z-25 F200", "G0 Z2", "G38.2 Z-5 F40", `G10 L20 P0 Z${fx(plate)}`, "G0 Z5",
      "G0 X-20", "G0 Z-10", "G38.2 X20 F150", `G10 L20 P0 X${fx(-r - 2)}`, "G0 X-3", "G0 Z15",
      "G0 X20 Y-20", "G0 Z-15", "G38.2 Y20 F150", `G10 L20 P0 Y${fx(-r - 2)}`, "G0 Y-3", "G0 Z15", "G90",
    ].join("\n");
  }
  if (id === "bitsetter_first") return ["G21 G90", "G53 G0 Z-1", "G53 G0 X-2 Y-1240", "G38.2 Z-150 F600", "G0 Z1 G91", "G38.2 Z-3 F80", "G90 G53 G0 Z-1"].join("\n");
  if (id === "bitsetter_new") return ["G21 G90", "G53 G0 Z-1", "G53 G0 X-2 Y-1240", "G38.2 Z-150 F600", "G0 Z1 G91", "G38.2 Z-3 F80", "(set TLO from the reference)", "G90 G53 G0 Z-1"].join("\n");
  throw new Error(`Unknown probe tool ${id}`);
}

export function sanityCheck(job: MockAnalysis, inputs: Record<string, unknown>) {
  const max = num(inputs.max_plunge, 500);
  const w: string[] = [];
  if (!/M0?3/i.test(job.text)) w.push("The job never starts the spindle (no M3).");
  if (job.feeds[1] > 5000) w.push(`Fastest feed is ${job.feeds[1]} mm/min.`);
  const plunges = (job.text.match(/G1\s*Z-[\d.]+\s*F(\d+)/gi) ?? []).filter((m) => Number(/F(\d+)/i.exec(m)?.[1]) > max);
  if (plunges.length) w.push(`${plunges.length} plunges are faster than ${max} mm/min.`);
  return w;
}

/** Distance from point to segment in XY. */
function distSeg(px: number, py: number, ax: number, ay: number, bx: number, by: number) {
  const dx = bx - ax, dy = by - ay;
  const l2 = dx * dx + dy * dy;
  const t = l2 ? Math.max(0, Math.min(1, ((px - ax) * dx + (py - ay) * dy) / l2)) : 0;
  return Math.hypot(px - (ax + t * dx), py - (ay + t * dy));
}

export function screwCheck(job: MockAnalysis, screws: Screw[], wco: Vec3, inputs: Record<string, unknown>) {
  const keep = (num(inputs.bit_dia, 6.35) + num(inputs.head_dia, 10)) / 2 + num(inputs.extra, 3);
  const hits: ScrewHit[] = [];
  const warnings: string[] = [];
  for (const s of screws) {
    const sx = s.mx - wco[0], sy = s.my - wco[1], sz = s.mz - wco[2];
    const segs = job.segs;
    for (let i = 0; i < job.kinds.length; i++) {
      const o = i * 6;
      if (Math.min(segs[o + 2], segs[o + 5]) > sz) continue;
      if (distSeg(sx, sy, segs[o], segs[o + 1], segs[o + 3], segs[o + 4]) < keep) {
        hits.push({ screw_id: s.id, line: job.line_of_seg[i] });
        warnings.push(`This job runs into ${s.label} (line ${job.line_of_seg[i].toLocaleString()}).`);
        break;
      }
    }
  }
  return { hits, warnings };
}

/** MOCK ONLY: a rough sweep in the real wire format (tiles of u16 depth); the real one is exact (heightmap.rs). */
export function heightmap(job: MockAnalysis, inputs: Record<string, unknown>): HeightmapWire {
  const b = job.bounds ?? { min: [0, 0, 0], max: [100, 100, 0] };
  const r = num(inputs.bit_dia, 6.35) / 2;
  const ball = inputs.bit_type === "ball";
  const vbit = inputs.bit_type === "v";
  const pad = r + 2;
  const x0 = b.min[0] - pad, y0 = b.min[1] - pad;
  const w = b.max[0] - b.min[0] + 2 * pad, h = b.max[1] - b.min[1] + 2 * pad;
  const res = Math.max(num(inputs.res, 0.1), Math.sqrt((w * h) / num(inputs.max_nodes, 2_000_000)));
  const nx = Math.ceil(w / res) + 1, ny = Math.ceil(h / res) + 1;
  const top = 0, bottom = -19.05;
  const hm = new Float32Array(nx * ny);
  const upto = typeof inputs.upto_line === "number" ? inputs.upto_line : Infinity;
  const rc = Math.ceil(r / res);
  const segs = job.segs;
  for (let i = 0; i < job.kinds.length; i++) {
    if (job.line_of_seg[i] > upto) break;
    const o = i * 6;
    if (segs[o + 2] >= 0 && segs[o + 5] >= 0) continue;
    const len = Math.hypot(segs[o + 3] - segs[o], segs[o + 4] - segs[o + 1]);
    const n = Math.max(1, Math.ceil(len / (res * 0.7)));
    for (let k = 0; k <= n; k++) {
      const t = k / n;
      const px = segs[o] + (segs[o + 3] - segs[o]) * t, py = segs[o + 1] + (segs[o + 4] - segs[o + 1]) * t;
      const pz = segs[o + 2] + (segs[o + 5] - segs[o + 2]) * t;
      if (pz >= 0) continue;
      const ci = Math.round((px - x0) / res), cj = Math.round((py - y0) / res);
      for (let dj = -rc; dj <= rc; dj++) {
        for (let di = -rc; di <= rc; di++) {
          const i2 = ci + di, j2 = cj + dj;
          if (i2 < 0 || j2 < 0 || i2 >= nx || j2 >= ny) continue;
          const d = Math.hypot(di * res, dj * res);
          if (d > r) continue;
          const z = ball ? pz + r - Math.sqrt(r * r - d * d) : vbit ? pz + d : pz;
          const idx = j2 * nx + i2;
          if (z < hm[idx]) hm[idx] = z;
        }
      }
    }
  }
  const scale = (top - bottom) / 65535;
  const T = 64;
  const tiles: number[] = [];
  const bytes: number[] = [];
  for (let tj = 0; tj * T < ny; tj++) {
    for (let ti = 0; ti * T < nx; ti++) {
      const tw = Math.min(T, nx - ti * T), th = Math.min(T, ny - tj * T);
      let any = false;
      for (let rr = 0; rr < th && !any; rr++) for (let c = 0; c < tw; c++) if (hm[(tj * T + rr) * nx + ti * T + c] < 0) { any = true; break; }
      if (!any) continue;
      tiles.push(ti, tj);
      for (let rr = 0; rr < th; rr++) {
        for (let c = 0; c < tw; c++) {
          const q = Math.min(65535, Math.round(Math.max(0, top - Math.max(hm[(tj * T + rr) * nx + ti * T + c], bottom)) / scale));
          bytes.push(q & 255, q >> 8);
        }
      }
    }
  }
  let bin = "";
  for (let k = 0; k < bytes.length; k += 4096) bin += String.fromCharCode(...bytes.slice(k, k + 4096));
  const dia = r * 2;
  const cutter = ball ? { type: "ball" as const, diameter: dia } : vbit ? { type: "v" as const, diameter: dia, angle: 90, tip: 0 } : { type: "flat" as const, diameter: dia };
  const outline: [number, number][] = ball
    ? Array.from({ length: 13 }, (_, k) => { const d = (r * k) / 12; return [d, r - Math.sqrt(Math.max(0, r * r - d * d))] as [number, number]; })
    : vbit ? [[0, 0], [r, r]] : [[0, 0], [r, 0]];
  return {
    nx, ny, x0, y0, res, top, bottom, top_max: top, scale, level: null, key: 1, seg: job.kinds.length,
    bits: [{ tool: null, cutter, describe: `${dia.toFixed(3)} mm ${cutter.type}`, source: "settings", radius: r, outline }],
    runs: [[0, job.kinds.length, null]],
    tile: T, tiles, depth_b64: btoa(bin),
  };
}

/** MOCK ONLY: convex hulls (the real laps hug the job; see gantry-tools/src/perimeter.rs).
 *  Organic is one hull of everything, parts one hull per run of cuts between rapids, stock the box sent by the UI. */
export function perimeterLap(job: MockAnalysis, inputs: Record<string, unknown>) {
  const s = job.segs;
  const runs: [number, number][][] = [[]];
  for (let i = 0; i < job.kinds.length; i++) {
    if (job.kinds[i] === 0) {
      if (runs[runs.length - 1].length) runs.push([]);
      continue;
    }
    runs[runs.length - 1].push([s[i * 6], s[i * 6 + 1]], [s[i * 6 + 3], s[i * 6 + 4]]);
  }
  const cross = (o: number[], a: number[], b: number[]) => (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
  const hullOf = (list: [number, number][]) => {
    const pts = [...list].sort((a, b) => a[0] - b[0] || a[1] - b[1]);
    const half = (l: [number, number][]) => {
      const h: [number, number][] = [];
      for (const p of l) {
        while (h.length >= 2 && cross(h[h.length - 2], h[h.length - 1], p) <= 0) h.pop();
        h.push(p);
      }
      h.pop();
      return h;
    };
    return [...half(pts), ...half([...pts].reverse())];
  };
  const kind = inputs.kind === "parts" || inputs.kind === "stock" ? inputs.kind : "organic";
  const st = inputs.stock as number[] | undefined;
  if (kind === "stock" && !(Array.isArray(st) && st.length === 4)) throw new Error("RouterCraft doesn't know the stock size. Set it under Stock in the Job tab first.");
  const loops: [number, number][][] =
    kind === "stock"
      ? [[[st![0], st![1]], [st![2], st![1]], [st![2], st![3]], [st![0], st![3]]]]
      : kind === "parts"
        ? runs.filter((r) => r.length).map(hullOf).filter((h) => h.length >= 3)
        : [hullOf(runs.flat())];
  const hover = Number(inputs.hover ?? 12.7);
  const f = (v: number) => v.toFixed(3);
  const g = ["(Trace - mock)", "G21 G90 G17", "M5", `G0 Z${hover}`];
  for (const hull of loops) {
    g.push(...hull.map((p, i) => `${i ? "G1" : "G0"} X${f(p[0])} Y${f(p[1])}${i === 1 ? ` F${inputs.feed ?? 3810}` : ""}`));
    if (hull.length) g.push(`G1 X${f(hull[0][0])} Y${f(hull[0][1])}`);
  }
  return { gcode: g.join("\n"), outline: loops[0] ?? [], loops, kind };
}
