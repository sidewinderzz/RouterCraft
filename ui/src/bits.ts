// The bit a job wants next, in words, and where to set the router's speed dial for it. Used by
// every bit prompt (job start, a bit change inside a file, the next file of a queue).
import type { Analysis, BitUse } from "./api/types";
import type { LibTool } from "./components/JobExtras";

/** The router in the mount. A BitRunner only switches it on and off; its speed is a dial on top. */
export type Router = "carbide" | "makita" | "none";
export const ROUTERS: [Router, string][] = [
  ["carbide", "Carbide Compact Router"],
  ["makita", "Makita RT0701C"],
  ["none", "Another router, or a spindle"],
];

/** Dial number and the speed it gives. Carbide 3D's own chart for the Compact Router; Makita's
 *  manual for the RT0701C / RT0700C. Real speeds vary a little from router to router. */
const DIALS: Record<Exclude<Router, "none">, [number, number][]> = {
  carbide: [[1, 10000], [1.5, 12000], [2, 14000], [2.5, 16000], [3, 18000], [3.5, 20500], [4, 23000], [4.5, 25000], [5, 27000], [5.5, 29500], [6, 32000]],
  makita: [[1, 10000], [2, 12000], [3, 17000], [4, 22000], [5, 27000], [6, 30000]],
};

/** The dial setting closest to `rpm`, to the nearest half step. `short`: the router can't go that slow or fast. */
export function dialFor(rpm: number | null | undefined, router: Router): { dial: number; short: boolean } | null {
  if (router === "none" || !rpm || !(rpm > 0)) return null;
  const t = DIALS[router];
  const [lo, hi] = [t[0], t[t.length - 1]];
  if (rpm <= lo[1]) return { dial: lo[0], short: rpm < lo[1] * 0.95 };
  if (rpm >= hi[1]) return { dial: hi[0], short: rpm > hi[1] * 1.05 };
  const i = t.findIndex((p) => p[1] >= rpm);
  const [a, b] = [t[i - 1], t[i]];
  const d = a[0] + ((rpm - a[1]) / (b[1] - a[1])) * (b[0] - a[0]);
  return { dial: Math.round(d * 2) / 2, short: false };
}

const rpmText = (rpm: number) => `${Math.round(rpm).toLocaleString("en-US")} rpm`;

/** "Router dial 3 · 18,000 rpm". Null when there is no dial to set or the file gives no speed. */
export function dialText(rpm: number | null | undefined, router: Router): string | null {
  const d = dialFor(rpm, router);
  if (!d || !rpm) return null;
  return `Router dial ${d.dial} · ${rpmText(rpm)}${d.short ? " asked, out of the router's range" : ""}`;
}

/** The bit in words: the file's own name for it, else the tool library's, with its T number. */
export function bitText(b: Pick<BitUse, "tool" | "name"> | null | undefined, lib: LibTool[] = []): string | null {
  if (!b) return null;
  const name = b.name || (b.tool != null ? lib.find((t) => t.number === b.tool)?.name : undefined) || "";
  if (b.tool == null) return name || null;
  if (!name) return `T${b.tool}`;
  return new RegExp(`(^|\\D)${b.tool}(\\D|$)`).test(name) ? name : `T${b.tool} · ${name}`;
}

/** The bit the job starts with. */
export const firstBit = (a: Analysis | null | undefined): BitUse | null => a?.bits?.[0] ?? null;

/** The bit a job needs when it starts from source line `line`. `stops`: the line is a bit change,
 *  so the job stops there and asks for that bit itself. */
export function bitFrom(a: Analysis | null | undefined, line: number): { bit: BitUse | null; stops: boolean } {
  const bits = a?.bits ?? [];
  const bit = bits.filter((b) => b.line <= line).pop() ?? bits[0] ?? null;
  return { bit, stops: !!bit?.m6 && bit.line === line && bits.indexOf(bit) > 0 };
}

/** The bit a job paused at a tool change is waiting for: the change at or before source line `line`. */
export function bitAt(a: Analysis | null | undefined, line: number | null | undefined): BitUse | null {
  const changes = (a?.bits ?? []).filter((b) => b.m6);
  if (!changes.length) return null;
  const upto = changes.filter((b) => b.line <= (line ?? 0));
  return upto[upto.length - 1] ?? changes[0];
}

/** Bit changes that stop the job part way (a change at the very top is the bit it starts with). */
export const midChanges = (a: Analysis | null | undefined): number => (a?.bits ?? []).filter((b, i) => b.m6 && i > 0).length;
