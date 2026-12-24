// Lets the keyboard shortcuts and buttons in other panels reach an action through exactly the
// same checks as its own button. An entry is undefined while the action isn't allowed.
export const jobActions: { start?: () => void; moveJob?: () => void; fromLine?: (line?: number) => void; /** show the job up to this line in the 3D view */ showLine?: (line: number) => void;
  /** Trace: follow an outline of the job with the spindle off (the kind picked on the Trace button) */
  trace?: () => void;
  /** draw (or clear) the trace laps in the 3D view, work mm */
  showLap?: (loops: [number, number][][] | null, z: number) => void;
  /** ask "run this trace?" on a card in the 3D view, where the orange laps can be seen while deciding */
  askLap?: (q: { text: string; warnings: string[] }) => Promise<boolean>;
} = {};
