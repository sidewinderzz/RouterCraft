import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { api, transport } from "../api/backend";
import type { Macro, ToolInfo } from "../api/types";
import type { Prefs, SetPrefs } from "../prefs";
import { setMacroList } from "./macroStore";
import { ProbeOptions, runProbe } from "./ProbePanel";
import type { Units } from "../format";
import { useJobStock } from "../jobstock";
import { measureBit } from "./bitsetter";
import type { MachineHandle } from "../api/useMachine";
import { gsenderOnly } from "../grbl";
import { confirmDialog, Dialog, Icon, Menu, MenuItem, WarnIcon } from "./ui";

/** Run a macro, warning first if it holds gSender-only lines. Shared with the right-click menu. */
export async function runMacro(m: MachineHandle, mac: Macro) {
  if (gsenderOnly(mac.gcode)) {
    const go = await confirmDialog({
      title: `Run "${mac.name}"?`,
      caution: <>This macro uses gSender-only syntax (<code>%</code> lines or <code>[expressions]</code>). GRBL will reject those lines and the macro stops at the first error.</>,
      gcode: mac.gcode,
      confirmLabel: "Run anyway",
      tone: "danger",
    });
    if (!go) return;
  }
  m.act(`Macro ${mac.name}`, () => api.macroRun(mac.name));
}

