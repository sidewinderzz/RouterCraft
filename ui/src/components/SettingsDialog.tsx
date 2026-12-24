import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, callDesktop, isTauri, localFiles, type UpdateState } from "../api/backend";
import type { FwBackup, Vec3 } from "../api/types";
import { store, type MachineHandle } from "../api/useMachine";
import { fmtCoord, fromMm, roundFor, toMm, type Units } from "../format";
import { GRBL_SETTINGS, settingOrder } from "../grbl";
import type { Prefs, SetPrefs } from "../prefs";
import { offerButton } from "../update";
import { MachineQuestions, TravelSettings } from "./MachineSetup";
import { confirmDialog, Dialog, Info, NumInput } from "./ui";

type Tab = "app" | "machine" | "firmware" | "offsets";

export function SettingsDialog({ m, prefs, setPrefs, onOffer, onClose }: { m: MachineHandle; prefs: Prefs; setPrefs: SetPrefs; onOffer: () => void; onClose: () => void }) {
  const [tab, setTab] = useState<Tab>("app");
  return (
    <Dialog title="Settings" onClose={onClose} wide className="settings" footer={<button className="btn primary" onClick={onClose}>Done</button>}>
      <div className="tabs" role="tablist">
        {([
          ["app", "App"],
          ["machine", "Machine"],
          ["firmware", "Firmware ($$)"],
          ["offsets", "Offsets ($#)"],
        ] as [Tab, string][]).map(([k, l]) => (
          <button key={k} role="tab" aria-selected={tab === k} className={tab === k ? "on" : ""} onClick={() => setTab(k)}>{l}</button>
        ))}
      </div>
      <div className="tab-body">
        {tab === "app" && <AppTab m={m} prefs={prefs} setPrefs={setPrefs} onOffer={onOffer} />}
        {tab === "machine" && (
          <div className="settings-grid">
            <MachineQuestions m={m} prefs={prefs} setPrefs={setPrefs} />
            <TravelSettings m={m} prefs={prefs} setPrefs={setPrefs} />
          </div>
        )}
        {tab === "firmware" && <FirmwareTab m={m} />}
        {tab === "offsets" && <OffsetsTab m={m} units={prefs.units} />}
      </div>
    </Dialog>
  );
}

// ---------------------------------------------------------------- App

const parseList = (s: string) =>
  s.split(/[,\s]+/).map(Number).filter((n) => Number.isFinite(n) && n > 0).sort((a, b) => a - b);

function ListInput({ value, onChange }: { value: number[]; onChange: (v: number[]) => void }) {
  const [t, setT] = useState(value.join(", "));
  return (
    <input
      className="input mono"
      value={t}
      onChange={(e) => setT(e.target.value)}
      onBlur={() => {
        const l = parseList(t);
        if (l.length) onChange(l.slice(0, 6));
        setT((l.length ? l.slice(0, 6) : value).join(", "));
      }}
    />
  );
}

