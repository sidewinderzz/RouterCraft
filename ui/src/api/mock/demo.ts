// MOCK ONLY. Builds a small sign job ("GANTRY" + a rounded border) for demos and screenshots.

type Pt = [number, number];

function ellipse(cx: number, cy: number, rx: number, ry: number, a0: number, a1: number, n = 24): Pt[] {
  const out: Pt[] = [];
  for (let i = 0; i <= n; i++) {
    const a = ((a0 + ((a1 - a0) * i) / n) * Math.PI) / 180;
    out.push([cx + rx * Math.cos(a), cy + ry * Math.sin(a)]);
  }
  return out;
}

const LETTERS: Record<string, Pt[][]> = {
  G: [[...ellipse(15, 20, 15, 20, 40, 330), [30, 18], [17, 18]]],
  A: [[[0, 0], [15, 40], [30, 0]], [[6, 16], [24, 16]]],
  N: [[[0, 0], [0, 40], [30, 0], [30, 40]]],
  T: [[[0, 40], [30, 40]], [[15, 40], [15, 0]]],
  R: [[[0, 0], [0, 40], [18, 40], ...ellipse(18, 30, 11, 10, 90, -90, 12), [0, 20]], [[12, 20], [30, 0]]],
  Y: [[[0, 40], [15, 20], [30, 40]], [[15, 20], [15, 0]]],
};

const f = (v: number) => v.toFixed(3).replace(/\.?0+$/, "") || "0";

export function demoJob(): { name: string; text: string } {
  const out: string[] = [
    "(RouterCraft demo sign)",
    "G21 G90 G94",
    "T1 (1/8in flat end mill)",
    "M3 S18000",
    "G0 Z5",
  ];
  const word = "GANTRY";
  const ox = 20, oy = 25, pitch = 42;
  [...word].forEach((ch, i) => {
    for (const depth of [-1.5, -3]) {
      for (const stroke of LETTERS[ch]) {
        const [sx, sy] = stroke[0];
        out.push(`G0 Z5`, `G0 X${f(ox + i * pitch + sx)} Y${f(oy + sy)}`, `G1 Z${f(depth)} F300`);
        for (const [px, py] of stroke.slice(1)) out.push(`G1 X${f(ox + i * pitch + px)} Y${f(oy + py)} F1200`);
      }
    }
  });
  out.push("G0 Z5", "M5", "M6 T2 (1/4in flat end mill)", "M3 S18000");
  // Rounded border, two passes, arcs as G2/G3.
  const x0 = 5, y0 = 5, x1 = 270, y1 = 85, r = 10;
  for (const depth of [-3, -6]) {
    out.push("G0 Z5", `G0 X${f(x0 + r)} Y${y0}`, `G1 Z${f(depth)} F400`);
    out.push(`G1 X${x1 - r} Y${y0} F1500`, `G3 X${x1} Y${y0 + r} I0 J${r}`);
    out.push(`G1 X${x1} Y${y1 - r}`, `G3 X${x1 - r} Y${y1} I${-r} J0`);
    out.push(`G1 X${x0 + r} Y${y1}`, `G3 X${x0} Y${y1 - r} I0 J${-r}`);
    out.push(`G1 X${x0} Y${y0 + r}`, `G3 X${x0 + r} Y${y0} I${r} J0`);
  }
  out.push("G0 Z15", "M5", "G0 X0 Y0", "M30");
  return { name: "gantry-sign.nc", text: out.join("\n") + "\n" };
}
