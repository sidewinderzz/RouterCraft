// The Notes page: the opened project's notes and its files (see NotesPage below).
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { callDesktop, errText, isTauri } from "../api/backend";
import { store } from "../api/useMachine";
import { camRead, openCam } from "../cam/model";
import { Dialog } from "../components/ui";
import { Markdown, type MdLinks } from "./Markdown";
import { resolveLink, type Project, type RefFile } from "./sort";
import { fileUrl, loadTicks, mimeOf, project, saveTicks, useProject } from "./store";

const b64 = (bytes: Uint8Array) => {
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin);
};
const KIND_LABEL: Record<RefFile["kind"], string> = { pdf: "PDF", image: "Picture", svg: "SVG", dxf: "DXF drawing", step: "STEP model", text: "Text", other: "File" };
const viewable = (f: RefFile) => ["pdf", "image", "svg", "text"].includes(f.kind);
const size = (n: number) => (n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(0)} KB` : `${(n / 1048576).toFixed(1)} MB`);

/** What a browser tab may show. Not SVG: a script inside one would run as part of RouterCraft. */
const TAB_OK = ["pdf", "image", "text"];
/** Opens a file with the program the computer uses for it (PDF reader, image viewer, CAD…). */
async function openWithApp(f: RefFile) {
  try {
    if (isTauri) await callDesktop("project_file_open", { name: f.name, b64: b64(f.bytes) });
    else if (TAB_OK.includes(f.kind)) window.open(fileUrl(f), "_blank", "noopener");
    else await saveCopy(f);
  } catch (e) {
    store.toast("error", `${f.name}: ${errText(e)}`);
  }
}
async function saveCopy(f: RefFile) {
  try {
    if (isTauri) {
      const { save } = await import("@tauri-apps/plugin-dialog");
      const path = await save({ title: `Save ${f.name}`, defaultPath: f.name });
      if (!path) return;
      await callDesktop("project_file_save", { path, b64: b64(f.bytes) });
      store.toast("info", `Saved ${path}`);
    } else {
      const a = document.createElement("a");
      a.href = fileUrl(f);
      a.download = f.name;
      a.click();
    }
  } catch (e) {
    store.toast("error", `${f.name}: ${errText(e)}`);
  }
}
async function openOnCam(f: RefFile) {
  try {
    openCam(await camRead(new File([f.bytes as Uint8Array<ArrayBuffer>], f.name, { type: mimeOf(f.name) })));
    project.toggle(false);
  } catch (e) {
    store.toast("error", `${f.name}: ${errText(e)}`);
  }
}

/** The Notes page: the opened project's notes down the left, the one picked on a sheet beside
 *  them, and its files. A page of its own beside Machine and CAM, so it never covers the bed. */
export function NotesPage() {
  const { project: pr, open, tab, seq } = useProject();
  const [view, setView] = useState<RefFile | null>(null);
  useEffect(() => {
    setView(null);
  }, [seq]);
  const body = useRef<HTMLDivElement>(null);
  useEffect(() => {
    body.current?.scrollTo(0, 0);
  }, [tab, seq]);
  if (!pr || !open) return null;
  const filesTab = pr.notes.length;
  const t = Math.min(tab, filesTab);
  const files = pr.refs.length + pr.cam.length + pr.attachments.length + pr.jobs.length + (pr.stock ? 1 : 0);
  return (
    <div className="notes-page" data-notes-page="">
      <aside className="panel notes-side" aria-label="Project">
        <div className="notes-name" title={pr.name}>{pr.name}</div>
        <nav className="notes-nav" role="tablist" aria-orientation="vertical">
          {pr.notes.map((n, i) => (
            <button key={n.path} role="tab" aria-selected={t === i} className={t === i ? "on" : ""} onClick={() => project.setTab(i)} title={n.path}>{n.title}</button>
          ))}
          <button role="tab" aria-selected={t === filesTab} className={t === filesTab ? "on" : ""} onClick={() => project.setTab(filesTab)}>
            Files <span className="count">{files}</span>
          </button>
        </nav>
        <span className="grow" />
        <button className="btn sm ghost" onClick={() => project.close()} title="Takes the Notes tab away. The G-code it queued stays.">Close project</button>
      </aside>
      <section className="panel notes-sheet" ref={body}>
        <div className="notes-fit">{t < filesTab ? <Note pr={pr} i={t} onView={setView} /> : <Files pr={pr} onView={setView} />}</div>
      </section>
      {view && <Viewer f={view} onClose={() => setView(null)} />}
    </div>
  );
}

function Note({ pr, i, onView }: { pr: Project; i: number; onView: (f: RefFile) => void }) {
  const note = pr.notes[i];
  const [ticks, setTicks] = useState(() => loadTicks(pr.name, note.path));
  useEffect(() => {
    setTicks(loadTicks(pr.name, note.path));
  }, [pr, note.path]);
  const onTick = useCallback(
    (box: number, on: boolean) =>
      setTicks((t) => {
        const n = { ...t, [box]: on };
        saveTicks(pr.name, note.path, n);
        return n;
      }),
    [pr.name, note.path],
  );
  const links: MdLinks = useMemo(
    () => ({
      image: (src) => {
        const r = resolveLink(pr, note.path, src);
        return r?.ref && (r.ref.kind === "image" || r.ref.kind === "svg") ? fileUrl(r.ref) : null;
      },
      follow: (href) => {
        const r = resolveLink(pr, note.path, href);
        if (r?.note) project.setTab(pr.notes.indexOf(r.note));
        else if (r?.ref) (viewable(r.ref) ? onView(r.ref) : r.ref.kind === "dxf" || r.ref.kind === "step" || /\.gcam$/i.test(r.ref.name) ? openOnCam(r.ref) : openWithApp(r.ref));
        else {
          const job = pr.cam.find((c) => c.name.toLowerCase().endsWith(href.toLowerCase().replace(/^\.?\//, "")));
          if (job) openOnCam({ path: job.name, name: job.name.split("/").pop()!, title: "", kind: "other", bytes: job.bytes });
          else store.toast("info", `${href} isn't in the project.`);
        }
      },
    }),
    [pr, note.path, onView],
  );
  const done = Object.values(ticks).filter(Boolean).length;
  return (
    <>
      {Object.keys(ticks).length > 0 && (
        <div className="project-ticks small">
          <span className="grow">{done} ticked</span>
          <button className="btn sm ghost" onClick={() => (saveTicks(pr.name, note.path, {}), setTicks({}))} title="Untick every box in this note">Clear ticks</button>
        </div>
      )}
      <Markdown text={note.text} links={links} ticks={ticks} onTick={onTick} />
    </>
  );
}