function AppTab({ m, prefs, setPrefs, onOffer }: { m: MachineHandle; prefs: Prefs; setPrefs: SetPrefs; onOffer: () => void }) {
  const u = prefs.units;
  const [folder, setFolder] = useState(prefs.c2dFolder);
  const len = (mm: number) => roundFor(fromMm(mm, u), u);
  const presets = prefs.jogPresets[u];
  const setPreset = (k: "xy" | "z" | "feeds", v: number[]) =>
    setPrefs((p) => ({ jogPresets: { ...p.jogPresets, [u]: { ...p.jogPresets[u], [k]: v } } }));

  const browse = async () => {
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const r = await open({ directory: true, multiple: false, title: "Folder Carbide Create saves to" });
      if (typeof r === "string") setFolder(r);
    } catch (e) {
      m.toast("error", String(e));
    }
  };
  const watch = async (f: string | null) => {
    const ok = await m.act("Watch folder", () => api.c2dWatch(f).then(() => true));
    if (ok) {
      setPrefs({ c2dFolder: f ?? "" });
      m.toast("info", f ? `Watching ${f} for Carbide Create files` : "Stopped watching for Carbide Create files");
    }
  };

  return (
    <div className="settings-grid">
      {isTauri && <BuildSection m={m} prefs={prefs} setPrefs={setPrefs} onOffer={onOffer} />}
      <section>
        <h3>Safety</h3>
        <label className="switch block">
          <input type="checkbox" checked={prefs.guard} onChange={(e) => setPrefs({ guard: e.target.checked })} />
          <span title="Checks jobs, macros, MDI and plug-ins before sending">Travel guard: keep moves inside machine travel</span>
        </label>
        <label className="switch block">
          <input type="checkbox" checked={prefs.guardRequireHome} disabled={!prefs.guard} onChange={(e) => setPrefs({ guardRequireHome: e.target.checked })} />
          <span>Require homing before moves (jogs still work)</span>
        </label>
        <label className="switch block">
          <input type="checkbox" checked={prefs.jogFloor} onChange={(e) => setPrefs({ jogFloor: e.target.checked })} />
          <span title="Stock comes from Stock setup, or the open job's area">Stop Z jogs at the stock top (asks to go lower)</span>
        </label>
        <label className="switch block">
          <input type="checkbox" checked={prefs.autoReconnect} onChange={(e) => setPrefs({ autoReconnect: e.target.checked })} />
          <span title="Nothing moves: the machine comes back locked and asks to be homed">Reconnect by itself if the USB drops</span>
        </label>
        <label className="field" style={{ maxWidth: 320 }}>
          Min time between jog taps (ms)
          <NumInput value={prefs.jogTapMs} min={0} onChange={(v) => v >= 0 && setPrefs({ jogTapMs: Math.round(v) })} />
        </label>
      </section>

      <section>
        <h3>Connection</h3>
        <label className="field">
          Baud rate
          <select className="select" value={prefs.baud} onChange={(e) => setPrefs({ baud: Number(e.target.value) })}>
            {[115200, 250000, 57600, 38400, 19200, 9600].map((b) => (
              <option key={b} value={b}>{b}</option>
            ))}
          </select>
        </label>
        <div className="hint">Nearly every GRBL board uses 115200. A change takes effect the next time you connect.</div>
      </section>
      <section>
        <h3>Display</h3>
        <div className="grid2">
          <label className="field">
            Units
            <select className="select" value={u} onChange={(e) => setPrefs({ units: e.target.value as Units })}>
              <option value="mm">Millimeters</option>
              <option value="in">Inches</option>
            </select>
          </label>
          <label className="field">
            Rapid rate for estimates ({u}/min)
            <NumInput value={Math.round(fromMm(prefs.rapidRate, u))} min={1} onChange={(v) => v > 0 && setPrefs({ rapidRate: toMm(v, u) })} />
          </label>
        </div>
      </section>

      <section>
        <h3>Toolpaths</h3>
        <label className="switch block">
          <input type="checkbox" checked={prefs.finishOnce} onChange={(e) => setPrefs({ finishOnce: e.target.checked })} />
          <span>
            Finish pass once at full depth{" "}
            <Info>The light clean-up pass along a wall is cut once, after the roughing has gone all the way down. Off: it is cut again at every depth step. A cut deeper than the bit's cutting length (Tool library) is split into steps either way.</Info>
          </span>
        </label>
      </section>

      <section>
        <h3>Jog presets ({u})</h3>
        <div className="grid3">
          <label className="field">XY steps <ListInput key={u + "xy"} value={presets.xy} onChange={(v) => setPreset("xy", v)} /></label>
          <label className="field">Z steps <ListInput key={u + "z"} value={presets.z} onChange={(v) => setPreset("z", v)} /></label>
          <label className="field">Feeds ({u}/min) <ListInput key={u + "f"} value={presets.feeds} onChange={(v) => setPreset("feeds", v)} /></label>
        </div>
      </section>

      <section>
        <h3>Bit and screw defaults</h3>
        <div className="grid3">
          <label className="field">Bit diameter ({u}) <NumInput value={len(prefs.bitDiaMm)} min={0} onChange={(v) => v > 0 && setPrefs({ bitDiaMm: toMm(v, u) })} /></label>
          <label className="field">Screw head dia ({u}) <NumInput value={len(prefs.headDiaMm)} min={0} onChange={(v) => v > 0 && setPrefs({ headDiaMm: toMm(v, u) })} /></label>
          <label className="field">
            Bit type (stock sim)
            <select className="select" value={prefs.bitType} onChange={(e) => setPrefs({ bitType: e.target.value as Prefs["bitType"] })}>
              <option value="flat">Flat end mill</option>
              <option value="ball">Ball nose</option>
              <option value="v">V-bit 90°</option>
            </select>
          </label>
        </div>
      </section>

      <section className="wide">
        <h3>Carbide Create</h3>
        <p className="hint" style={{ margin: "0 0 8px" }}>
          RouterCraft reads .c2d designs itself and makes the toolpaths (contour, cutout, pocket, V-carve, drill) on this PC.
          No Carbide account or internet needed. Point it at the folder Carbide Create saves to and every saved .c2d is
          loaded as a job automatically.
        </p>
        <div className="row tight">
          <input className="input mono grow" placeholder={localFiles ? "C:\\Users\\you\\Documents\\Carbide Create" : "Folder path on the PC running RouterCraft"} value={folder} onChange={(e) => setFolder(e.target.value)} />
          {localFiles && <button className="btn sm" onClick={browse}>Browse…</button>}
          <button className="btn sm primary" disabled={!folder.trim()} onClick={() => watch(folder.trim())}>Watch</button>
          {prefs.c2dFolder && <button className="btn sm ghost" onClick={() => watch(null)}>Stop</button>}
        </div>
        {prefs.c2dFolder && <div className="hint" style={{ marginTop: 6 }}>Watching <span className="mono">{prefs.c2dFolder}</span></div>}
      </section>
    </div>
  );
}

