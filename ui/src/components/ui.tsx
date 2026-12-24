// Small shared UI pieces: dialog shell, promise-based confirm dialog, number input.
import { createPortal } from "react-dom";
import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react";

/** The windows that are open, the topmost last. */
const openDialogs: object[] = [];

export function Dialog(p: { title: string; onClose: () => void; children: ReactNode; wide?: boolean; footer?: ReactNode; className?: string }) {
  const { onClose } = p;
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    const me = {};
    openDialogs.push(me);
    // Escape answers a question on top of a window, and leaves the window itself open.
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && openDialogs[openDialogs.length - 1] === me && close.current();
    window.addEventListener("keydown", onKey);
    return () => {
      openDialogs.splice(openDialogs.indexOf(me), 1);
      window.removeEventListener("keydown", onKey);
    };
  }, []);
  return (
    <div className="backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className={`dialog ${p.wide ? "wide" : ""} ${p.className ?? ""}`} role="dialog" aria-modal="true" aria-label={p.title}>
        <div className="dialog-head">
          <h2>{p.title}</h2>
          <button className="btn icon ghost" onClick={onClose} aria-label="Close">✕</button>
        </div>
        <div className="dialog-body">{p.children}</div>
        {p.footer && <div className="dialog-foot">{p.footer}</div>}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- confirm

export type ConfirmOpts = {
  title: string;
  body?: ReactNode;
  /** shows a scrollable G-code preview */
  gcode?: string;
  /** a prominent safety notice */
  caution?: ReactNode;
  confirmLabel?: string;
  tone?: "go" | "danger" | "primary";
  /** A second answer, shown between Cancel and the main button (see choiceDialog). */
  altLabel?: string;
  /** Something to do first, such as touching the plate to the bit. The main button waits until it
   *  says it is ready. */
  first?: (ready: (ok: boolean) => void) => ReactNode;
};
type Pending = ConfirmOpts & { id: number; resolve: (ok: boolean) => void; alt?: () => void };

let pending: Pending | null = null;
let asked = 0;
const subs = new Set<() => void>();
const set = (p: Omit<Pending, "id"> | null) => {
  pending = p && { ...p, id: ++asked };
  subs.forEach((s) => s());
};

export function confirmDialog(o: ConfirmOpts): Promise<boolean> {
  pending?.resolve(false);
  return new Promise((resolve) => set({ ...o, resolve }));
}

/** A question with two real answers. Resolves "ok", "alt", or null when cancelled. */
export function choiceDialog(o: ConfirmOpts & { altLabel: string }): Promise<"ok" | "alt" | null> {
  pending?.resolve(false);
  return new Promise((resolve) => {
    let alt = false;
    set({ ...o, alt: () => (alt = true), resolve: (ok) => resolve(alt ? "alt" : ok ? "ok" : null) });
  });
}

export function ConfirmHost() {
  const p = useSyncExternalStore(
    (cb) => {
      subs.add(cb);
      return () => void subs.delete(cb);
    },
    () => pending,
  );
  return p && <ConfirmBox key={p.id} p={p} />;
}

function ConfirmBox({ p }: { p: Pending }) {
  const [ready, setReady] = useState(!p.first);
  const done = (ok: boolean) => {
    set(null);
    p.resolve(ok);
  };
  return (
    <Dialog
      title={p.title}
      onClose={() => done(false)}
      wide={!!p.gcode}
      footer={
        <>
          <button className="btn ghost" onClick={() => done(false)}>Cancel</button>
          {p.altLabel && (
            <button
              className="btn"
              onClick={() => {
                p.alt?.();
                done(false);
              }}
            >
              {p.altLabel}
            </button>
          )}
          <button className={`btn ${p.tone ?? "primary"}`} disabled={!ready} onClick={() => done(true)} autoFocus>{p.confirmLabel ?? "OK"}</button>
        </>
      }
    >
      {p.caution && <div className="caution">{p.caution}</div>}
      {p.first?.(setReady)}
      {p.body && <div className="confirm-body">{p.body}</div>}
      {p.gcode && <pre className="gcode-preview">{p.gcode}</pre>}
    </Dialog>
  );
}

// ---------------------------------------------------------------- info icon

/**
 * Small (i) icon that holds the explanation a control used to print under itself. Hover shows it
 * as a tooltip; a click (or tap) pins it open as a bubble until clicked again or clicked away.
 */
export function Info(p: { children: ReactNode; text?: string }) {
  const [at, setAt] = useState<{ x: number; y: number } | null>(null);
  const ref = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!at) return;
    const off = (e: Event) => { if (e.target !== ref.current) setAt(null); };
    document.addEventListener("mousedown", off);
    document.addEventListener("scroll", off, true);
    return () => { document.removeEventListener("mousedown", off); document.removeEventListener("scroll", off, true); };
  }, [at]);
  const plain = p.text ?? (typeof p.children === "string" ? p.children : undefined);
  const W = 260;
  return (
    <>
      <button
        type="button"
        ref={ref}
        className={`info-i${at ? " on" : ""}`}
        aria-label="More info"
        title={at ? undefined : plain}
        onClick={(e) => {
          e.stopPropagation();
          e.preventDefault();
          if (at) return setAt(null);
          const r = e.currentTarget.getBoundingClientRect();
          setAt({ x: Math.max(8, Math.min(window.innerWidth - W - 8, r.left + r.width / 2 - W / 2)), y: r.bottom + 6 });
        }}
      >i</button>
      {at && createPortal(<div className="info-pop" role="note" style={{ left: at.x, top: at.y, width: W }}>{p.children}</div>, document.body)}
    </>
  );
}

