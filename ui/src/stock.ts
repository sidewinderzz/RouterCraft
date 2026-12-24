// Stock setup: the board's size and where it sits relative to work zero. Everything is in
// work coordinates (mm). Used by the 3D view, the material-removal simulation, the live
// retract floor and typed screw positions.
export type StockOrigin = "front-left" | "front-right" | "back-left" | "back-right" | "center";
export type StockPrefs = {
  /** use this stock instead of the size in the file's comments */
  on: boolean;
  width: number; // X, mm
  depth: number; // Y, mm
  thick: number; // Z, mm
  /** which point of the stock is X0 Y0 */
  origin: StockOrigin;
  /** Z0 on the top or the bottom (spoilboard) of the stock */
  zZero: "top" | "bottom";
  /** look of the stock in the 3D cut view */
  wood: Wood;
  /** the grain runs along X or Y */
  grain: "x" | "y";
  /** paint on the top (the cut view shows wood wherever a cut goes through it) */
  paint: StockPaint;
};
export type PaintLayout = "none" | "one" | "quarters" | "halves-lr" | "halves-fb" | "step";
export type StockPaint = {
  layout: PaintLayout;
  /** one colour per area, in the order PAINT_AREAS names them */
  colors: string[];
  /** paint film thickness, mm */
  thick: number;
  /** painted faces read from a STEP model of the stock: mm from its front-left corner */
  step?: { name: string; width: number; depth: number; regions: PaintRegion[] } | null;
};
export type PaintRegion = { color: string; loops: [number, number][][] };
export const PAINT_LAYOUTS: [PaintLayout, string][] = [
  ["none", "Bare wood"],
  ["one", "Painted, one color"],
  ["quarters", "Painted in quarters"],
  ["halves-lr", "Painted, left and right halves"],
  ["halves-fb", "Painted, front and back halves"],
  ["step", "Painted like a STEP model…"],
];
/** Names of the painted areas, looking down on the board (back is up). */
export const PAINT_AREAS: Record<PaintLayout, string[]> = {
  none: [],
  one: ["Top"],
  quarters: ["Back left", "Back right", "Front left", "Front right"],
  "halves-lr": ["Left", "Right"],
  "halves-fb": ["Back", "Front"],
  step: [],
};
export const DEFAULT_PAINT: StockPaint = { layout: "none", colors: ["#c0392b", "#2e8b3e", "#e8c21c", "#1b1b1b"], thick: 0.05 };

/** The painted areas for a board `w` x `d` mm, from its front-left corner. Null: bare wood. */
export function paintRegions(p: StockPaint | undefined, w: number, d: number): PaintRegion[] | null {
  if (!p || p.layout === "none") return null;
  if (p.layout === "step") return p.step?.regions.length ? p.step.regions : null;
  const c = (i: number) => p.colors[i] ?? DEFAULT_PAINT.colors[i] ?? "#888888";
  const box = (x0: number, y0: number, x1: number, y1: number): [number, number][][] => [[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]];
  const hw = w / 2, hd = d / 2;
  switch (p.layout) {
    case "one":
      return [{ color: c(0), loops: box(0, 0, w, d) }];
    case "quarters":
      return [
        { color: c(0), loops: box(0, hd, hw, d) },
        { color: c(1), loops: box(hw, hd, w, d) },
        { color: c(2), loops: box(0, 0, hw, hd) },
        { color: c(3), loops: box(hw, 0, w, hd) },
      ];
    case "halves-lr":
      return [{ color: c(0), loops: box(0, 0, hw, d) }, { color: c(1), loops: box(hw, 0, w, d) }];
    case "halves-fb":
      return [{ color: c(0), loops: box(0, hd, w, d) }, { color: c(1), loops: box(0, 0, w, hd) }];
  }
  return null;
}
export type Wood = "plain" | "pine" | "oak" | "maple" | "walnut" | "cherry" | "mdf";
export const WOODS: [Wood, string][] = [
  ["pine", "Pine"],
  ["oak", "Oak"],
  ["maple", "Maple"],
  ["walnut", "Walnut"],
  ["cherry", "Cherry"],
  ["mdf", "MDF"],
  ["plain", "Plain (no grain)"],
];

export const DEFAULT_STOCK: StockPrefs = { on: false, width: 609.6, depth: 304.8, thick: 19.05, origin: "front-left", zZero: "top", wood: "pine", grain: "x", paint: DEFAULT_PAINT };

export type StockBox = { x0: number; y0: number; width: number; depth: number; top: number; bottom: number };

export function stockBox(s: StockPrefs | undefined): StockBox | null {
  if (!s?.on || !(s.width > 0) || !(s.depth > 0) || !(s.thick > 0)) return null;
  const { width: w, depth: d } = s;
  const x0 = s.origin === "center" ? -w / 2 : s.origin.endsWith("right") ? -w : 0;
  const y0 = s.origin === "center" ? -d / 2 : s.origin.startsWith("back") ? -d : 0;
  const top = s.zZero === "top" ? 0 : s.thick;
  return { x0, y0, width: w, depth: d, top, bottom: top - s.thick };
}

export type Corner = "front-left" | "front-right" | "back-left" | "back-right";