export function MacrosPanel({ m, tools, prefs, setPrefs, units }: { m: MachineHandle; tools: ToolInfo[]; prefs: Prefs; setPrefs: SetPrefs; units: Units }) {
  const [macros, setMacros] = useState<Macro[]>([]);
  const [probeOpts, setProbeOpts] = useState(false);
  const [edit, setEdit] = useState<{ index: number; macro: Macro } | null>(null);
  const [manage, setManage] = useState(false);
  const file = useRef<HTMLInputElement>(null);
  const { act } = m;
  const { linkUp } = m;
  const ready = m.idle && !m.jobActive;
  // Probing is also allowed at a tool change.
  const probeReady = m.idle && (!m.jobActive || m.job.state === "tool_change");
  const corner = String(prefs.toolInputs.probe_xyz?.corner ?? "front-left").replace("-", " ");
  const { shift, blocked } = useJobStock();
  const plate = prefs.touchPlate;
  const bed = JSON.stringify([m.connected, m.safety?.no_home, m.safety?.range, m.safety?.home_low]);

  const reload = useCallback(async () => {
    const l = await act("Load macros", api.macrosList);
    if (l) setMacros(l);
  }, [act]);
  // Also when the machine connects: until the user saves their own, the list follows the machine.
  useEffect(() => {
    if (linkUp) reload();
  }, [linkUp, bed, reload]);
  // The AI agent can add macros: show them straight away.
  useEffect(
    () =>
      transport.onEvent((e) => {
        if (e.type === "agent" && e.entry?.kind === "changed" && e.entry?.what === "macros") reload();
      }),
    [reload],
  );

  const save = async (next: Macro[]) => {
    const ok = await act("Save macros", () => api.macrosSave(next).then(() => true));
    if (ok) setMacros(next);
    return !!ok;
  };

  const run = (mac: Macro) => runMacro(m, mac);
  useEffect(() => setMacroList(macros), [macros]);

  // The column must not scroll: show the rows of macros that fit under the
  // tiles above, and put the rest in a "More" menu in the last cell. Position and Jog keep
  // their room; macros give way first. Editing shows them all.
  const grid = useRef<HTMLDivElement>(null);
  const [rows, setRows] = useState(99);
  // Most rows that really fit at this column height. Set when a guess turns out to overflow,
  // so the panel can't flip between "More 4" and a row of buttons forever: a guess a few px too
  // generous makes the column scroll, the fit folds the row away again, and round it goes.
  // Cleared when the column changes height.
  const cap = useRef<{ h: number; rows: number } | null>(null);
  useLayoutEffect(() => {
    const g = grid.current;
    const col = g?.closest<HTMLElement>(".column");
    if (!g || !col) return;
    const fit = () => {
      const kids = [...col.children].filter((c) => (c as HTMLElement).offsetParent !== null) as HTMLElement[];
      if (!kids.length) return;
      const cs = getComputedStyle(col);
      const content = kids[kids.length - 1].getBoundingClientRect().bottom - kids[0].getBoundingClientRect().top + parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom);
      const row = (g.firstElementChild as HTMLElement | null)?.offsetHeight ?? 28;
      const gap = parseFloat(getComputedStyle(g).rowGap) || 6;
      // With no room for even one row (a banner on a short window) the grid folds away and
      // every macro goes in a "More" menu in the tile's head, so nothing is cut off at the bottom.
      const away = g.offsetParent === null;
      // Folded away, the quick buttons also lose their 8px bottom padding and 1px line
      // (styles.css, .panel:has(> .macros[hidden])), so count those back in. A macro row is
      // the same button as a quick one, so use its real height rather than a guess.
      const quick = g.parentElement?.querySelector<HTMLElement>(".macros.quick .btn");
      const awayRow = quick?.offsetHeight || 32;
      const room = col.clientHeight - (content - g.offsetHeight) - (away ? (parseFloat(getComputedStyle(g.parentElement!).rowGap) || 8) + 9 : 0);
      let n = Math.max(0, Math.floor((room + gap) / ((away ? awayRow : row) + gap)));
      if (cap.current && cap.current.h !== col.clientHeight) cap.current = null;
      if (cap.current) n = Math.min(n, cap.current.rows);
      setRows(n);
    };
    fit();
    const ro = new ResizeObserver(fit);
    ro.observe(col);
    for (const c of col.children) if (!c.contains(g)) ro.observe(c);
    return () => ro.disconnect();
  }, [macros.length, manage, plate, prefs.bitSetter]);
  // After the buttons are laid out: if the column now scrolls, that many rows didn't fit.
  // Drop one and remember it for this height.
  useLayoutEffect(() => {
    const col = grid.current?.closest<HTMLElement>(".column");
    if (!col || manage || rows === 0 || rows >= 99) return;
    if (col.scrollHeight > col.clientHeight + 1) {
      cap.current = { h: col.clientHeight, rows: rows - 1 };
      setRows(rows - 1);
    }
  }, [rows, manage]);
  const cells = rows * 2;
  const shown = manage || (cells > 0 && macros.length <= cells) ? macros : macros.slice(0, Math.max(0, cells - 1));
  const more = macros.slice(shown.length);
  const moreItems = (close: () => void) =>
    more.map((mac, j) => (
      <MenuItem key={j + mac.name} disabled={!ready} title={mac.description || mac.gcode} onClick={() => { close(); run(mac); }}>
        {mac.name}
      </MenuItem>
    ));

  const importFile = async (f: File) => {
    const json = await f.text();
    const l = await act("Import macros", () => api.macrosImport({ json }));
    if (l) {
      setMacros(l);
      m.toast("info", `Imported macros from ${f.name}`);
    }
  };

  return (
    <section className="panel">
      <div className="panel-head">
        <span className="panel-title">Macros</span>
        <div className="row tight">
          {manage && <button className="btn xs active" onClick={() => setManage(false)}>Done</button>}
          {!manage && shown.length === 0 && more.length > 0 && (
            <Menu className="btn xs macro-more" align="right" label={<>More<span className="count">{more.length}</span><span className="caret">▼</span></>} title={`Your ${more.length} macros (no room to show them as buttons right now)`}>
              {(close) => <>{moreItems(close)}</>}
            </Menu>
          )}
          <Menu className="btn xs icon ghost" align="right" aria-label="Macro options" title="New, edit, import" label={<Icon name="more" size={16} />}>
            {(close) => (
              <>
                <MenuItem disabled={!linkUp} onClick={() => { close(); setEdit({ index: -1, macro: { name: "", gcode: "" } }); }}>New macro…</MenuItem>
                <MenuItem disabled={!macros.length} checked={manage} onClick={() => { close(); setManage(!manage); }} title="Click a macro to change or delete it">Edit macros</MenuItem>
                <MenuItem disabled={!linkUp} onClick={() => { close(); file.current?.click(); }} title="A gSender or UGS macro export (JSON)">Import…</MenuItem>
                <div className="menu-sep" />
                <MenuItem onClick={() => { close(); setProbeOpts(true); }} title="Stock corner for Probe XYZ, touch speeds, and what happens with the bit when a job starts">Probe and bit options…</MenuItem>
              </>
            )}
          </Menu>
        </div>
        <input
          ref={file}
          type="file"
          accept=".json,application/json"
          hidden
          onChange={(e) => {
            const f = e.target.files?.[0];
            if (f) importFile(f);
            e.target.value = "";
          }}
        />
      </div>
      {(plate !== "none" || prefs.bitSetter) && (
        <div className="macros quick">
          {plate === "bitzero" && (
            <button className="btn sm" disabled={!probeReady || !!blocked} onClick={() => runProbe("probe_xyz", tools, prefs, shift)} title={blocked ? blocked : `BitZero on the ${corner} corner of the stock, bit inside the bore. Sets X, Y and Z zero. Shows the moves and asks before it starts. The corner is in Probe and bit options (the three dots).`}>
              Probe XYZ
            </button>
          )}
          {plate !== "none" && (
            <button className="btn sm" disabled={!probeReady} onClick={() => runProbe("probe_z", tools, prefs, null, setPrefs)} title={plate === "bitzero" ? "Sets Z zero with the BitZero. Before it starts it says whether it takes the plate as lying flat on top or hooked on a corner, and you can switch there." : "Sets Z zero with the touch plate lying on the stock. Shows the moves and asks before it starts."}>
              Probe Z
            </button>
          )}
          {prefs.bitSetter && (
            <>
              <button className="btn sm" disabled={!probeReady} onClick={() => measureBit(prefs, { mode: "reference" })} title="BitSetter: measures the bit that's in the spindle now and remembers its length. Z zero stays where it is. Use it once after setting Z zero.">
                Measure bit
              </button>
              <button className="btn sm" disabled={!probeReady} onClick={() => measureBit(prefs, { mode: "shift" })} title="Swap bits: the spindle comes to the front and waits while you change the bit, then RouterCraft measures the new one and moves Z zero by the difference in length, so it cuts at the same depth.">
                Change bit
              </button>
            </>
          )}
        </div>
      )}
      {macros.length === 0 ? (
        <div className="hint">No macros yet. Add one, or import a gSender / UGS export.</div>
      ) : (
        <div className="macros" ref={grid} hidden={!manage && shown.length === 0}>
          {shown.map((mac, i) => {
            const warn = gsenderOnly(mac.gcode);
            return (
              <div className={`macro ${manage ? "managing" : ""}`} key={mac.name + i}>
                <button
                  className="btn sm"
                  disabled={!manage && !ready}
                  title={`${mac.name}\n${mac.description ? mac.description + "\n" : ""}${warn ? "Uses gSender-only syntax (% lines or [expressions]) that GRBL can't run.\n" : ""}\n${mac.gcode}`}
                  onClick={() => (manage ? setEdit({ index: i, macro: mac }) : run(mac))}
                >
                  <span className={`ell${mac.name.length > (manage ? 9 : 13) ? " long" : ""}`}>{mac.name}</span>
                  {warn && <span className="macro-warn" role="img" aria-label="gSender-only syntax"><WarnIcon /></span>}
                  {manage && <span className="edit-ico"><Icon name="edit" size={13} /></span>}
                </button>
              </div>
            );
          })}
          {more.length > 0 && shown.length > 0 && (
            <div className="macro">
              <Menu className="btn sm macro-more" up label={<><span className="ell">More</span><span className="count">{more.length}</span><span className="caret">▼</span></>} title={`${more.length} more macros`}>
                {(close) => <>{moreItems(close)}</>}
              </Menu>
            </div>
          )}
        </div>
      )}
      {probeOpts && <ProbeOptions m={m} tools={tools} prefs={prefs} setPrefs={setPrefs} units={units} onClose={() => setProbeOpts(false)} />}
      {edit && (
        <MacroDialog
          initial={edit.macro}
          isNew={edit.index < 0}
          names={macros.filter((_, i) => i !== edit.index).map((x) => x.name)}
          onClose={() => setEdit(null)}
          onDelete={async () => {
            if (await save(macros.filter((_, i) => i !== edit.index))) setEdit(null);
          }}
          inMenu={edit.index < 0 ? false : prefs.menuMacros.includes(edit.macro.name)}
          onSave={async (mac, inMenu) => {
            const next = edit.index < 0 ? [...macros, mac] : macros.map((x, i) => (i === edit.index ? mac : x));
            if (!(await save(next))) return;
            // Keep the right-click list in step with the tick box and with a rename.
            setPrefs((p) => {
              const rest = p.menuMacros.filter((n) => n !== edit.macro.name && n !== mac.name);
              return { menuMacros: inMenu ? [...rest, mac.name] : rest };
            });
            setEdit(null);
          }}
        />
      )}
    </section>
  );
}

