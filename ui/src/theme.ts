// Themes. The default is RouterCraft's own look: dark neutral surfaces, floating tiles, one theme
// colour picked in the View menu. The rest come from themes/extra.json (themes/NOTICE.md says
// from where). A theme is a set of CSS variables on <html>, so styles.css stays the one place
// that says what uses them.
import extra from "./themes/extra.json" with { type: "json" };

export type ThemeColors = {
  header: string; headerText: string;
  pageTop: string; pageBottom: string; pageEdge: string;
  panel: string; panel2: string; raised: string; input: string; hover: string;
  border: string; borderStrong: string;
  text: string; muted: string;
  accent: string; accentInk: string; selected: string; selectedInk: string;
  green: string; red: string; amber: string; blue: string; cyan: string; violet: string;
  axisX: string; axisY: string; axisZ: string;
  grid: string; gridMajor: string;
};
export type Theme = {
  id: string;
  name: string;
  base: "dark" | "light";
  /** where the palette comes from */
  from?: string;
  /** the accent is part of the theme's character (1-bit, phosphor), so the colour dots are off */
  fixedAccent?: boolean;
  radius?: number | null;
  radiusSm?: number | null;
  /** the default theme's backdrop: lighter in the middle, darker toward the window edges */
  spotlight?: boolean;
  c: ThemeColors;
};

/** The theme colours of the View menu. Blue is the default theme's own. */
export const ACCENTS: { name: string; color: string }[] = [
  { name: "Blue", color: "#4d8dff" },
  { name: "Teal", color: "#2fc4b2" },
  { name: "Purple", color: "#9b7bff" },
  { name: "Gold", color: "#e8b33c" },
  { name: "Orange", color: "#ff8a3d" },
  { name: "Rose", color: "#f06a9a" },
];

export const GANTRY: Theme = {
  id: "gantry",
  name: "RouterCraft",
  base: "dark",
  spotlight: true,
  c: {
    header: "#0c0e10", headerText: "#e7e9ec",
    pageTop: "#15191d", pageBottom: "#14181c", pageEdge: "#0b0d0f",
    panel: "#21252a", panel2: "#191c20", raised: "#2a2f36", input: "#121417", hover: "#2b3138",
    border: "#2c3138", borderStrong: "#3a414a",
    text: "#e7e9ec", muted: "#9aa3ad",
    accent: "#4d8dff", accentInk: "#0b1018", selected: "", selectedInk: "",
    green: "#5cc97b", red: "#ff5a5f", amber: "#f2c14e", blue: "#5aa9ff", cyan: "#4fb3d9", violet: "#9b7be0",
    axisX: "#ff4d4d", axisY: "#4de06a", axisZ: "#5aa9ff",
    grid: "#22272d", gridMajor: "#333a42",
  },
};

export const THEMES: Theme[] = [GANTRY, ...(extra as Theme[])];
export const themeById = (id: string | null | undefined): Theme => THEMES.find((t) => t.id === id) ?? GANTRY;