/** A point measured from a stock corner, inward along both edges, in work coordinates. */
export function fromCorner(b: StockBox, c: Corner, dx: number, dy: number): [number, number] {
  const right = c.endsWith("right");
  const back = c.startsWith("back");
  const x = right ? b.x0 + b.width - dx : b.x0 + dx;
  const y = back ? b.y0 + b.depth - dy : b.y0 + dy;
  return [x, y];
}

// ---------------------------------------------------------------- the job's stock

/** Where the stock the Run page uses came from. */
export type StockSource = "file" | "custom" | null;

/**
 * The stock for the loaded job. A job that says its stock (RouterCraft CAM, Carbide Create's
 * `(stockMin:)`/`(stockMax:)` comments) uses that, so it follows the job's size. The custom
 * stock is for G-code that doesn't say, or when "override" is on for this job.
 */
export function jobStock(custom: StockPrefs, file: StockBox | null | undefined, override: boolean): { box: StockBox | null; source: StockSource } {
  if (file && !override) return { box: file, source: "file" };
  if (file) {
    // Your own size for a job that states its stock: keep the job's zero where the file puts it
    // (same corner, same Z0 side). Only the size changes.
    const zc = zeroCorner(file);
    const zZero = Math.abs(file.top) < 0.05 ? "top" : "bottom";
    const box = stockBox({ ...custom, on: true, origin: zc ?? custom.origin, zZero });
    return { box, source: box ? "custom" : null };
  }
  const box = stockBox(custom);
  return { box, source: box ? "custom" : null };
}

/** The corner of the stock nearest work X0 Y0 (where the job's zero is), or null when zero isn't on a corner. */
export function zeroCorner(b: StockBox): Corner | null {
  const tol = 0.05;
  const x = Math.abs(b.x0) < tol ? "left" : Math.abs(b.x0 + b.width) < tol ? "right" : null;
  const y = Math.abs(b.y0) < tol ? "front" : Math.abs(b.y0 + b.depth) < tol ? "back" : null;
  return x && y ? (`${y}-${x}` as Corner) : null;
}

/**
 * Measuring X/Y zero on a different corner than the job's zero: the work X/Y that corner has
 * in the job, so zeroing there keeps X0 Y0 where the job wants it. Null when there is nothing
 * to shift (no stock known, or the corner already is X0 Y0).
 */
export type ZeroShift = { corner: Corner; x: number; y: number };
export function zeroShift(b: StockBox | null, corner: Corner): ZeroShift | null {
  if (!b) return null;
  const [x, y] = fromCorner(b, corner, 0, 0);
  const r = (v: number) => Math.round(v * 1000) / 1000 || 0;
  if (Math.abs(x) < 1e-3 && Math.abs(y) < 1e-3) return null;
  return { corner, x: r(x), y: r(y) };
}

/**
 * What zeroing X/Y on `corner` does. On the job's own zero corner it's a plain zero. On any other
 * corner RouterCraft needs the board's size to know where that corner is from the job's zero: the stock
 * set in CAM (from the file) or the custom (measured) size. With neither it refuses.
 */
export type ZeroPlan = { shift: ZeroShift | null; blocked: string | null; jobCorner: Corner | null };
export function zeroPlan(b: StockBox | null, source: StockSource, corner: Corner): ZeroPlan {
  const jobCorner = b ? zeroCorner(b) : null;
  const c = cornerLabel(corner);
  if (!b) {
    if (corner === "front-left") return { shift: null, blocked: null, jobCorner };
    return {
      shift: null,
      jobCorner,
      blocked: `RouterCraft doesn't know this job's stock, so it can't tell where the ${c} corner is. Turn on the custom stock under Stock (Job tab), enter the board's measured size and where the file's X0 Y0 is, or zero on the front-left corner.`,
    };
  }
  if (corner === jobCorner) return { shift: null, blocked: null, jobCorner };
  if (source !== "custom" && source !== "file") {
    return {
      shift: null,
      jobCorner,
      blocked: `To zero on the ${c} corner, RouterCraft needs your board's real size. Under Stock (Job tab), turn on "Use the custom size" and enter the measured width and depth. Or zero on the ${jobCorner ? cornerLabel(jobCorner) : "job's zero"} corner.`,
    };
  }
  return { shift: zeroShift(b, corner), blocked: null, jobCorner };
}

export const cornerLabel = (c: Corner) => c.replace("-", " ");

/** Points on the stock to travel to: the four corners and the centre, in work mm. */
export type StockPoint = { id: Corner | "center"; label: string; arrow: string; x: number; y: number };
export function stockPoints(b: StockBox | null): StockPoint[] {
  if (!b) return [];
  const x1 = b.x0 + b.width, y1 = b.y0 + b.depth;
  return [
    { id: "back-left", label: "Back-left corner", arrow: "↖", x: b.x0, y: y1 },
    { id: "back-right", label: "Back-right corner", arrow: "↗", x: x1, y: y1 },
    { id: "center", label: "Center", arrow: "•", x: b.x0 + b.width / 2, y: b.y0 + b.depth / 2 },
    { id: "front-left", label: "Front-left corner", arrow: "↙", x: b.x0, y: b.y0 },
    { id: "front-right", label: "Front-right corner", arrow: "↘", x: x1, y: b.y0 },
  ];
}