// ---------------------------------------------------------------- number input

/** Number input that lets the user type freely and reports parsed numbers on change. Left empty,
 *  or with a number that wasn't taken, it shows the real one again when the user leaves it. */
export function NumInput(p: {
  value: number;
  onChange: (v: number) => void;
  step?: number;
  min?: number;
  max?: number;
  className?: string;
  disabled?: boolean;
  "aria-label"?: string;
}) {
  const [text, setText] = useState(String(p.value));
  useEffect(() => {
    if (Number(text) !== p.value) setText(String(p.value));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [p.value]);
  return (
    <input
      className={`input mono ${p.className ?? ""}`}
      type="number"
      inputMode="decimal"
      value={text}
      step={p.step}
      min={p.min}
      max={p.max}
      disabled={p.disabled}
      aria-label={p["aria-label"]}
      onChange={(e) => {
        setText(e.target.value);
        const n = Number(e.target.value);
        if (e.target.value.trim() !== "" && Number.isFinite(n)) p.onChange(n);
      }}
      onBlur={() => { if (text.trim() === "" || Number(text) !== p.value) setText(String(p.value)); }}
    />
  );
}

export function Collapse(p: { title: ReactNode; summary?: ReactNode; open: boolean; onToggle: () => void; children: ReactNode; className?: string }) {
  return (
    <div className={`tool ${p.open ? "open" : ""} ${p.className ?? ""}`}>
      <button className="tool-head" onClick={p.onToggle} aria-expanded={p.open}>
        <span className="tool-title">{p.title}</span>
        {p.summary !== undefined && <span className="tool-sum">{p.summary}</span>}
      </button>
      {p.open && <div className="tool-body">{p.children}</div>}
    </div>
  );
}

// ---------------------------------------------------------------- drop-down menu

/**
 * A button that opens a small menu under itself. `children` gets a `close` function so an
 * item can shut the menu after it has done its job. Closes on a click outside or Escape.
 */
export function Menu(p: {
  label: ReactNode;
  className?: string;
  title?: string;
  align?: "left" | "right";
  up?: boolean;
  disabled?: boolean;
  "aria-label"?: string;
  children: (close: () => void) => ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const pop = useRef<HTMLDivElement>(null);
  // Placed against the window, not the panel, so a scrolling panel can't cut the menu off.
  const [at, setAt] = useState<{ left: number; top: number } | null>(null);
  useLayoutEffect(() => {
    if (!open || !box.current || !pop.current) return setAt(null);
    const b = box.current.getBoundingClientRect();
    const w = pop.current.offsetWidth;
    const h = pop.current.offsetHeight;
    const left = Math.max(6, Math.min(p.align === "right" ? b.right - w : b.left, window.innerWidth - w - 6));
    const below = b.bottom + 6;
    const above = b.top - h - 6;
    const top = (p.up && above >= 6) || below + h > window.innerHeight - 6 ? Math.max(6, above) : below;
    setAt({ left, top });
  }, [open, p.align, p.up]);
  useEffect(() => {
    if (!open) return;
    const shut = () => setOpen(false);
    window.addEventListener("resize", shut);
    return () => window.removeEventListener("resize", shut);
  }, [open]);
  useEffect(() => {
    if (!open) return;
    const away = (e: PointerEvent) => {
      if (!box.current?.contains(e.target as Node) && !pop.current?.contains(e.target as Node)) setOpen(false);
    };
    const key = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("keydown", key);
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("keydown", key);
    };
  }, [open]);
  return (
    <div className="menu" ref={box}>
      <button className={p.className ?? "btn"} title={p.title} disabled={p.disabled} aria-label={p["aria-label"]} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(!open)}>
        {p.label}
      </button>
      {open &&
        // In the page body: a blurred toolbar or a scrolling panel would otherwise trap or clip it.
        createPortal(
          <div className="menu-pop" ref={pop} role="menu" style={at ? { left: at.left, top: at.top } : { visibility: "hidden" }}>
            {p.children(() => setOpen(false))}
          </div>,
          document.body,
        )}
    </div>
  );
}

