// The strip under the top bar: the one thing to know or to do right now, most pressing first.
import { useState } from "react";
import { api, remoteHost, setRemoteHost } from "../api/backend";
import type { MachineHandle } from "../api/useMachine";
import type { Units } from "../format";
import type { SetPrefs } from "../prefs";
import { RecoverBanner } from "./RecoverBanner";
import { LoginBanner } from "./RemoteServer";
import { confirmDialog } from "./ui";

/** "X, Y and Z" */
const list = (a: string[]) => (a.length > 1 ? `${a.slice(0, -1).join(", ")} and ${a[a.length - 1]}` : a[0] ?? "");

export function Banners({ m, setPrefs, units }: { m: MachineHandle; setPrefs: SetPrefs; units: Units }) {
  const [hideSoftTip, setHideSoftTip] = useState(false);
  const [hideNoHome, setHideNoHome] = useState(false);
  const sf = m.safety;
  // The job runs in RouterCraft, not in this page: a page that lost its link doesn't stop anything.
  const goesOn = m.jobActive ? " The job goes on without this page." : "";
  const ownSwitch = "To stop the machine now, use its own switch.";

  if (m.link === "login") return <LoginBanner />;
  if (!m.linkUp) {
    const host = remoteHost ?? location.host;
    return (
      <div className={`banner${m.jobActive ? "" : " info"}`} role={m.jobActive ? "alert" : undefined}>
        <strong>{m.link === "closed" ? "Lost the link to RouterCraft" : "Looking for RouterCraft"}</strong>
        <span className="grow">
          Trying {host}…{goesOn} {m.jobActive ? ownSwitch : "Check that the computer it runs on is switched on, and on the same network as this one."}
          {import.meta.env.DEV && !remoteHost && (
            <> Developers: start <span className="mono">gantry-dev-server</span>, or open <a href="?mock">?mock</a> for a pretend machine.</>
          )}
        </span>
        {remoteHost && <button className="btn sm" onClick={() => setRemoteHost(null)}>Use this PC's USB instead</button>}
      </div>
    );
  }
  if (m.link === "late")
    return (
      <div className="banner" role="alert">
        <strong>RouterCraft isn't answering</strong>
        <span className="grow">What you see here may be old, and buttons don't reach the machine.{m.connected ? `${goesOn} ${ownSwitch}` : ""}</span>
      </div>
    );
  if (!m.connected)
    return m.connection.state === "disconnected" && m.connection.error ? (
      <div className="banner">
        <strong>Disconnected</strong>
        <span className="grow">{m.connection.error}</span>
      </div>
    ) : null;

  const state = m.state.split(":")[0];
  if (!m.jobActive && (state === "Hold" || state === "Door")) {
    const open = state === "Door" && m.status?.sub_state !== 0;
    return (
      <div className="banner" role="alert">
        <strong>On hold</strong>
        <span className="grow">
          {state === "Hold"
            ? "Pause button or feed hold. Jogging and moves wait for Resume."
            : open
              ? "The safety door is open. Close it, then press Resume."
              : "The safety door was opened. Press Resume to carry on."}
        </span>
        <button className="btn sm primary" onClick={() => m.act("Resume", api.jobResume)} title="Cycle start (~)">Resume</button>
      </div>
    );
  }
  const homes = sf?.homing_enabled !== false;
  if (state === "Sleep")
    return (
      <div className="banner">
        <strong>The controller is asleep</strong>
        <span className="grow">
          Only a reset wakes it: Machine, Reset the controller. Its motors are off, so {homes ? "home it again" : "check your zero"} afterwards.
        </span>
      </div>
    );
  if (!sf) return null;

  if (state === "Home") return null; // it is doing what these bars ask for
  if (sf.recover && homes) return <RecoverBanner m={m} r={sf.recover} units={units} />;
  if (state === "Alarm")
    return (
      <div className="banner" role="alert">
        <strong>Alarm</strong>
        <span className="grow">
          {m.alarm
            ? `ALARM:${m.alarm.code}. ${m.alarm.text}`
            : homes
              ? "Locked. Home, or unlock if you know the position is right."
              : "Locked. If something hit or stopped the machine, check your zero after you unlock it."}
        </span>
        {homes && <button className="btn sm primary" onClick={() => m.act("Home", api.home)}>Home</button>}
        <button
          className={`btn sm${homes ? "" : " primary"}`}
          onClick={() => m.act("Unlock", api.unlock)}
          title={homes ? "Unlocks without homing. Moves stay blocked until the machine homes." : "$X"}
        >
          Unlock
        </button>
      </div>
    );
  const stale = ["X", "Y", "Z"].filter((_, i) => sf.zero_stale[i]);
  if (stale.length)
    return (
      <div className="banner" role="alert">
        <strong>Set your zero again</strong>
        <span className="grow">
          The controller has restarted. This machine can't home, so your old {list(stale)} zero is no longer where it was. Jog to your zero and set{" "}
          {stale.length > 1 ? "each axis" : "it"} again. Jobs wait for that.
        </span>
      </div>
    );
  if (!homes && !hideNoHome)
    return (
      <div className="banner info">
        <strong>This machine doesn't home</strong>
        <span className="grow" title="Homing is off in the controller ($22=0)">
          RouterCraft can't tell where the ends of travel are, so it won't stop a move that runs into one. If it has home switches, turn homing on in Settings, Firmware ($22).
        </span>
        <button className="btn sm ghost" onClick={() => setHideNoHome(true)}>OK</button>
      </div>
    );
  if (sf.guard && sf.require_home && !sf.homed && sf.homing_enabled)
    return (
      <div className="banner info">
        <strong>Not homed</strong>
        <span className="grow" title="Until it homes the machine doesn't know where it is, so moves, macros and jobs are blocked.">Moves, macros and jobs wait for homing. Jogging works.</span>
        <button className="btn sm primary" onClick={() => m.act("Home", api.home)} disabled={!m.idle}>Home</button>
      </div>
    );
  if (sf.soft_limits === false && sf.homing_enabled && !hideSoftTip)
    return (
      <div className="banner info">
        <strong>Soft limits are off ($20=0)</strong>
        <span className="grow" title="RouterCraft checks every move against the machine's travel. Turning soft limits on adds a second check inside the controller itself.">Turn on for a second travel check in the controller.</span>
        <button className="btn sm primary" disabled={!m.idle} onClick={() => turnOnSoftLimits(m)}>Turn on</button>
        <button className="btn sm ghost" onClick={() => setHideSoftTip(true)}>Not now</button>
      </div>
    );
  if (!sf.guard && homes)
    return (
      <div className="banner">
        <strong>Travel guard is off</strong>
        <span className="grow">Moves aren't checked against travel.</span>
        <button className="btn sm primary" onClick={() => setPrefs({ guard: true })}>Turn on</button>
      </div>
    );
  return null;
}

async function turnOnSoftLimits(m: MachineHandle) {
  const t = m.safety?.travel;
  const ok = await confirmDialog({
    title: "Turn on soft limits?",
    body:
      "This sets $20=1 in the controller. GRBL will then refuse any move past the travel in $130-$132" +
      (t ? ` (X ${t[0]}, Y ${t[1]}, Z ${t[2]} mm)` : "") +
      " and stop with ALARM:2 if a job tries one. Check those numbers match your machine first (Settings, Firmware). You can turn it off again there.",
    confirmLabel: "Turn on",
  });
  if (ok) m.act("Soft limits", () => api.setSetting("$20", "1"));
}
