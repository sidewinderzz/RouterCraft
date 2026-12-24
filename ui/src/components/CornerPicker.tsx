import { Info } from "./ui";
// Top-down picture of the stock: click a corner. Optionally draws the BitZero on that corner,
// turned so its square top lies toward the inside of the stock, and where the Z touch lands.
export type Corner = "front-left" | "front-right" | "back-left" | "back-right";
export const CORNERS: Corner[] = ["back-left", "back-right", "front-left", "front-right"];

const W = 200;
const H = 128;
const PAD = 22;

/** SVG position of a corner (y grows downward, front is at the bottom). */
function at(c: Corner): [number, number] {
  return [c.endsWith("left") ? PAD : W - PAD, c.startsWith("front") ? H - PAD : PAD];
}

type Props = {
  value: Corner;
  onChange: (c: Corner) => void;
  /** draw the BitZero on the chosen corner */
  bitzero?: boolean;
  /** second point to show (e.g. the far end of the edge being measured) */
  second?: Corner | null;
  disabled?: boolean;
  label?: string;
  /** mark the job's X0 Y0 on this corner */
  zeroMark?: Corner | null;
};

export function CornerPicker({ value, onChange, bitzero, second, disabled, label = "Stock corner", zeroMark, small }: Props & { small?: boolean }) {
  const [cx, cy] = at(value);
  const ix = value.endsWith("left") ? 1 : -1; // inward, SVG x
  const iy = value.startsWith("front") ? -1 : 1; // inward, SVG y
  const s = 30; // plate size in px
  const r = 6;
  return (
    <div className={`corner-picker${small ? " small" : ""}`}>
      <svg viewBox={`0 0 ${W} ${H}`} role="radiogroup" aria-label={label}>
        <rect className="cp-stock" x={PAD} y={PAD} width={W - 2 * PAD} height={H - 2 * PAD} rx={2} />
        <text className="cp-label" x={W / 2} y={H - 6} textAnchor="middle">front</text>
        <text className="cp-label" x={W / 2} y={13} textAnchor="middle">back</text>
        {second && (() => {
          const [sx, sy] = at(second);
          return <line className="cp-edge" x1={cx} y1={cy} x2={sx} y2={sy} />;
        })()}
        {CORNERS.map((c) => {
          const [x, y] = at(c);
          const on = c === value;
          return (
            <g
              key={c}
              role="radio"
              aria-checked={on}
              aria-label={c.replace("-", " ")}
              tabIndex={disabled ? -1 : 0}
              className={`cp-corner ${on ? "on" : ""} ${disabled ? "off" : ""}`}
              onClick={() => !disabled && onChange(c)}
              onKeyDown={(e) => (e.key === "Enter" || e.key === " ") && !disabled && onChange(c)}
            >
              <circle cx={x} cy={y} r={11} className="cp-hit" />
              <circle cx={x} cy={y} r={on ? 5 : 4} className="cp-dot" />
            </g>
          );
        })}
        {zeroMark && (() => {
          const [zx, zy] = at(zeroMark);
          return (
            <text className="cp-zero" x={zx + (zeroMark.endsWith("left") ? 9 : -9)} y={zy + (zeroMark.startsWith("front") ? -7 : 14)} textAnchor={zeroMark.endsWith("left") ? "start" : "end"}>
              job X0 Y0
            </text>
          );
        })()}
        {bitzero && (
          <g className="cp-bitzero" pointerEvents="none">
            {/* square top toward the inside, lug and bore on the corner */}
            <rect x={ix > 0 ? cx + 3 : cx - 3 - s} y={iy > 0 ? cy + 3 : cy - 3 - s} width={s} height={s} rx={3} />
            <circle cx={cx} cy={cy} r={r + 3} />
            <circle className="cp-bore" cx={cx} cy={cy} r={r} />
            <circle className="cp-ztouch" cx={cx + ix * 15} cy={cy + iy * 15} r={2.6} />
          </g>
        )}
      </svg>
      <div className="hint cp-caption">
        {value.replace("-", " ")}
        {bitzero && <Info>The dot on the plate is where Z is probed.</Info>}
      </div>
    </div>
  );
}
