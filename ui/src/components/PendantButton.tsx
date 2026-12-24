// Phone pendant in the top bar: one click to its switch, QR code and pairing code.
// (It used to be a row near the bottom of the Tools tab, below the fold on a laptop.)
import { useEffect, useState } from "react";
import { call, errText } from "../api/backend";
import { Info, Menu } from "./ui";

type PendantStatus = { on: boolean; port: number | null; url: string | null; code: string | null; paired: number; qr?: string | null };

const PhoneIcon = () => (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
    <rect x="7" y="2.5" width="10" height="19" rx="2.2" />
    <path d="M10.5 18.5h3" />
  </svg>
);

export function PendantButton() {
  const [st, setSt] = useState<PendantStatus | null>(null);
  // Whether it is on, for the icon. It comes back on at start when it was on at the last close.
  useEffect(() => {
    call<PendantStatus>("pendant_status").then(setSt, () => {});
  }, []);
  const on = !!st?.on;
  return (
    <Menu
      className={`btn icon ghost pendant-btn${on ? " on" : ""}`}
      align="right"
      title={on ? `Phone pendant: on${st?.paired ? `, ${st.paired} paired` : ""}` : "Phone pendant"}
      aria-label="Phone pendant"
      label={
        <>
          <PhoneIcon />
          {on && <span className="pendant-dot" aria-hidden />}
        </>
      }
    >
      {() => <PendantPop st={st} setSt={setSt} />}
    </Menu>
  );
}

function PendantPop({ st, setSt }: { st: PendantStatus | null; setSt: (s: PendantStatus) => void }) {
  const [msg, setMsg] = useState("");
  const get = (cmd: string, args: Record<string, unknown> = {}) =>
    call<PendantStatus>(cmd, args).then(
      (s) => { setSt(s); setMsg(""); },
      (e) => setMsg(errText(e)),
    );
  useEffect(() => {
    void get("pendant_status");
    // A phone that pairs changes the code and the count: keep them fresh while this is open.
    const t = window.setInterval(() => void call<PendantStatus>("pendant_status").then(setSt, () => {}), 1500);
    return () => window.clearInterval(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const on = !!st?.on;
  return (
    <div className="pendant-pop">
      <div className="row tight">
        <label className="switch grow">
          <input type="checkbox" checked={on} onChange={(e) => get("pendant_enable", { on: e.target.checked })} />
          <b>Phone pendant</b>
        </label>
        <Info>
          Jog, go to, zero, probe and run macros from your phone, over your own Wi-Fi only. A phone has to be paired first. It can pause and stop a job but can't start one.
          It stays on until you switch it off here, also after RouterCraft restarts. Its Stop needs Wi-Fi, so keep the machine's own switch in reach.
        </Info>
      </div>
      {on && st ? (
        <>
          {st.qr && <img className="pendant-qr" alt="QR code for the phone pendant" width={190} height={190} src={`data:image/svg+xml;utf8,${encodeURIComponent(st.qr)}`} />}
          <div className="pendant-kv">
            <span>Scan, or open</span>
            <b className="mono sel">{st.url?.replace(/^http:\/\//, "")}</b>
            <span>Code</span>
            <b className="mono pendant-code">{st.code}</b>
          </div>
          <div className="row tight">
            <span className="hint grow">{st.paired} phone{st.paired === 1 ? "" : "s"} paired</span>
            <button className="btn xs" disabled={!st.paired} onClick={() => get("pendant_forget")} title="Every phone has to pair again">Forget</button>
            <Info>Phone and PC on the same Wi-Fi. Each code pairs one phone, then a new one shows. Windows may ask once if RouterCraft may use the network: allow private networks.</Info>
          </div>
        </>
      ) : (
        !msg && <button className="btn primary" onClick={() => get("pendant_enable", { on: true })}>Turn on</button>
      )}
      {msg && <div className="hint warn-text">{msg}</div>}
    </div>
  );
}
