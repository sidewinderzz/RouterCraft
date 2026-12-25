// Display helpers. Everything internal is mm; the user picks mm or inches for display.
export type Units = "mm" | "in";

/** mm to the display unit. Tolerates a missing or text value from an imported file (0). */
export const fromMm = (mm: number, u: Units) => { const n = Number(mm) || 0; return u === "in" ? n / 25.4 : n; };
export const toMm = (v: number, u: Units) => (u === "in" ? v * 25.4 : v);

export function fmtCoord(mm: number | null | undefined, u: Units) {
  if (mm === null || mm === undefined || Number.isNaN(mm)) return "—";
  const v = fromMm(mm, u);
  const s = v.toFixed(u === "in" ? 4 : 3);
  return s === "-0.000" || s === "-0.0000" ? s.slice(1) : s;
}

/** Length in the user's units with the unit label. */
export function fmtLen(mm: number, u: Units, digits?: number) {
  const d = digits ?? (u === "in" ? 3 : 1);
  return `${fromMm(mm, u).toFixed(d)} ${u}`;
}

export const fmtFeed = (mmMin: number, u: Units) => (u === "in" ? `${Math.round(mmMin / 25.4)}` : `${Math.round(mmMin)}`);
export const feedUnit = (u: Units) => (u === "in" ? "in/min" : "mm/min");

export function fmtDuration(ms: number | null | undefined) {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) return "—";
  const s = Math.round(ms / 1000);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  if (h) return `${h}h ${String(m).padStart(2, "0")}m`;
  if (m) return `${m}m ${String(sec).padStart(2, "0")}s`;
  return `${sec}s`;
}

/** A number with its word: "1 shape", "3 shapes". */
export const counted = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;

export const fmtInt = (n: number) => Math.round(n).toLocaleString("en-US");
export const baseName = (p: string) => p.split(/[\\/]/).pop() ?? p;

/** Round to a sensible number of decimals for an input box. */
export const roundFor = (v: number, u: Units) => Number(v.toFixed(u === "in" ? 4 : 3));