/** One row of a Menu. `checked` draws a tick (for on/off and pick-one items). */
export function MenuItem(p: { onClick: () => void; children: ReactNode; disabled?: boolean; checked?: boolean; hint?: ReactNode; danger?: boolean; title?: string }) {
  return (
    <button role="menuitem" className={`menu-item${p.danger ? " danger" : ""}`} disabled={p.disabled} onClick={p.onClick} title={p.title}>
      <span className="tick" aria-hidden>{p.checked ? "✓" : ""}</span>
      <span className="grow">{p.children}</span>
      {p.hint && <small>{p.hint}</small>}
    </button>
  );
}

/** Small line icons drawn in the text colour (used instead of emoji). */
export function WarnIcon() {
  return <svg className="ico" width="13" height="13" viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2L15 14H1z" /><path d="M8 6.5v3.5M8 12v.01" /></svg>;
}
export function AutoIcon() {
  return <svg className="ico" width="14" height="14" viewBox="0 0 16 16" aria-hidden="true"><path d="M3 13L11 5M10 2v2M13 5h-2M13.5 2.5l-1.4 1.4M6 3l.5 1.5L8 5l-1.5.5L6 7l-.5-1.5L4 5l1.5-.5zM12 9l.4 1.1 1.1.4-1.1.4L12 12l-.4-1.1-1.1-.4 1.1-.4z" /></svg>;
}

/** One-colour line icons on a 16-unit grid, drawn in the text colour. `name` picks the shape. */
const ICONS = {
  up: "M4 10l4-4 4 4",
  down: "M4 6l4 4 4-4",
  left: "M10 4L6 8l4 4",
  right: "M6 4l4 4-4 4",
  back: "M8 3.5L3.5 8 8 12.5M3.5 8h9",
  skip: "M3 4l5 4-5 4zM12.5 4v8",
  undo: "M5.5 3.5L3 6l2.5 2.5M3 6h6a3.5 3.5 0 0 1 0 7H6.5",
  play: "M5 3.5l7 4.5-7 4.5z",
  check: "M3.5 8.5l3 3 6-7",
  minus: "M4 8h8",
  stop: "M4.5 4.5h7v7h-7z",
  close: "M4 4l8 8M12 4l-8 8",
  edit: "M3 13l.6-2.8L10.8 3l2.2 2.2-7.2 7.2zM9.6 4.2l2.2 2.2",
  more: "M3.5 8h.01M8 8h.01M12.5 8h.01",
  nw: "M11.5 11.5L4.5 4.5M4.5 10V4.5H10",
  ne: "M4.5 11.5l7-7M6 4.5h5.5V10",
  sw: "M11.5 4.5l-7 7M4.5 6v5.5H10",
  se: "M4.5 4.5l7 7M11.5 6v5.5H6",
} as const;
export type IconName = keyof typeof ICONS;
export function Icon({ name, size = 14, fill }: { name: IconName; size?: number; /** solid shape instead of an outline */ fill?: boolean }) {
  return (
    <svg className={`ico${fill ? " solid" : ""}`} width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">
      <path d={ICONS[name]} />
    </svg>
  );
}
