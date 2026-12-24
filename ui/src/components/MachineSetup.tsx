// What RouterCraft has to be told about the machine, because the controller doesn't say: which one it
// is, the router, the BitSetter, the touch plate. Asked once at the first start, and kept as the
// Machine tab in Settings.
import type { MachineHandle } from "../api/useMachine";
import { ROUTERS } from "../bits";
import { sizeOf } from "../bed";
import { fmtCoord, fromMm, roundFor, toMm, type Units } from "../format";
import { machineKind, MACHINES, pickMachine } from "../machines";
import { DEFAULT_PREFS, type Prefs, type SetPrefs } from "../prefs";
import { BITZERO, type TouchPlate } from "../settings";
import { confirmDialog, Dialog, Info, NumInput } from "./ui";

type Props = { m: MachineHandle; prefs: Prefs; setPrefs: SetPrefs };

const PLATES: [TouchPlate, string][] = [
  ["bitzero", "Carbide 3D BitZero V2"],
  ["flat", "Flat touch plate"],
  ["none", "None"],
];

/** The questions, as sections of a settings grid. */
export function MachineQuestions({ m, prefs, setPrefs }: Props) {
  const u = prefs.units;
  const len = (mm: number) => roundFor(fromMm(mm, u), u);
  const plate = (k: "plateFlatMm" | "plateCornerMm") => (v: number) => v > 0 && toMm(v, u) <= 25 && setPrefs({ [k]: toMm(v, u) });
  return (
    <>
      <section>
        <h3>Machine</h3>
        <div className="grid2">
          <label className="field">
            Which one
            <select className="select" value={machineKind(prefs.machine)?.id ?? ""} onChange={(e) => setPrefs((p) => pickMachine(e.target.value, p))}>
              {!machineKind(prefs.machine) && <option value="" disabled>Choose…</option>}
              {MACHINES.map((k) => <option key={k.id} value={k.id}>{k.label}</option>)}
            </select>
          </label>
          <label className="field">
            Name
            <input className="input" value={prefs.machineName} maxLength={60} onChange={(e) => setPrefs({ machineName: e.target.value })} placeholder="My router" />
          </label>
        </div>
        <div className="hint">Travel, homing and speeds come from the controller when it is connected.</div>
      </section>

      <section>
        <h3>Router</h3>
        <label className="field">
          <span>
            In the mount <Info>Bit prompts give the setting for this router's speed dial. Without a dial, or with another router, they give the speed the job asks for.</Info>
          </span>
          <select className="select" value={prefs.router} onChange={(e) => setPrefs({ router: e.target.value as Prefs["router"] })}>
            {ROUTERS.map(([k, l]) => <option key={k} value={k}>{l}</option>)}
          </select>
        </label>
      </section>

      <section>
        <h3>BitSetter</h3>
        <label className="switch block">
          <input type="checkbox" checked={prefs.bitSetter} onChange={(e) => setPrefs({ bitSetter: e.target.checked })} />
          <span>
            This machine has a BitSetter{" "}
            <Info>A button at a fixed spot. RouterCraft touches each bit to it, so Z zero stays right when you change bits. Another tool length sensor works the same way if it is wired to the controller's probe input.</Info>
          </span>
        </label>
        {prefs.bitSetter && <BitSetterSpot m={m} prefs={prefs} setPrefs={setPrefs} />}
      </section>

      <section>
        <h3>Touch plate</h3>
        <label className="field">
          For finding the zero
          <select className="select" value={prefs.touchPlate} onChange={(e) => setPrefs({ touchPlate: e.target.value as TouchPlate })}>
            {PLATES.map(([k, l]) => <option key={k} value={k}>{l}</option>)}
          </select>
        </label>
        {prefs.touchPlate === "bitzero" && (
          <div className="grid3">
            <label className="field">Lying flat ({u}) <NumInput value={len(prefs.plateFlatMm)} min={0} onChange={plate("plateFlatMm")} /></label>
            <label className="field">On a corner ({u}) <NumInput value={len(prefs.plateCornerMm)} min={0} onChange={plate("plateCornerMm")} /></label>
            <button className="btn sm ghost" style={{ alignSelf: "end" }} onClick={() => setPrefs(BITZERO)} title="15.5 mm lying flat, 13 mm hooked on a corner">BitZero V2 values</button>
          </div>
        )}
        {prefs.touchPlate === "flat" && (
          <label className="field" style={{ maxWidth: 200 }}>
            <span>Thickness ({u}) <Info>Measure it with calipers. Z zero is this much below the spot where the bit touches, so an error here goes straight into the depth of every cut.</Info></span>
            <NumInput value={len(prefs.plateFlatMm)} min={0} onChange={plate("plateFlatMm")} />
          </label>
        )}
        {prefs.touchPlate !== "none" && (
          <label className="switch block">
            <input type="checkbox" checked={prefs.probeCheck} onChange={(e) => setPrefs({ probeCheck: e.target.checked })} />
            <span>
              Check the plate before each probe{" "}
              <Info>RouterCraft has you touch the plate to the bit first, to see that the controller notices. With a loose clip or a broken wire it wouldn't, and the bit would drive on into the plate.</Info>
            </span>
          </label>
        )}
      </section>
    </>
  );
}