// ---------------------------------------------------------------- colour helpers
function rgb(hex: string): [number, number, number] {
  let h = hex.replace("#", "");
  if (h.length === 3) h = h.split("").map((x) => x + x).join("");
  return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16)) as [number, number, number];
}
const hex = (c: number[]) => "#" + c.map((v) => Math.round(Math.max(0, Math.min(255, v))).toString(16).padStart(2, "0")).join("");
export function mix(a: string, b: string, t: number): string {
  const [x, y] = [rgb(a), rgb(b)];
  return hex(x.map((v, i) => v + (y[i] - v) * t));
}
function luminance(c: string): number {
  const [r, g, b] = rgb(c).map((v) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
export function contrast(a: string, b: string): number {
  const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
}
/** The lowest contrast a colour has on any of these surfaces. */
const lowest = (color: string, on: string[]) => Math.min(...on.map((s) => contrast(color, s)));
/** Dark or white ink, whichever reads better on all of these. */
const bw = (...on: string[]) => (lowest("#0b1018", on) >= lowest("#ffffff", on) ? "#0b1018" : "#ffffff");
/** A colour that reads as text on all of these: pulled toward `to` until it does, and no further
 *  than it has to be. */
function ink(color: string, to: string, on: string[], min = 4.5): string {
  let c = color;
  for (let i = 1; i <= 10 && lowest(c, on) < min; i++) c = mix(color, to, i / 10);
  return c;
}

// ---------------------------------------------------------------- resolve + apply
export type Resolved = { theme: Theme; accent: string; vars: Record<string, string>; view: ViewColors };
/** What the 3D view (WebGL, so no CSS variables) takes from the theme. */
export type ViewColors = { dark: boolean; grid: string; gridMajor: string; bed: string; envelope: string; bbox: string; accent: string; axisX: string; axisY: string; axisZ: string };

export function resolveTheme(id: string | null | undefined, accentPref: string | null | undefined): Resolved {
  const theme = themeById(id);
  const c = theme.c;
  const dark = theme.base === "dark";
  const own = !accentPref || theme.fixedAccent;
  const accent = own ? c.accent : accentPref!;
  // Text on the theme colour. A theme can name its own, but some palettes (One Dark, Solarized)
  // put white on a light accent, so an ink that reads under 4.5:1 is swapped.
  const accentInk = own && c.accentInk && contrast(c.accentInk, accent) >= 4.5 ? c.accentInk : bw(accent);
  // Selected rows and the picked half of a switch: a deep shade of the theme colour, unless the
  // theme brings its own and the colour wasn't changed.
  const selected = own && c.selected ? c.selected : mix(c.input, accent, dark ? 0.28 : 0.22);
  const selectedInk0 = own && c.selectedInk ? c.selectedInk : mix(accent, c.text, 0.72);
  const selectedInk = contrast(selectedInk0, selected) >= 4.5 ? selectedInk0 : contrast(c.text, selected) >= 4.5 ? c.text : bw(selected);
  // Secondary text has to read on every surface it lands on: tiles, the darker rows inside them
  // and input wells. Several palettes have a dim text under 4.5:1 on one of those, so it is
  // pulled toward the text colour until it passes on the worst of them.
  // A button under the pointer takes the hover colour, so that counts as a surface too.
  const surfaces = [c.panel, c.panel2, c.input, c.raised, c.hover];
  // The body text gets the same floor (Solarized Light ships 4.1:1 on its own panels).
  const text = ink(c.text, bw(...surfaces), surfaces);
  // A status colour as text also lands on a faint wash of itself (badges, a picked tool). It is
  // pulled toward white (black in a light theme), not toward the text: the text of some palettes
  // only just passes itself, and red has to stay red.
  const onAny = (col: string) => {
    const on = [...surfaces, mix(c.panel, col, 0.14), mix(c.raised, col, 0.2)];
    return ink(col, bw(...on), on);
  };
  // A little over the floor: the glass over the 3D view is a tile with some of the page showing through.
  const muted = ink(c.muted, text, surfaces, 4.75);
  const dimmer = mix(muted, c.panel, 0.18);
  const faint = lowest(dimmer, surfaces) >= 4.5 ? dimmer : muted;
  // The same for the quiet text on the top bar (menus, the closed page tab, the status bar).
  // The bar's own text is measured on the bar with a hover tint over it (an open menu, the chip).
  const headerWorst = mix(c.header, c.headerText, 0.12);
  const headerText = ink(c.headerText, bw(headerWorst), [headerWorst]);
  let headerMuted = mix(headerText, c.header, 0.38);
  for (let i = 0; i < 6 && contrast(headerMuted, c.header) < 4.5; i++) headerMuted = mix(headerMuted, headerText, 0.3);
  const radius = theme.radius ?? 8;
  const radiusSm = theme.radiusSm ?? Math.min(5, radius);
  const flat = radius === 0;
  // Start / Pause / Stop stay green / amber / red in every theme, deep enough to carry a label.
  const solid = (col: string) => {
    let bg = dark ? mix(col, "#000000", 0.4) : contrast(col, "#ffffff") >= 3 ? col : mix(col, "#000000", 0.35);
    // Deepen it (or lift it, under dark ink) until the label passes 4.5:1.
    for (let i = 0; i < 6 && contrast(bg, bw(bg)) < 4.5; i++) bg = mix(bg, bw(bg) === "#ffffff" ? "#000000" : "#ffffff", 0.08);
    return [bg, bw(bg)];
  };
  const [go, goInk] = solid(c.green);
  const [pause, pauseInk] = solid(c.amber);
  const [danger, dangerInk] = solid(c.red);
  // The picked half of a switch: a strong shade of the theme colour.
  let segOn = own && c.selected ? selected : mix(accent, c.panel2, 0.45);
  for (let i = 0; i < 6 && contrast(segOn, text) < 4.5 && contrast(segOn, bw(segOn)) < 4.5; i++) segOn = mix(segOn, bw(segOn) === "#ffffff" ? "#000000" : "#ffffff", 0.08);
  const segInk = own && c.selected ? selectedInk : contrast(segOn, text) >= 4.5 ? text : bw(segOn);
  const headerAccent = contrast(accent, c.header) >= 4.5 ? accent : headerText;
  const onHeader = (col: string) => ink(col, headerText, [c.header]);
  const backdrop = theme.spotlight
    ? `linear-gradient(to bottom, ${c.pageTop}, ${c.pageTop}00 90px), radial-gradient(ellipse 70% 75% at 50% 46%, #1b2026 0%, ${c.pageBottom} 45%, ${c.pageEdge} 100%)`
    : `linear-gradient(to bottom, ${c.pageTop}, ${c.pageBottom})`;
  const vars: Record<string, string> = {
    "--header": c.header, "--header-text": headerText, "--header-muted": headerMuted,
    "--page-top": c.pageTop, "--page-bottom": c.pageBottom, "--page-edge": c.pageEdge,
    "--backdrop": backdrop, "--header-accent": headerAccent,
    "--go": go, "--go-ink": goInk, "--pause": pause, "--pause-ink": pauseInk, "--danger": danger, "--danger-ink": dangerInk,
    "--seg-on": segOn, "--seg-on-ink": segInk,
    "--bg": c.pageTop,
    "--panel": c.panel, "--panel-2": c.panel2, "--raised": c.raised, "--input": c.input,
    "--hover": c.hover, "--pressed": mix(c.hover, text, 0.08),
    "--border": c.border, "--border-strong": c.borderStrong,
    "--tile-edge": theme.spotlight ? "#333a43" : c.border,
    "--text": text, "--muted": muted, "--faint": faint,
    "--accent": accent, "--accent-hover": mix(accent, dark ? "#ffffff" : "#000000", 0.14),
    "--accent-dim": mix(accent, c.panel2, 0.45), "--accent-ink": accentInk,
    "--accent-fill": selected, "--accent-text": selectedInk,
    "--accent-on-panel": onAny(accent),
    "--green": c.green, "--red": c.red, "--amber": c.amber, "--warn": c.amber, "--blue": c.blue, "--cyan": c.cyan, "--violet": c.violet,
    "--green-ink": onAny(c.green), "--red-ink": onAny(c.red), "--amber-ink": onAny(c.amber),
    "--blue-ink": onAny(c.blue), "--violet-ink": onAny(c.violet),
    "--header-amber": onHeader(c.amber), "--header-red": onHeader(c.red),
    "--axis-x": c.axisX, "--axis-y": c.axisY, "--axis-z": c.axisZ,
    "--axis-x-ink": onAny(c.axisX), "--axis-y-ink": onAny(c.axisY), "--axis-z-ink": onAny(c.axisZ),
    "--grid": c.grid, "--grid-major": c.gridMajor,
    "--radius": radius + "px", "--radius-sm": radiusSm + "px",
    "--radius-tile": (flat ? 0 : Math.max(radius + 2, 10)) + "px", "--radius-blob": (flat ? 0 : 12) + "px",
    "--shadow-tile": flat ? "none" : dark ? "0 6px 16px rgba(0,0,0,0.43)" : "0 4px 14px rgba(0,0,0,0.13)",
    "--shadow-pop": dark ? "0 10px 30px rgba(0,0,0,0.5)" : "0 10px 30px rgba(0,0,0,0.2)",
  };
  const view: ViewColors = {
    dark,
    grid: c.grid, gridMajor: c.gridMajor,
    bed: mix(c.pageBottom, dark ? "#000000" : "#ffffff", 0.18),
    envelope: mix(c.muted, c.pageTop, 0.25),
    bbox: c.text,
    accent,
    axisX: c.axisX, axisY: c.axisY, axisZ: c.axisZ,
  };
  return { theme, accent, vars, view };
}

let current: Resolved = resolveTheme(null, null);
const listeners = new Set<(r: Resolved) => void>();
export const currentTheme = () => current;
export function onTheme(fn: (r: Resolved) => void): () => void {
  listeners.add(fn);
  return () => void listeners.delete(fn);
}

const CACHE = "gantry.theme";
export function applyTheme(id: string | null | undefined, accent: string | null | undefined) {
  current = resolveTheme(id, accent);
  const root = document.documentElement;
  for (const [k, v] of Object.entries(current.vars)) root.style.setProperty(k, v);
  root.style.colorScheme = current.theme.base;
  root.dataset.theme = current.theme.id;
  root.dataset.base = current.theme.base;
  root.dataset.flat = String(current.vars["--radius"] === "0px");
  try {
    localStorage.setItem(CACHE, JSON.stringify({ id: current.theme.id, accent: accent ?? null }));
  } catch {
    /* private mode */
  }
  listeners.forEach((fn) => fn(current));
}
/** Before the first paint: the theme of the last run, so the window never flashes the default. */
export function applyCachedTheme() {
  try {
    const t = JSON.parse(localStorage.getItem(CACHE) ?? "null");
    applyTheme(t?.id, t?.accent);
  } catch {
    applyTheme(null, null);
  }
}
