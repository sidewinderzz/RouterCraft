import { api, call, errText } from "../api/backend";
import type { Recover } from "../api/types";
import { store, type MachineHandle } from "../api/useMachine";
import { fmtLen, type Units } from "../format";

/**
 * Shown after the controller lost its position: it restarted (laptop closed, USB dropped, power
 * blip), or a limit switch or a reset stopped it dead. GRBL 1.1 can't be told its position, but
 * the work zero lives in the controller's memory through any reset, so homing brings every
 * coordinate back. Before homing this says so and offers Home; after homing it checks the zero and
 * offers to go back.
 */
export function RecoverBanner({ m, r, units }: { m: MachineHandle; r: Recover; units: Units }) {
  const homed = !!m.safety?.homed;
  const alarm = m.state.startsWith("Alarm");
  const at = (mm: number[]) => ["X", "Y", "Z"].map((a, i) => `${a} ${fmtLen(mm[i], units)}`).join(", ");
  const work = r.wco ? r.mpos.map((v, i) => v - r.wco![i]) : null;
  const where = work ? `${at(work)} from your zero` : `machine ${at(r.mpos)}`;
  // The job panel offers to pick the job up, with the line and the bit it needs.
  const jobNote = r.job ? ` ${r.job} can be picked up in the Job panel.` : "";
  const dismiss = () => call("recover_dismiss").catch(() => {});

  if (!homed) {
    return (
      <div className="banner" role="alert">
        <strong>{m.alarm ? "Alarm" : "Position lost"}</strong>
        <span className="grow">
          {m.alarm ? `${m.alarm.text} ` : r.job ? `It happened during ${r.job}. ` : r.moving ? "It happened in the middle of a move. " : ""}
          Last seen at {where}. Your zero is saved in the controller, so homing puts everything back (Z goes up first).
        </span>
        <button className="btn sm primary" disabled={!(m.idle || alarm)} onClick={() => m.act("Home", api.home)} title="$H: finds the corner, Z first">
          Home
        </button>
        {alarm && (
          <button className="btn sm" onClick={() => m.act("Unlock", api.unlock)} title="Unlocks without homing. The position can't be trusted until the machine homes.">
            Unlock
          </button>
        )}
      </div>
    );
  }

  const wco = m.status?.wco;
  // Setting a new X or Y zero ends this message, so a difference here is not the user's doing.
  const moved = r.wco && wco ? Math.max(...wco.slice(0, 2).map((v, i) => Math.abs(v - r.wco![i]))) : null;
  const zero =
    moved === null
      ? "The machine knows its position again."
      : moved < 0.02
        ? `The machine knows its position again, and your ${Math.abs(wco![2] - r.wco![2]) < 0.02 ? "zero is" : "X and Y zero are"} the same as before.`
        : `The machine knows its position again, but your zero is ${fmtLen(moved, units)} off from before. Check it before cutting.`;
  const goBack = async () => {
    try {
      await call("move_machine_xy", { x: r.mpos[0], y: r.mpos[1], label: "Go back to where it stopped" });
      dismiss();
    } catch (e) {
      store.toast("error", `Go back: ${errText(e)}`);
    }
  };
  return (
    <div className="banner info">
      <strong>Homed</strong>
      <span className="grow">{zero}{jobNote}</span>
      <button className="btn sm primary" disabled={!m.idle} onClick={goBack} title={`Raises Z to the safe height, then goes to ${where} in X and Y. Z is not lowered.`}>
        Go back to where it stopped
      </button>
      <button className="btn sm" onClick={dismiss}>Done</button>
    </div>
  );
}
