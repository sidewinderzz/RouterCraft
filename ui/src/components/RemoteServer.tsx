// Driving the machine through a RouterCraft server on the network (say, a Raspberry Pi plugged into
// the machine), and logging in to it.
import { useState } from "react";
import { errText, remoteHost, serverAddress, setRemoteHost, transport } from "../api/backend";
import { Dialog } from "./ui";

/** Shown in place of the "waiting for the backend" banner when the server wants a password. */
export function LoginBanner() {
  const [pw, setPw] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const go = async () => {
    if (!pw || !transport.login) return;
    setBusy(true);
    setErr("");
    try {
      await transport.login(pw);
    } catch (e) {
      setErr(errText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="banner info">
      <strong>Log in to {remoteHost ?? location.hostname}</strong>
      <span className="grow">This RouterCraft server has a password. It was shown when the server was set up.</span>
      <form
        style={{ display: "flex", gap: 8, alignItems: "center" }}
        onSubmit={(e) => {
          e.preventDefault();
          go();
        }}
      >
        <input className="input" type="password" autoFocus autoComplete="current-password" placeholder="Password" value={pw} onChange={(e) => setPw(e.target.value)} />
        <button className="btn sm primary" disabled={busy || !pw}>Log in</button>
        {err && <span className="bad">{err}</span>}
      </form>
      {remoteHost && <button className="btn sm" onClick={() => setRemoteHost(null)}>Use this PC instead</button>}
    </div>
  );
}

/** Desktop app: pick a RouterCraft server on the network to drive instead of this PC's USB port. */
export function RemoteDialog({ onClose }: { onClose: () => void }) {
  const [host, setHost] = useState(remoteHost ?? "routercraft.local");
  const ok = host.trim().length > 0;
  return (
    <Dialog
      title="Use a RouterCraft server on the network"
      onClose={onClose}
      footer={
        <>
          {remoteHost && <button className="btn" onClick={() => setRemoteHost(null)}>Use this PC's USB</button>}
          <span className="grow" />
          <button className="btn" onClick={onClose}>Cancel</button>
          <button className="btn primary" disabled={!ok} onClick={() => setRemoteHost(host.trim())}>Connect</button>
        </>
      }
    >
      <p>RouterCraft drives the machine through another computer that is plugged into it, such as a Raspberry Pi running the RouterCraft server. Everything works the same; files you open are sent there.</p>
      <label className="hint">Its address</label>
      <input className="input mono" style={{ width: "100%" }} value={host} onChange={(e) => setHost(e.target.value)} placeholder="routercraft.local" />
      <p className="hint">Connects to <span className="mono">ws://{ok ? serverAddress(host) : "…"}/ws</span>. Close RouterCraft on any other PC first: two screens driving one machine is confusing.</p>
    </Dialog>
  );
}
