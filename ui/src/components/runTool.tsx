import type { ReactNode } from "react";
import { api } from "../api/backend";
import type { ToolInfo, ToolResult } from "../api/types";
import { act } from "../api/useMachine";
import { counted } from "../format";
import { confirmDialog, type ConfirmOpts } from "./ui";

export const splitLines = (g: string) => g.split(/\r?\n/).map((l) => l.trim()).filter(Boolean);

/**
 * Run a tool. Generate tools show their G-code in a confirm dialog and stream it with
 * send_lines on confirm. Returns the result (or undefined when it failed).
 */
export async function runTool(
  tool: ToolInfo,
  inputs: Record<string, unknown>,
  caution?: ReactNode,
  hooks?: { onResult?: (r: ToolResult) => void; onCancel?: () => void; first?: ConfirmOpts["first"] },
): Promise<ToolResult | undefined> {
  const r = await act(tool.name, () => api.toolRun(tool.id, inputs));
  if (!r) return undefined;
  hooks?.onResult?.(r);
  const routine = (r.data as { routine?: string } | undefined)?.routine;
  if (r.gcode && routine) {
    // A step-by-step routine (it reads probe touches as it goes): show the plan, then start it.
    const ok = await confirmDialog({
      title: `Run ${tool.name}?`,
      caution,
      body: r.message ? <p>{r.message}</p> : undefined,
      gcode: r.gcode,
      confirmLabel: "Start probing",
      tone: "go",
      first: hooks?.first,
    });
    if (ok) return act(tool.name, () => api.toolRun(tool.id, { ...inputs, go: true }));
    return r;
  }
  if (r.gcode) {
    const lines = splitLines(r.gcode);
    const ok = await confirmDialog({
      title: `Run ${tool.name}?`,
      caution,
      body: (
        <>
          {r.message && <p>{r.message}</p>}
          {r.warnings.length > 0 && (
            <div className="warning">
              {r.warnings.map((w) => (
                <div key={w}>{w}</div>
              ))}
            </div>
          )}
          <p className="hint">{counted(lines.length, "line")} will be sent through the safe streamer. It stops at the first error.</p>
        </>
      ),
      gcode: r.gcode,
      confirmLabel: "Run",
      tone: "go",
      first: hooks?.first,
    });
    if (ok) await act(tool.name, () => api.sendLines(lines, tool.name));
    else hooks?.onCancel?.();
  }
  return r;
}