function MacroDialog(p: { initial: Macro; isNew: boolean; names: string[]; inMenu: boolean; onClose: () => void; onSave: (m: Macro, inMenu: boolean) => void; onDelete: () => void }) {
  const [name, setName] = useState(p.initial.name);
  const [gcode, setGcode] = useState(p.initial.gcode);
  const [desc, setDesc] = useState(p.initial.description ?? "");
  const [inMenu, setInMenu] = useState(p.inMenu);
  const dup = p.names.includes(name.trim());
  const valid = name.trim() && gcode.trim() && !dup;
  return (
    <Dialog
      title={p.isNew ? "New macro" : `Edit macro`}
      onClose={p.onClose}
      footer={
        <>
          {!p.isNew && (
            <button
              className="btn danger"
              style={{ marginRight: "auto" }}
              onClick={async () => (await confirmDialog({ title: `Delete "${p.initial.name}"?`, confirmLabel: "Delete", tone: "danger" })) && p.onDelete()}
            >
              Delete
            </button>
          )}
          <button className="btn ghost" onClick={p.onClose}>Cancel</button>
          <button className="btn primary" disabled={!valid} onClick={() => p.onSave({ name: name.trim(), gcode, description: desc.trim() || undefined }, inMenu)}>Save</button>
        </>
      }
    >
      <label className="field">
        Name
        <input className="input" value={name} onChange={(e) => setName(e.target.value)} autoFocus />
        {dup && <span className="bad">A macro with that name already exists.</span>}
      </label>
      <label className="field">
        Description
        <input className="input" value={desc} onChange={(e) => setDesc(e.target.value)} placeholder="optional" />
      </label>
      <label className="field">
        G-code (one command per line)
        <textarea className="input mono code" rows={9} value={gcode} onChange={(e) => setGcode(e.target.value)} spellCheck={false} />
      </label>
      <label className="switch">
        <input type="checkbox" checked={inMenu} onChange={(e) => setInMenu(e.target.checked)} />
        Also show in the 3D view's right-click menu
      </label>
      {gsenderOnly(gcode) && (
        <div className="warning">This uses gSender-only syntax (<code>%</code> lines or <code>[expressions]</code>). GRBL can't run those lines.</div>
      )}
    </Dialog>
  );
}
