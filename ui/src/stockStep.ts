// A STEP model of the stock with its top faces coloured: read into stock paint. Used by the
// Stock card (Machine page), the CAM page's Job setup, and opening a zip or files that hold a
// file named stock.step.
import { call } from "./api/backend";
import type { StockPaint } from "./stock";

type StepPaint = { size: [number, number, number]; up: string; regions: { color: string; loops: [number, number][][] }[]; notes: string[] };

export const bytesB64 = (bytes: Uint8Array) => {
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin);
};

/** Read the coloured top of a STEP model. size is width, depth, thickness in mm as it lies on the bed. */
export async function readStockStep(name: string, bytes: Uint8Array): Promise<{ step: NonNullable<StockPaint["step"]>; size: [number, number, number]; notes: string[] }> {
  const r = await call<StepPaint>("stock_paint_step", { name, b64: bytesB64(bytes) });
  return { step: { name, width: r.size[0], depth: r.size[1], regions: r.regions }, size: r.size, notes: r.notes };
}

/** Paint from a STEP model, keeping the paint thickness already set. */
export const withStep = (paint: StockPaint, step: NonNullable<StockPaint["step"]>): StockPaint => ({ ...paint, layout: "step", step });
