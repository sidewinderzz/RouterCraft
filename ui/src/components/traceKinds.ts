// The three things Trace can follow.
// The lap is made in Rust (gantry-tools/src/perimeter.rs, tool id "perimeter").
export type TraceKind = "organic" | "parts" | "stock";

export const TRACE_KINDS: { id: TraceKind; label: string; menu: string; hint: string }[] = [
  { id: "organic", label: "Organic", menu: "Organic: round the whole cut area", hint: "One lap hugging everything the job cuts. Close or nested parts are wrapped together." },
  { id: "parts", label: "Parts", menu: "Parts: round each part", hint: "One lap around the outside of each part. A pocket is traced around its edge, not filled." },
  { id: "stock", label: "Stock", menu: "Stock: round the stock edge", hint: "One lap around the edge of the stock, with the center of the bit on the edge." },
];

export const traceKind = (v: unknown): TraceKind => (v === "parts" || v === "stock" ? v : "organic");

/** Which of the Trace tool's inputs each kind uses. */
export const traceInputs = (kind: TraceKind) => ["hover", "feed", "offset", ...(kind === "organic" ? ["hug"] : kind === "parts" ? ["part_gap"] : [])];