// ---------------------------------------------------------------- Firmware

type BuildInfo = { commit: string; date: string; subject: string; version: string; branch?: string };

/** Which version is running, what the updater is doing, and a button to look for a newer one now, or
 *  to open the window about it (`onOffer`). */
function BuildSection({ m, prefs, setPrefs, onOffer }: { m: MachineHandle; prefs: Prefs; setPrefs: SetPrefs; onOffer: () => void }) {
  const [info, setInfo] = useState<BuildInfo | null>(null);
  const [up, setUp] = useState<UpdateState | null>(null);
  const [askedMs, setAskedMs] = useState(0);
  useEffect(() => {
    let alive = true;
    callDesktop<BuildInfo>("build_info").then((i) => alive && setInfo(i), () => {});
    const ask = () => callDesktop<UpdateState>("update_poll").then((u) => alive && setUp(u), () => {});
    ask();
    const t = window.setInterval(ask, 1000);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, []);

  // Still waiting for the answer to a click on "Check for update".
  const checking = askedMs > 0 && (up?.checkedMs ?? 0) < askedMs - 500 && up?.state !== "building";
  const check = async () => {
    try {
      const { askedMs } = await callDesktop<{ askedMs: number }>("update_check");
      setAskedMs(askedMs);
    } catch (e) {
      setAskedMs(0);
    }
  };

  const when = info?.date ? new Date(info.date) : null;
  const ready = up?.state === "ready";
  const offer = offerButton(up);
  const blocked = !!up?.restarts && (up.busy || m.jobActive);
  const note =
    checking ? "Looking for a newer version…"
    : up?.state === "building" ? `${up.message || "Building the new version"}. You can keep working; it runs in the background.`
    : up?.message || "";
  const checked = up?.checkedMs ? new Date(up.checkedMs).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" }) : "";
  return (
    <section>
      <h3>Version</h3>
      <div className="row tight wrap">
        <span className="grow" title={info?.subject || undefined}>
          <span className="mono">{[info?.version && `v${info.version}`, info?.commit].filter(Boolean).join(" · ") || "unknown"}</span>
          {when && !Number.isNaN(when.getTime()) && <> · {when.toLocaleString([], { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" })}</>}
        </span>
        {ready ? (
          <button className="btn sm primary" disabled={blocked} title={blocked ? "Finish the job first" : up?.restarts ? "RouterCraft closes and opens again" : undefined} onClick={() => m.act("Update", () => callDesktop("update_go"))}>
            {up?.action}
          </button>
        ) : offer ? (
          <button className="btn sm primary" onClick={onOffer}>{offer}</button>
        ) : (
          <button className="btn sm" disabled={checking || up?.state === "building" || up?.state === "off"} onClick={check}>
            {checking ? "Checking…" : "Check for update"}
          </button>
        )}
      </div>
      {info?.subject && <div className="hint" style={{ marginTop: 6 }}>{info.subject}</div>}
      {note && (
        <div className="hint" style={{ marginTop: 6 }}>
          {(ready || offer) && up?.commit ? <>New version <span className="mono">{up.commit}</span>{up.subject ? `: ${up.subject}` : ""}. </> : null}
          {note}
          {checked && !checking && up?.state !== "building" ? ` (checked ${checked})` : ""}
        </div>
      )}
      {up?.about && <div className="hint" style={{ marginTop: 6 }}>{up.about}</div>}
      {up?.daily !== undefined && (
        <label className="switch block" style={{ marginTop: 8 }}>
          <input type="checkbox" checked={prefs.updateCheck} onChange={(e) => setPrefs({ updateCheck: e.target.checked })} />
          <span title="Asks github.com which version is the newest. Nothing about you, your machine or your jobs is sent.">Look for a new version once a day</span>
        </label>
      )}
      <div className="row tight" style={{ marginTop: 8 }}>
        <span className="hint grow">Settings, saved jobs, logs and plug-ins are in RouterCraft's own folder.</span>
        <button className="btn sm" onClick={() => m.act("Open folder", () => callDesktop("open_data_folder"))}>Open folder</button>
      </div>
    </section>
  );
}

function FirmwareTab({ m }: { m: MachineHandle }) {
  const [edits, setEdits] = useState<Record<string, string>>({});
  const keys = useMemo(() => {
    const k = new Set([...Object.keys(GRBL_SETTINGS), ...Object.keys(m.settings)]);
    return [...k].filter((x) => m.settings[x] !== undefined || !Object.keys(m.settings).length).sort((a, b) => settingOrder(a) - settingOrder(b));
  }, [m.settings]);
  const have = Object.keys(m.settings).length > 0;
  const changed = Object.entries(edits).filter(([k, v]) => v.trim() !== "" && v !== m.settings[k]);
  const writable = m.idle && !m.jobActive;

  const saveAll = async () => {
    const ok = await confirmDialog({
      title: `Write ${changed.length} firmware setting${changed.length === 1 ? "" : "s"}?`,
      caution: <>Wrong values can make the machine move the wrong distance, crash into its ends, or stop homing. Note the old values first.</>,
      body: (
        <table className="mini-table mono">
          <tbody>
            {changed.map(([k, v]) => (
              <tr key={k}><td>{k}</td><td>{m.settings[k]}</td><td>→</td><td><b>{v}</b></td></tr>
            ))}
          </tbody>
        </table>
      ),
      confirmLabel: "Write to GRBL",
      tone: "danger",
    });
    if (!ok) return;
    // One at a time, and no further than the first the controller refuses: the rest stays marked.
    const sent: [string, string][] = [];
    for (const [k, v] of changed) {
      if ((await m.act(`Set ${k}`, () => api.setSetting(k, v.trim()))) === undefined) break;
      setEdits(({ [k]: _, ...rest }) => rest);
      sent.push([k, v]);
    }
    await readBack(m, sent);
  };

  return (
    <>
      <div className="row">
        <div className="caution grow small">
          These are stored in the controller, not in RouterCraft. The maker of the machine set them up for it: press Back up first, and change one only if
          you know what it does.
        </div>
      </div>
      <BackupRow m={m} />
      <div className="row">
        <button className="btn sm" disabled={!m.connected || m.jobActive} onClick={() => m.act("Refresh settings", () => api.refresh("settings"))}>Read from machine ($$)</button>
        <span className="grow" />
        {changed.length > 0 && <button className="btn sm ghost" onClick={() => setEdits({})}>Discard</button>}
        <button className="btn sm primary" disabled={!changed.length || !writable} onClick={saveAll}>
          Save {changed.length || ""} change{changed.length === 1 ? "" : "s"}
        </button>
      </div>
      {!have && <div className="hint">{m.connected ? "No settings read yet. Press Read from machine." : "Connect to read the firmware settings."}</div>}
      <div className="table-wrap">
        <table className="settings-table">
          <thead>
            <tr><th>Key</th><th>Setting</th><th>Value</th><th>Unit</th></tr>
          </thead>
          <tbody>
            {keys.map((k) => {
              const info = GRBL_SETTINGS[k];
              const cur = m.settings[k];
              const v = edits[k] ?? cur ?? "";
              const dirty = edits[k] !== undefined && edits[k] !== cur;
              return (
                <tr key={k} className={dirty ? "dirty" : ""}>
                  <td className="mono key">{k}</td>
                  <td>
                    <div className="sname">{info?.name ?? "Unknown setting"}</div>
                    {info && <div className="sdesc">{info.desc}</div>}
                  </td>
                  <td>
                    <input className="input mono sval" value={v} disabled={!have} onChange={(e) => setEdits({ ...edits, [k]: e.target.value })} aria-label={`${k} value`} />
                  </td>
                  <td className="unit">{info?.unit ?? ""}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </>
  );
}

/** The controller answers a setting it doesn't like with an error and keeps the old value: read
 *  them all back and name those. True when it took every one. */
async function readBack(m: MachineHandle, wrote: [string, string][]): Promise<boolean> {
  if ((await m.act("Refresh settings", () => api.refresh("settings"))) === undefined) return false;
  const other = () => wrote.filter(([k, v]) => !(Math.abs(Number(store.get().settings[k]) - Number(v)) < 0.001));
  for (let i = 0; i < 20 && other().length; i++) await new Promise((r) => window.setTimeout(r, 150));
  const kept = other().map(([k]) => `${k} (still ${store.get().settings[k]})`);
  if (kept.length) m.toast("error", `The controller didn't take ${kept.join(", ")}.`);
  return !kept.length;
}

// ---------------------------------------------------------------- Backup / restore

const WCS = ["G54", "G55", "G56", "G57", "G58", "G59"] as const;

/** Every number in it goes into the controller, so a damaged file must not get that far. */
function isBackup(b: unknown): b is FwBackup {
  const f = b as Partial<FwBackup> | null;
  const offsets = f?.offsets ?? {};
  return (
    f?.kind === "gantry-firmware-backup" && typeof f.settings === "object" && f.settings !== null &&
    Object.entries(f.settings).every(([k, v]) => /^\$\d+$/.test(k) && typeof v === "string" && v.trim() !== "" && Number.isFinite(Number(v))) &&
    WCS.every((k) => offsets[k] === undefined || offsets[k] === null || (Array.isArray(offsets[k]) && offsets[k].length === 3 && offsets[k].every((v) => Number.isFinite(v))))
  );
}

function BackupRow({ m }: { m: MachineHandle }) {
  const [names, setNames] = useState<string[]>([]);
  const [pick, setPick] = useState("");
  const file = useRef<HTMLInputElement>(null);
  const reload = useCallback(async () => {
    const r = await m.act("List backups", api.fwBackups);
    if (r) {
      setNames(r.names);
      setPick((p) => (p && r.names.includes(p) ? p : r.names[0] ?? ""));
    }
  }, [m]);
  useEffect(() => {
    reload();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const writable = m.idle && !m.jobActive;

  const backup = async () => {
    if (!Object.keys(m.offsets).length) await m.act("Read offsets", () => api.refresh("offsets"));
    const r = await m.act("Back up", api.fwBackup);
    if (r) {
      m.toast("info", `Saved ${r.name}`);
      download(r.name, JSON.stringify(r.backup, null, 2));
      reload();
    }
  };

  const restore = async (b: FwBackup, label: string) => {
    if (!isBackup(b)) {
      m.toast("error", `${label} isn't a RouterCraft firmware backup, or it is damaged. Nothing was changed.`);
      return;
    }
    const offsets = b.offsets ?? {};
    const setChanges = Object.entries(b.settings).filter(([k, v]) => m.settings[k] !== undefined && m.settings[k] !== v);
    const offChanges = WCS.filter((k) => {
      const a = offsets[k];
      const c = m.offsets[k];
      return a && (!c || a.some((v, i) => Math.abs(v - c[i]) > 0.0005));
    });
    if (!setChanges.length && !offChanges.length) {
      m.toast("info", `The machine already matches ${label}.`);
      return;
    }
    const ok = await confirmDialog({
      title: `Restore ${label}?`,
      caution: <>Settings change how far the motors move and where the ends of travel are. Only restore a backup from this machine.</>,
      body: (
        <div>
          <div className="small">Saved {b.saved}{b.firmware ? ` · ${b.firmware}` : ""}. Only the differences are written:</div>
          <table className="mini-table mono">
            <tbody>
              {setChanges.map(([k, v]) => (
                <tr key={k}><td>{k}</td><td>{m.settings[k]}</td><td>→</td><td><b>{v}</b></td></tr>
              ))}
              {offChanges.map((k) => (
                <tr key={k}><td>{k}</td><td>{m.offsets[k]?.map((v) => v.toFixed(3)).join(", ") ?? "—"}</td><td>→</td><td><b>{offsets[k]!.map((v) => v.toFixed(3)).join(", ")}</b></td></tr>
              ))}
            </tbody>
          </table>
          <div className="hint">G28/G30 stored positions can't be written directly; they are shown in the backup file only.</div>
        </div>
      ),
      confirmLabel: `Write ${setChanges.length + offChanges.length} change${setChanges.length + offChanges.length === 1 ? "" : "s"}`,
      tone: "danger",
    });
    if (!ok) return;
    const writes: [string, () => Promise<unknown>][] = [
      ...setChanges.map(([k, v]): [string, () => Promise<unknown>] => [k, () => api.setSetting(k, v)]),
      ...offChanges.map((k): [string, () => Promise<unknown>] => {
        const [x, y, z] = offsets[k]!;
        return [k, () => api.sendLine(`G21G10L2P${WCS.indexOf(k) + 1}X${x.toFixed(4)}Y${y.toFixed(4)}Z${z.toFixed(4)}`)];
      }),
    ];
    let n = 0;
    for (const [k, write] of writes) {
      if ((await m.act(`Set ${k}`, write)) === undefined) break;
      n++;
    }
    if (n < writes.length) m.toast("error", `Stopped at ${writes[n][0]}: ${n} of ${writes.length} changes were written. Restore again to write the rest.`);
    const took = await readBack(m, setChanges.slice(0, n));
    m.act("Refresh offsets", () => api.refresh("offsets"));
    if (took && n === writes.length) m.toast("info", `Restored ${label}`);
  };

  const restorePicked = async () => {
    const b = await m.act("Read backup", () => api.fwBackupGet(pick));
    if (b) restore(b, pick);
  };
  const restoreFile = async (f: File) => {
    try {
      restore(JSON.parse(await f.text()), f.name);
    } catch {
      m.toast("error", `${f.name} isn't valid JSON.`);
    }
  };

  return (
    <div className="row">
      <button className="btn sm" disabled={!m.connected || !Object.keys(m.settings).length} onClick={backup} title="Saves all $ settings and the G54-G59 / G28 / G30 offsets to a file">Back up</button>
      <select className="select" value={pick} onChange={(e) => setPick(e.target.value)} disabled={!names.length} aria-label="Backups">
        {!names.length && <option value="">No backups yet</option>}
        {names.map((n) => <option key={n} value={n}>{n.replace("firmware-", "").replace(".json", "")}</option>)}
      </select>
      <button className="btn sm" disabled={!pick || !writable} onClick={restorePicked}>Restore…</button>
      <button className="btn sm ghost" disabled={!writable} onClick={() => file.current?.click()}>From file…</button>
      <input ref={file} type="file" accept=".json,application/json" hidden onChange={(e) => { const f = e.target.files?.[0]; if (f) restoreFile(f); e.target.value = ""; }} />
    </div>
  );
}

function download(name: string, text: string) {
  try {
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([text], { type: "application/json" }));
    a.download = name;
    a.click();
    window.setTimeout(() => URL.revokeObjectURL(a.href), 2000);
  } catch {
    /* the copy in the data folder is the real backup */
  }
}

// ---------------------------------------------------------------- Offsets

function OffsetsTab({ m, units }: { m: MachineHandle; units: Units }) {
  const o = m.offsets;
  const rows: [string, Vec3 | undefined][] = (["G54", "G55", "G56", "G57", "G58", "G59", "G28", "G30", "G92"] as const).map((k) => [k, o[k]]);
  const active = m.modal?.wcs;
  return (
    <>
      <div className="row">
        <span className="hint grow">Work offsets are machine coordinates of each work zero ({units}). G28/G30 are stored positions.</span>
        <button className="btn sm" disabled={!m.connected || m.jobActive} onClick={() => m.act("Refresh offsets", () => api.refresh("offsets"))}>Read from machine ($#)</button>
      </div>
      <div className="table-wrap">
        <table className="settings-table offsets">
          <thead>
            <tr><th></th><th>X</th><th>Y</th><th>Z</th></tr>
          </thead>
          <tbody>
            {rows.map(([k, v]) => (
              <tr key={k} className={k === active ? "active-row" : ""}>
                <td className="mono key">{k}{k === active && <span className="badge">active</span>}</td>
                {[0, 1, 2].map((i) => (
                  <td className="mono num" key={i}>{v ? fmtCoord(v[i], units) : "—"}</td>
                ))}
              </tr>
            ))}
            <tr>
              <td className="mono key">TLO</td>
              <td className="mono num" colSpan={3}>{o.TLO !== undefined ? fmtCoord(o.TLO, units) : "—"}</td>
            </tr>
            <tr>
              <td className="mono key">PRB{o.prb_ok === false && <span className="badge warn">fail</span>}</td>
              {[0, 1, 2].map((i) => (
                <td className="mono num" key={i}>{o.PRB ? fmtCoord(o.PRB[i], units) : "—"}</td>
              ))}
            </tr>
          </tbody>
        </table>
      </div>
      {m.modal && <div className="hint mono">$G: {m.modal.text}</div>}
    </>
  );
}
