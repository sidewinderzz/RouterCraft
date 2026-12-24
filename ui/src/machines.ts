// The machines Machine setup offers. RouterCraft works from what the controller reports (travel, homing,
// speeds); this list only says which answers to start with and whether the 3D drawing fits.
// Plain code, so tests/machines.test.ts can run it.
import type { Prefs } from "./settings.ts";

export type MachineKind = {
  id: string;
  label: string;
  /** the name to start with; the user can type another */
  name: string;
  /** comes with a BitSetter */
  bitSetter: boolean;
  /** the 3D view can draw it: viewer/machine.ts knows the Shapeoko 5 Pro and nothing else */
  drawn: boolean;
};

export const MACHINES: MachineKind[] = [
  { id: "shapeoko-5-pro", label: "Shapeoko 5 Pro", name: "Shapeoko 5 Pro", bitSetter: true, drawn: true },
  { id: "carbide", label: "Another Shapeoko, or a Nomad", name: "Shapeoko", bitSetter: false, drawn: false },
  { id: "other", label: "Another GRBL router", name: "GRBL router", bitSetter: false, drawn: false },
];

export const machineKind = (id: string): MachineKind | null => MACHINES.find((k) => k.id === id) ?? null;

/** What changes when the user picks a machine. A name typed by hand stays. The questions under it
 *  get this machine's usual answer only while nobody has answered them yet. */
export function pickMachine(id: string, p: Prefs): Partial<Prefs> {
  const k = machineKind(id);
  const was = machineKind(p.machine);
  if (!k || k === was) return {};
  return {
    machine: k.id,
    ...(p.machineName.trim() === "" || p.machineName === was?.name ? { machineName: k.name } : {}),
    ...(k.drawn !== (was?.drawn ?? false) ? { machineLook: k.drawn ? ("ghost" as const) : ("off" as const) } : {}),
    ...(p.machineSetup ? {} : { bitSetter: k.bitSetter }),
  };
}