/** The BitSetter's place is wherever the spindle stands when the button is pressed. */
function BitSetterSpot({ m, prefs, setPrefs }: Props) {
  const u = prefs.units;
  const { bitsetterX: x, bitsetterY: y } = prefs;
  const known = x !== null && y !== null;
  const at = (a: number, b: number) => `X ${fmtCoord(a, u)}  Y ${fmtCoord(b, u)}`;
  const here = m.status?.mpos;
  const why = !m.connected ? "Connect to the machine first." : m.safety?.no_home ? "This needs a machine that can home." : m.safety?.place != null ? "Home the machine first." : !m.idle || m.jobActive ? "The machine has to stand still." : null;
  const set = async () => {
    if (!here) return;
    const [nx, ny] = [here[0], here[1]].map((v) => Math.round(v * 1000) / 1000);
    if (known && Math.hypot(nx - x, ny - y) > 0.01) {
      const ok = await confirmDialog({
        title: "Move the BitSetter position?",
        body: <p>It is {at(x, y)} now and will be {at(nx, ny)}, right where the spindle stands. The next bit is measured there.</p>,
        confirmLabel: "Use this spot",
      });
      if (!ok) return;
    }
    setPrefs({ bitsetterX: nx, bitsetterY: ny });
    m.toast("info", `BitSetter position set: ${at(nx, ny)} (machine)`);
  };
  return (
    <>
      <div className="row tight">
        <span className="grow">{known ? <span className="mono">{at(x, y)}</span> : "Position not set yet"}</span>
        <button className="btn sm" disabled={!!why || !here} title={why ?? undefined} onClick={set}>Set BitSetter position</button>
      </div>
      <div className="hint">
        {known ? "Machine position. To change it, home" : "Home"} the machine, jog the bit to right above the button, then press this.{why && !known ? ` ${why}` : ""}
      </div>
    </>
  );
}

/** Travel, bed and heights: the parts that only matter once the machine is in use. */
export function TravelSettings({ m, prefs, setPrefs }: Props) {
  const u = prefs.units;
  const len = (mm: number) => roundFor(fromMm(mm, u), u);
  const env = prefs.envelope;
  const told = m.connected && !!sizeOf(m.safety?.range ?? null);
  const setEnv = (patch: Partial<Prefs["envelope"]>) => setPrefs((p) => ({ envelope: { ...p.envelope, ...patch } }));
  const cantHome = m.connected && m.safety?.homing_enabled === false;
  return (
    <>
      <section>
        <h3>Size of the bed</h3>
        <label className="switch block">
          <input type="checkbox" checked={!prefs.bedByHand} onChange={(e) => setPrefs({ bedByHand: !e.target.checked })} />
          <span>Take it from the controller ($130 to $132)</span>
        </label>
        <div className="grid3">
          {([["X", "width"], ["Y", "depth"], ["Z", "height"]] as const).map(([l, k]) => (
            <label className="field" key={k}>
              {l} ({u}) <NumInput value={len(env[k])} min={1} disabled={!prefs.bedByHand} onChange={(v) => v > 0 && setEnv({ [k]: toMm(v, u) })} aria-label={`Bed size ${l}`} />
            </label>
          ))}
        </div>
        <div className="hint">
          {prefs.bedByHand ? "Only the 3D view uses this. The travel guard always goes by the controller." : told ? "As the controller says." : "Filled in when the machine connects."}
        </div>
      </section>

      <section>
        <h3>Travel</h3>
        <RealTravel m={m} prefs={prefs} setPrefs={setPrefs} />
        <label className="field" style={{ maxWidth: 260, marginTop: 8 }}>
          <span>
            Safe Z for trips ({u}, machine){" "}
            <Info>Z goes up to this height before the machine crosses the bed. 0 is the top, where homing leaves it, so this is a little below zero: far enough to stay clear of the switch.</Info>
          </span>
          <NumInput value={len(prefs.safeZMachine)} max={0} onChange={(v) => v <= 0 && toMm(v, u) >= -100 && setPrefs({ safeZMachine: toMm(v, u) })} aria-label="Safe Z for trips" />
        </label>
        {(cantHome || prefs.machineZeroByHand) && (
          <label className="switch block" style={{ marginTop: 8 }}>
            <input type="checkbox" checked={prefs.machineZeroByHand} onChange={(e) => setPrefs({ machineZeroByHand: e.target.checked })} />
            <span>
              I set machine zero by hand{" "}
              <Info>For a machine without homing switches that always stands in the same corner when it is switched on. RouterCraft then trusts its machine position and keeps your zeros after a restart. If it stood somewhere else, everything is off by that much and nothing warns you.</Info>
            </span>
          </label>
        )}
      </section>
    </>
  );
}

