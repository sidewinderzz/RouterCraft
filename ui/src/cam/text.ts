// Text on the CAM page: the computer's fonts and words turned into outlines (in Rust).
import { call } from "../api/backend";
import type { TextDraw } from "./geom";
import type { CamPoly } from "./model";

export type FontInfo = { name: string; family: string; path: string; index: number };

let cache: Promise<FontInfo[]> | null = null;
export const loadFonts = () => (cache ??= call<FontInfo[]>("cam_fonts").catch((e) => { cache = null; throw e; }));

const LAST_KEY = "gantry.cam.font";
export function rememberFont(f: TextDraw["font"]) {
  try {
    localStorage.setItem(LAST_KEY, JSON.stringify(f));
  } catch {
    /* no storage */
  }
}
/** The font to start new text with: the last one used, else a plain sans font. */
export function defaultFont(list: FontInfo[]): TextDraw["font"] | null {
  try {
    const last = JSON.parse(localStorage.getItem(LAST_KEY) ?? "null");
    if (last && list.some((f) => f.path === last.path && f.index === last.index)) return last;
  } catch {
    /* no storage */
  }
  const pick = ["Arial Black", "Arial Bold", "Arial", "Segoe UI Bold", "DejaVu Sans Bold", "DejaVu Sans", "Liberation Sans Bold", "Liberation Sans"]
    .map((n) => list.find((f) => f.name === n))
    .find(Boolean) ?? list[0];
  return pick ? { name: pick.name, path: pick.path, index: pick.index } : null;
}

export const textPolys = (d: TextDraw) =>
  call<CamPoly[]>("cam_text", { text: d.text, font_path: d.font.path, font_index: d.font.index, height: d.height, spacing: d.spacing, line_gap: d.line_gap, align: d.align, x: d.x, y: d.y });
