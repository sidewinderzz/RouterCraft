// GRBL 1.1 firmware settings: names, units and what they do. (What its error and alarm codes mean
// comes from the backend, codes.rs.)

export type SettingInfo = { name: string; unit: string; desc: string; kind?: "mask" | "bool" | "num" };

export const GRBL_SETTINGS: Record<string, SettingInfo> = {
  $0: { name: "Step pulse time", unit: "µs", desc: "Length of the step pulse sent to the stepper drivers.", kind: "num" },
  $1: { name: "Step idle delay", unit: "ms", desc: "How long the steppers stay enabled after a move. 255 keeps them always on.", kind: "num" },
  $2: { name: "Step pulse invert", unit: "mask", desc: "Inverts the step signal per axis (bit 0 X, 1 Y, 2 Z).", kind: "mask" },
  $3: { name: "Step direction invert", unit: "mask", desc: "Reverses the direction of an axis (bit 0 X, 1 Y, 2 Z).", kind: "mask" },
  $4: { name: "Invert step enable pin", unit: "bool", desc: "Inverts the stepper enable pin.", kind: "bool" },
  $5: { name: "Invert limit pins", unit: "bool", desc: "Inverts the limit switch inputs.", kind: "bool" },
  $6: { name: "Invert probe pin", unit: "bool", desc: "Inverts the probe input.", kind: "bool" },
  $10: { name: "Status report options", unit: "mask", desc: "What the status report contains (bit 0 MPos/WPos, bit 1 buffer data).", kind: "mask" },
  $11: { name: "Junction deviation", unit: "mm", desc: "How fast the machine takes corners. Lower is slower and smoother.", kind: "num" },
  $12: { name: "Arc tolerance", unit: "mm", desc: "How finely G2/G3 arcs are split into lines.", kind: "num" },
  $13: { name: "Report in inches", unit: "bool", desc: "Report positions in inches. RouterCraft expects mm (0).", kind: "bool" },
  $20: { name: "Soft limits", unit: "bool", desc: "Refuse moves outside the travel set by $130-$132. Needs homing.", kind: "bool" },
  $21: { name: "Hard limits", unit: "bool", desc: "Stop with an alarm when a limit switch is hit.", kind: "bool" },
  $22: { name: "Homing cycle", unit: "bool", desc: "Enables $H homing. The machine starts locked until homed.", kind: "bool" },
  $23: { name: "Homing direction invert", unit: "mask", desc: "Which way each axis searches for its switch.", kind: "mask" },
  $24: { name: "Homing locate feed", unit: "mm/min", desc: "Slow feed used to find the switch precisely.", kind: "num" },
  $25: { name: "Homing search seek", unit: "mm/min", desc: "Fast feed used to find the switch.", kind: "num" },
  $26: { name: "Homing debounce", unit: "ms", desc: "Switch debounce delay during homing.", kind: "num" },
  $27: { name: "Homing pull-off", unit: "mm", desc: "How far the machine backs off the switches after homing.", kind: "num" },
  $30: { name: "Max spindle speed", unit: "rpm", desc: "Spindle speed at full PWM output.", kind: "num" },
  $31: { name: "Min spindle speed", unit: "rpm", desc: "Spindle speed at the lowest PWM output.", kind: "num" },
  $32: { name: "Laser mode", unit: "bool", desc: "Laser mode. Keep off (0) for a router.", kind: "bool" },
  $100: { name: "X steps/mm", unit: "steps/mm", desc: "Steps per millimeter for X.", kind: "num" },
  $101: { name: "Y steps/mm", unit: "steps/mm", desc: "Steps per millimeter for Y.", kind: "num" },
  $102: { name: "Z steps/mm", unit: "steps/mm", desc: "Steps per millimeter for Z.", kind: "num" },
  $110: { name: "X max rate", unit: "mm/min", desc: "Fastest X move (also the X rapid speed).", kind: "num" },
  $111: { name: "Y max rate", unit: "mm/min", desc: "Fastest Y move (also the Y rapid speed).", kind: "num" },
  $112: { name: "Z max rate", unit: "mm/min", desc: "Fastest Z move (also the Z rapid speed).", kind: "num" },
  $120: { name: "X acceleration", unit: "mm/s²", desc: "X acceleration.", kind: "num" },
  $121: { name: "Y acceleration", unit: "mm/s²", desc: "Y acceleration.", kind: "num" },
  $122: { name: "Z acceleration", unit: "mm/s²", desc: "Z acceleration.", kind: "num" },
  $130: { name: "X max travel", unit: "mm", desc: "X travel, used for soft limits and homing.", kind: "num" },
  $131: { name: "Y max travel", unit: "mm", desc: "Y travel, used for soft limits and homing.", kind: "num" },
  $132: { name: "Z max travel", unit: "mm", desc: "Z travel, used for soft limits and homing.", kind: "num" },
};

export const settingOrder = (k: string) => Number(k.replace("$", "")) || 0;

/** Things only gSender understands; GRBL rejects them. */
export const gsenderOnly = (gcode: string) => /^\s*%/m.test(gcode) || /\[[^\]]*\]/.test(gcode);