function Files({ pr, onView }: { pr: Project; onView: (f: RefFile) => void }) {
  const asRef = (e: { name: string; bytes: Uint8Array }): RefFile => ({ path: e.name, name: e.name.split("/").pop()!, title: e.name.split("/").pop()!, kind: "other", bytes: e.bytes });
  const row = (f: RefFile, what: string, actions: React.ReactNode) => (
    <li key={f.path} className="project-file">
      <div className="grow">
        <div className="name" title={f.path}>{f.title}</div>
        <div className="small muted">{what} · {size(f.bytes.length)}{f.title !== f.name ? ` · ${f.name}` : ""}</div>
      </div>
      <div className="actions">{actions}</div>
    </li>
  );
  const common = (f: RefFile) => (
    <>
      <button className="btn sm ghost" onClick={() => openWithApp(f)} title="Open with the program this computer uses for it">Open with app</button>
      <button className="btn sm ghost" onClick={() => saveCopy(f)} title="Save a copy of this file">Save…</button>
    </>
  );
  return (
    <div className="project-files">
      {pr.warnings.length > 0 && (
        <div className="project-warn small" role="note">{pr.warnings.map((w, i) => <div key={i}>{w}</div>)}</div>
      )}
      {pr.refs.length > 0 && (
        <section>
          <h4>References</h4>
          <ul>
            {pr.refs.map((f) =>
              row(f, KIND_LABEL[f.kind], (
                <>
                  {viewable(f) && <button className="btn sm" onClick={() => onView(f)}>View</button>}
                  {(f.kind === "dxf" || f.kind === "step") && <button className="btn sm" onClick={() => openOnCam(f)} title="Open as a new job on the CAM page">Open on CAM</button>}
                  {common(f)}
                </>
              )),
            )}
          </ul>
        </section>
      )}
      {pr.cam.length > 0 && (
        <section>
          <h4>CAM jobs</h4>
          <ul>{pr.cam.map((e) => row(asRef(e), "RouterCraft CAM job", <><button className="btn sm" onClick={() => openOnCam(asRef(e))}>Open on CAM</button><button className="btn sm ghost" onClick={() => saveCopy(asRef(e))}>Save…</button></>))}</ul>
        </section>
      )}
      {(pr.jobs.length > 0 || pr.stock) && (
        <section>
          <h4>Loaded</h4>
          <ul>
            {pr.jobs.map((e, i) => row(asRef(e), `G-code, #${i + 1} in the queue`, <button className="btn sm ghost" onClick={() => saveCopy(asRef(e))}>Save…</button>))}
            {pr.stock && row(asRef(pr.stock), "Stock size and paint", <button className="btn sm ghost" onClick={() => saveCopy(asRef(pr.stock!))}>Save…</button>)}
          </ul>
        </section>
      )}
      {pr.attachments.length > 0 && (
        <section>
          <h4>Other files</h4>
          <ul>{pr.attachments.map((f) => row(f, KIND_LABEL[f.kind], <>{viewable(f) && <button className="btn sm" onClick={() => onView(f)}>View</button>}{common(f)}</>))}</ul>
        </section>
      )}
      <p className="small muted">Add notes and references to a zip without touching code: see the (i) next to Open file.</p>
    </div>
  );
}

function Viewer({ f, onClose }: { f: RefFile; onClose: () => void }) {
  const url = fileUrl(f);
  return (
    <Dialog title={f.title} onClose={onClose} wide className="project-viewer" footer={<><button className="btn sm ghost" onClick={() => openWithApp(f)}>Open with app</button><button className="btn sm ghost" onClick={() => saveCopy(f)}>Save…</button><span className="grow" /><button className="btn sm" onClick={onClose}>Close</button></>}>
      {f.kind === "pdf" ? (
        <iframe className="project-pdf" src={url} title={f.name} />
      ) : f.kind === "image" || f.kind === "svg" ? (
        <div className="project-img"><img src={url} alt={f.title} /></div>
      ) : (
        <pre className="project-text">{new TextDecoder().decode(f.bytes.subarray(0, 512 * 1024))}</pre>
      )}
    </Dialog>
  );
}
