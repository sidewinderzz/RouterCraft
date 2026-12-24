import { useState } from "react";
import { HOME } from "../about";
import { callDesktop, errText, openLink, type UpdateState } from "../api/backend";
import { Markdown, type MdLinks } from "../project/Markdown";
import { megabytes, percent } from "../update";
import { Dialog } from "./ui";

const LINKS: MdLinks = {
  image: () => null,
  // A file of the project, named from its top folder.
  follow: (href) => void (HOME && openLink(`${HOME}/blob/main/${href}`).catch(() => {})),
};

/** What is new in a newer version, and the ways to get it. */
export function UpdateDialog(p: { update: UpdateState; jobOn: boolean; onUpdate: (u: UpdateState) => void; onClose: () => void }) {
  const { update, onClose } = p;
  const offer = update.offer!;
  const [said, setSaid] = useState("");
  const [going, setGoing] = useState(false);
  const attempt = async (what: () => Promise<unknown>) => {
    setSaid("");
    try {
      await what();
      return true;
    } catch (e) {
      setSaid(errText(e));
      return false;
    }
  };
  const ask = (what: string) => attempt(async () => p.onUpdate(await callDesktop<UpdateState>(`update_${what}`)));
  const away = async (what: "later" | "skip") => (await ask(what)) && onClose();
  const page = () => attempt(() => openLink(offer.page));
  const restart = async () => {
    setGoing(true);
    if (!(await attempt(() => callDesktop("update_go")))) setGoing(false);
  };
  const copy = () => attempt(async () => {
    await navigator.clipboard.writeText(offer.command ?? "");
    setSaid("Copied.");
  });

  const loading = update.state === "loading";
  const ready = update.state === "ready";
  const blocked = update.busy || p.jobOn;
  const problem = !loading && !ready && offer.problem;

  let buttons;
  if (loading) buttons = <button className="btn" onClick={() => ask("cancel")}>Cancel</button>;
  else if (ready)
    buttons = (
      <>
        <button className="btn ghost" onClick={onClose}>Later</button>
        <button className="btn primary" disabled={blocked || going} onClick={restart} autoFocus>{update.action}</button>
      </>
    );
  else if (offer.command) buttons = <button className="btn primary" onClick={onClose}>Done</button>;
  else
    buttons = (
      <>
        <button className="btn ghost" onClick={() => away("skip")}>Skip this version</button>
        <button className="btn ghost" onClick={() => away("later")}>Remind me later</button>
        <span className="grow" />
        <button className={`btn ${offer.size ? "" : "primary"}`} onClick={page}>Download page</button>
        {offer.size > 0 && <button className="btn primary" onClick={() => ask("download")} autoFocus>{problem ? "Try again" : "Update now"}</button>}
      </>
    );

  return (
    <Dialog title={`RouterCraft ${offer.version} is out`} className="update" onClose={onClose} footer={buttons}>
      <p>You have {offer.mine}.</p>
      {offer.notes.trim() && (
        <div className="update-notes">
          <Markdown text={offer.notes} links={LINKS} ticks={{}} onTick={() => {}} />
        </div>
      )}
      {loading && (
        <>
          <div className="progress" role="progressbar" aria-label="Download" aria-valuenow={percent(offer)}><div style={{ width: `${percent(offer)}%` }} /></div>
          <p className="hint">Downloading and checking, {megabytes(offer.came)} of {megabytes(offer.size)} MB. You can close this window and keep working.</p>
        </>
      )}
      {ready && <p>It is downloaded and checked. RouterCraft closes, installs it and opens again.{blocked ? " That has to wait until the machine is done." : ""}</p>}
      {offer.command && !loading && (
        <>
          <p>It is downloaded and checked. Run this in a terminal to install it, then close RouterCraft and open it again.</p>
          <div className="row">
            <pre className="mono about-details grow">{offer.command}</pre>
            <button className="btn sm" onClick={copy}>Copy</button>
          </div>
        </>
      )}
      {problem && <p className="bad" role="alert">{problem} Nothing was installed.</p>}
      {said && <p className={said === "Copied." ? "hint" : "bad"} role="status">{said}</p>}
    </Dialog>
  );
}
