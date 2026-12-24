// A small shaded picture of a router bit, drawn from its library entry: flat end mill, ball
// nose or V-bit (at its real angle), with spiral flutes and a metal shank. Sizes are relative:
// a 1/2 in bit fills the width, smaller bits are drawn narrower.
import { useId } from "react";
import type { LibTool } from "./JobExtras";

type Bit = Pick<LibTool, "kind" | "diameter_mm" | "angle_deg">;

export function BitPicture(p: { bit: Bit; size?: number; title?: string }) {
  const id = useId().replace(/:/g, "");
  const size = p.size ?? 48;
  const { kind } = p.bit;
  const W = 60, H = 120, cx = W / 2;
  // Cutter width in the picture: 1/2 in or more = 44 px, never thinner than 10 px.
  const cw = Math.max(10, Math.min(44, (p.bit.diameter_mm / 12.7) * 44));
  const r = cw / 2;
  const shankW = kind === "v" ? Math.min(cw, 26) : Math.min(cw, 26);
  const tipY = 112;
  // Where the cutting part starts (top) and the tip shape.
  let cutTop = 56;
  let tip = "";
  let cutPath = "";
  if (kind === "v") {
    const half = ((p.bit.angle_deg ?? 90) / 2) * (Math.PI / 180);
    const h = Math.min(54, r / Math.tan(Math.max(half, 0.1)));
    cutTop = tipY - h - 6;
    cutPath = `M${cx - r} ${cutTop} L${cx + r} ${cutTop} L${cx + r} ${tipY - h} L${cx} ${tipY} L${cx - r} ${tipY - h} Z`;
    tip = `M${cx - r} ${tipY - h} L${cx} ${tipY} L${cx + r} ${tipY - h}`;
  } else if (kind === "ball") {
    cutPath = `M${cx - r} ${cutTop} L${cx + r} ${cutTop} L${cx + r} ${tipY - r} A${r} ${r} 0 0 1 ${cx - r} ${tipY - r} Z`;
    tip = `M${cx + r} ${tipY - r} A${r} ${r} 0 0 1 ${cx - r} ${tipY - r}`;
  } else {
    cutPath = `M${cx - r} ${cutTop} L${cx + r} ${cutTop} L${cx + r} ${tipY} L${cx - r} ${tipY} Z`;
    tip = `M${cx - r} ${tipY} L${cx + r} ${tipY}`;
  }
  // Spiral flutes: slanted bands across the cutting part.
  const flutes: string[] = [];
  for (let y = cutTop - 30; y < tipY + 10; y += 11) flutes.push(`M${cx - r - 2} ${y + 10} L${cx + r + 2} ${y}`);
  return (
    <svg width={size * (W / H)} height={size} viewBox={`0 0 ${W} ${H}`} role="img" aria-label={p.title ?? `${kind === "v" ? `${p.bit.angle_deg ?? 90}° V-bit` : kind === "ball" ? "Ball nose bit" : "Flat end mill"}`}>
      <defs>
        <linearGradient id={`m${id}`} x1="0" x2="1" y1="0" y2="0">
          <stop offset="0" stopColor="#5b6370" />
          <stop offset="0.35" stopColor="#e5e8ec" />
          <stop offset="0.6" stopColor="#a9b0b9" />
          <stop offset="1" stopColor="#4a515c" />
        </linearGradient>
        <linearGradient id={`c${id}`} x1="0" x2="1" y1="0" y2="0">
          <stop offset="0" stopColor="#7a5a14" />
          <stop offset="0.35" stopColor="#f5c25a" />
          <stop offset="0.6" stopColor="#c9921f" />
          <stop offset="1" stopColor="#6b4c0e" />
        </linearGradient>
        <clipPath id={`k${id}`}><path d={cutPath} /></clipPath>
      </defs>
      {/* shank */}
      <rect x={cx - shankW / 2} y={4} width={shankW} height={cutTop - 2} rx={2} fill={`url(#m${id})`} />
      <ellipse cx={cx} cy={4} rx={shankW / 2} ry={2} fill="#c9ced5" />
      {/* cutting part */}
      <path d={cutPath} fill={`url(#c${id})`} />
      <g clipPath={`url(#k${id})`} stroke="#4a3408" strokeWidth={2.2} opacity={0.55}>
        {flutes.map((d, i) => <path key={i} d={d} />)}
      </g>
      <path d={tip} fill="none" stroke="#3a2906" strokeWidth={1.2} />
    </svg>
  );
}
