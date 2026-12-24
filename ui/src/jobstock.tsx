// The loaded job's stock and the corner X/Y zero is measured on, shared by the Run page's
// panels (Position, Probe, Macros, Stock, Screws, 3D view).
import { createContext, useContext } from "react";
import type { Corner, StockBox, StockSource, ZeroShift } from "./stock";

export type JobStock = {
  /** the stock in use, work mm */
  box: StockBox | null;
  source: StockSource;
  /** what the loaded file says, if anything */
  file: StockBox | null;
  /** use the custom stock for this job even though the file has one */
  override: boolean;
  setOverride: (v: boolean) => void;
  /** the corner the user touches off on (also the BitZero corner) */
  corner: Corner;
  setCorner: (c: Corner) => void;
  /** set when that corner isn't the job's X0 Y0 */
  shift: ZeroShift | null;
  /** zeroing X/Y on `corner` isn't allowed yet, and why */
  blocked: string | null;
  /** the corner the job's X0 Y0 is on, when known */
  jobCorner: Corner | null;
};

const none: JobStock = { box: null, source: null, file: null, override: false, setOverride: () => {}, corner: "front-left", setCorner: () => {}, shift: null, blocked: null, jobCorner: null };
export const JobStockContext = createContext<JobStock>(none);
export const useJobStock = () => useContext(JobStockContext);
