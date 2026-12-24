import { useEffect, useState } from "react";
import { HOME } from "../about";
import { call, openLink } from "../api/backend";
import type { MachineHandle } from "../api/useMachine";
import { Dialog } from "./ui";

const LINKS: [string, string][] = [
  ["Manual", "/blob/main/docs/MANUAL.md"],
  ["Report a problem", "/issues/new/choose"],
  ["Source code", ""],
  ["Credits", "/blob/main/THIRD-PARTY.md"],
];

/** Which version this is, its license, and what a problem report needs. */
export function AboutDialog({ m, onClose }: { m: MachineHandle; onClose: () => void }) {
  const [version, setVersion] = useState("");
  const [said, setSaid] = useState("");
  useEffect(() => {
    call<{ version?: string; commit?: string }>("build_info").then((i) => setVersion([i.version && `v${i.version}`, i.commit].filter(Boolean).join(" · ")), () => {});
  }, []);
  const c = m.connection;
  const details = [`RouterCraft ${version || "(version unknown)"}`, c.state === "connected" ? `Controller: ${c.firmware || "unknown"} on ${c.port}` : "Controller: not connected", `Window: ${navigator.userAgent}`].join("\n");
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(details);
      setSaid("Copied.");
    } catch {
      setSaid("Couldn't reach the clipboard. Mark the text above and copy it.");
    }
  };
  return (
    <Dialog
      title="About RouterCraft"
      onClose={onClose}
      footer={
        <>
          <span className="hint grow" role="status">{said}</span>
          <button className="btn primary" onClick={onClose}>Done</button>
        </>
      }
    >
      <p>CNC control and CAM for GRBL routers. <span className="mono">{version}</span></p>
      <p>
        Free software under the GNU General Public License, version 3 or any later version. It comes with no warranty: you run the machine, so check
        every job before you cut, and keep a real stop button in reach.
      </p>
      {HOME && (
        <div className="row wrap">
          {LINKS.map(([name, path]) => (
            <button key={name} className="btn sm" onClick={() => openLink(HOME + path).catch((e) => setSaid(String(e?.message ?? e)))}>{name}</button>
          ))}
        </div>
      )}
      <div className="row">
        <span className="hint grow">For a problem report</span>
        <button className="btn sm" onClick={copy}>Copy</button>
      </div>
      <pre className="mono about-details">{details}</pre>
    </Dialog>
  );
}