/** The travel the frame really has. $130-$132 are often a round number past the end of the rails.
 * RouterCraft stops jogs, Move here and every checked move at the shorter of the two. */
function RealTravel({ m, prefs, setPrefs }: Props) {
  const u = prefs.units;
  const rt = prefs.realTravel ?? DEFAULT_PREFS.realTravel;
  const axes = [["x", "$130"], ["y", "$131"], ["z", "$132"]] as const;
  const longer = axes.filter(([a, k]) => rt[a] > 0 && Number(m.settings[k]) > rt[a] + 0.5);
  return (
    <div className="field">
      <span>
        Real travel ({u}, 0 = as the controller says){" "}
        <Info>Many controllers are set to a little more travel than the frame has. Jog slowly to each far end until it is just short of the frame and read the machine position. Jogs and moves then stop 1 mm short of the shorter one.</Info>
      </span>
      <div className="grid3">
        {axes.map(([a, k]) => (
          <label key={a} className="field">
            <span>{a.toUpperCase()} {m.settings[k] ? <span className="hint">({k} {len2(m.settings[k], u)})</span> : null}</span>
            <NumInput
              aria-label={`Real ${a.toUpperCase()} travel`}
              value={roundFor(fromMm(rt[a], u), u)}
              min={0}
              onChange={(v) => v >= 0 && setPrefs((p) => ({ realTravel: { ...p.realTravel, [a]: toMm(v, u) } }))}
            />
          </label>
        ))}
      </div>
      {longer.length > 0 && (
        <span className="hint">
          The controller still allows more ({longer.map(([, k]) => `${k}=${m.settings[k]}`).join(", ")}), so its own soft limits won't catch a move another program sends. Set{" "}
          {longer.map(([a, k]) => `${k}=${rt[a].toFixed(0)}`).join(", ")} on the Firmware tab to match.
        </span>
      )}
    </div>
  );
}
const len2 = (mm: string, u: Units) => roundFor(fromMm(Number(mm), u), u);

/** The first start. Closing it without an answer asks again next time. */
export function FirstSetup({ m, prefs, setPrefs, onLater }: Props & { onLater: () => void }) {
  const chosen = !!machineKind(prefs.machine);
  return (
    <Dialog
      title="Set up your machine"
      wide
      className="settings first"
      onClose={onLater}
      footer={
        <>
          <button className="btn ghost" onClick={onLater}>Not now</button>
          <button className="btn primary" disabled={!chosen} title={chosen ? undefined : "Pick your machine first"} onClick={() => setPrefs({ machineSetup: true })}>Done</button>
        </>
      }
    >
      <p>RouterCraft asks this once. You can change it later in Settings, on the Machine tab.</p>
      <div className="settings-grid">
        <section className="wide">
          <h3>Units</h3>
          <div className="seg words">
            {([["mm", "Millimeters"], ["in", "Inches"]] as [Units, string][]).map(([k, l]) => (
              <button key={k} className={prefs.units === k ? "on" : ""} onClick={() => setPrefs({ units: k })}>{l}</button>
            ))}
          </div>
        </section>
        <MachineQuestions m={m} prefs={prefs} setPrefs={setPrefs} />
      </div>
      <div className="caution">
        <strong>RouterCraft moves a real machine.</strong> Its checks catch many mistakes, not all of them. Stay next to the machine while it runs, within reach of its power
        switch or emergency stop, and wear eye protection. Run a new job in the air first, with Z zero set well above the stock.
      </div>
      <p className="hint">No machine at hand? Pick SIMULATOR under Connect to try everything on a pretend one.</p>
    </Dialog>
  );
}
