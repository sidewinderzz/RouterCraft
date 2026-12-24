// Does the controller notice when the touch plate meets the bit? With the clip off, or a broken
// wire, it doesn't, and a probe drives the bit on into the plate. So the user touches the plate
// to the bit once before a probe, and the probe can't start until the controller has seen it.
import { useEffect, useState, useSyncExternalStore } from "react";
import { store } from "../api/useMachine";
import type { Prefs } from "../prefs";

const touching = () => !!store.get().status?.pins?.includes("P");

export function PlateCheck({ ready, passed }: { ready: (ok: boolean) => void; passed?: () => void }) {
  const closed = useSyncExternalStore(store.subscribe, touching);
  const [seen, setSeen] = useState(false);
  const [skip, setSkip] = useState(false);
  useEffect(() => {
    if (closed) setSeen(true);
  }, [closed]);
  const ok = skip || (seen && !closed);
  useEffect(() => {
    ready(ok);
    if (ok) passed?.();
  }, [ok, ready, passed]);
  return (
    <div className={`plate-check${skip ? " skipped" : ok ? " ok" : ""}`} role="status">
      <span className="dot" aria-hidden />
      <span className="grow">
        {skip
          ? "Not checked. Look at the clip and the wire yourself."
          : closed
            ? "The controller sees it. Now take the plate off the bit."
            : seen
              ? "The probe works. Put the plate in place."
              : "Clip the probe on and touch the plate to the bit for a moment, so RouterCraft can see that it works."}
      </span>
      {!ok && <button className="btn xs ghost" onClick={() => setSkip(true)} title="Some controllers don't report the probe input. The probe still works with them, but nothing can be checked first.">Skip</button>}
    </div>
  );
}

/** For the question before a probe (ConfirmOpts.first): the check, unless it is turned off. */
export const plateFirst = (prefs: Prefs, passed?: () => void) =>
  prefs.probeCheck ? (ready: (ok: boolean) => void) => <PlateCheck ready={ready} passed={passed} /> : undefined;
