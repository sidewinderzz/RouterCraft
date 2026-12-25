import { customChrome, WindowControls } from "./WindowControls";
import { useCallback, useEffect, useState } from "react";
import { api, isMock, isTauri, remoteHost, setRemoteHost, transport } from "../api/backend";
import { RemoteDialog } from "./RemoteServer";
import type { Port } from "../api/types";
import type { MachineHandle } from "../api/useMachine";
import type { Prefs, SetPrefs } from "../prefs";
import { confirmDialog, Menu, MenuItem } from "./ui";
import { closeCam, openCam, useCamPage } from "../cam/model";
import { ACCENTS, themeById } from "../theme";
import { ThemeDialog } from "./ThemeDialog";
import { AboutDialog } from "./AboutDialog";
import { project, useProject } from "../project/store";
import { PendantButton } from "./PendantButton";
import { AgentButton } from "./AgentPanel";
import { JobStrip } from "./JobStrip";

type Props = { m: MachineHandle; prefs: Prefs; setPrefs: SetPrefs; onSettings: () => void; onKeys: () => void; onOpen: () => void };

export function TopBar({ m, prefs, setPrefs, onSettings, onKeys, onOpen }: Props) {
  const [ports, setPorts] = useState<Port[]>([]);
  const [busy, setBusy] = useState(false);
  const [remoteOpen, setRemoteOpen] = useState(false);
  const [themesOpen, setThemesOpen] = useState(false);
  const [aboutOpen, setAboutOpen] = useState(false);
  const cam = useCamPage();
  const notes = useProject();
  const onNotes = !!notes.project && notes.open;
  const { connection, act } = m;
  const conn = connection.state;
  const { linkUp } = m;

  const refresh = useCallback(async () => {
    const list = await act("List ports", api.listPorts);
    if (list) setPorts(list);
  }, [act]);

  useEffect(() => {
    if (linkUp) refresh();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [linkUp]);

  const port = conn !== "disconnected" && connection.port ? connection.port : prefs.lastPort;
  // One click to connect: the port that worked last time, when it is still there, else the one
  // that looks most like the controller's USB (not Bluetooth, not the simulator).
  const bestPort = (() => {
    if (prefs.lastPort && ports.some((p) => p.name === prefs.lastPort)) return prefs.lastPort;
    const real = ports.filter((p) => p.name !== "SIMULATOR" && !/bluetooth/i.test(p.desc ?? ""));
    return (real.find((p) => /16d0|grbl|carbide|usb/i.test(p.desc ?? "")) ?? real[0])?.name ?? null;
  })();
  const quickPort = conn === "disconnected" ? bestPort : null;
  const connectTo = async (name: string) => {
    setPrefs({ lastPort: name });
    setBusy(true);
    await act("Connect", () => api.connect(name, prefs.baud));
    setBusy(false);
  };
  const reset = async () => {
    const ok = await confirmDialog({
      title: "Reset the controller?",
      body: <p>A soft reset stops everything at once. If the machine is moving it loses its position and has to home again. To stop a move and keep the position, press Esc instead.</p>,
      confirmLabel: "Reset",
      tone: "danger",
    });
    if (ok) act("Reset", () => api.realtime("reset"));
  };
  const sf = m.safety;
  const canHome = sf?.homing_enabled !== false;
  const needsHome = !!sf && canHome && !sf.homed && m.state !== "Home" && m.state !== "Waiting";

  const pill = conn === "connecting" ? "CONNECTING" : m.state.toUpperCase();
  const sub = m.status?.sub_state;
  // Hold:1 is still slowing down, Door:1 is a door that is open; the other numbers tell the user nothing.
  const label = conn === "connecting" ? "Connecting" : m.state === "Hold" && sub === 1 ? "Stopping" : m.state === "Door" && sub === 1 ? "Door open" : m.state;

  // Only a frameless window needs the top bar to act as the title bar.
  const nativeTitleBar = isTauri && !customChrome;
  const drag = customChrome ? { "data-tauri-drag-region": true } : {};
  // In a browser: which computer this page is driving the machine through, when it isn't this one.
  const from = transport.kind === "tauri" || ["localhost", "127.0.0.1", "[::1]"].includes(location.hostname) ? null : location.hostname;
  const { hideLeft, hideRight, consoleOff } = prefs;
  const theme = themeById(prefs.theme);
  const menus = (
    <nav className="appmenus" aria-label="Menus">
      <Menu className="btn ghost appmenu" label="File">
        {(close) => (
          <>
            <MenuItem hint="Ctrl+O" onClick={() => { close(); if (cam.open) closeCam(); project.toggle(false); onOpen(); }}>Open job…</MenuItem>
            <MenuItem onClick={() => { close(); openCam(); }}>Open CAM</MenuItem>
            <div className="menu-sep" />
            <MenuItem onClick={() => { close(); onSettings(); }}>Settings…</MenuItem>
          </>
        )}
      </Menu>
      <Menu className="btn ghost appmenu" label="View">
        {(close) => (
          <>
            <div className="menu-head">Theme</div>
            <AccentDots prefs={prefs} setPrefs={setPrefs} />
            <MenuItem hint={theme.name} onClick={() => { close(); setThemesOpen(true); }}>Themes…</MenuItem>
            <div className="menu-sep" />
            <MenuItem checked={!hideLeft} onClick={() => { close(); setPrefs({ hideLeft: !hideLeft }); }}>Left panel</MenuItem>
            <MenuItem checked={!hideRight} onClick={() => { close(); setPrefs({ hideRight: !hideRight }); }}>Right panel</MenuItem>
            <MenuItem checked={!consoleOff} onClick={() => { close(); setPrefs({ consoleOff: !consoleOff }); }}>Console</MenuItem>
            <div className="menu-sep" />
            <MenuItem checked={hideLeft && hideRight} onClick={() => { close(); const big = !(hideLeft && hideRight); setPrefs({ hideLeft: big, hideRight: big }); }}>Big view</MenuItem>
          </>
        )}
      </Menu>
      <Menu className="btn ghost appmenu" label="Help">
        {(close) => (
          <>
            <MenuItem hint="?" onClick={() => { close(); onKeys(); }}>Keyboard shortcuts</MenuItem>
            {isTauri && <MenuItem onClick={() => { close(); onSettings(); }}>Updates…</MenuItem>}
            <MenuItem onClick={() => { close(); setAboutOpen(true); }}>About RouterCraft…</MenuItem>
          </>
        )}
      </Menu>
    </nav>
  );

  return (
    <>
    <header className={`topbar${customChrome ? " chrome" : ""}`} {...drag}>
      {/* The Windows title bar already shows the icon and the name, so the desktop app does not
          repeat them here. A browser has no title bar and keeps them. */}
      <div className="topbar-left" {...drag}>
      {(!nativeTitleBar || remoteHost) && (
      <div className="brand" {...drag}>
        {!nativeTitleBar && (
          <>
            <span className="brand-mark" aria-hidden>
              <svg width="16" height="16" viewBox="0 0 16 16">
                <path d="M2 4h12M4.5 4v9M11.5 4v9M6.5 8.5h3" stroke="currentColor" strokeWidth="2.2" fill="none" strokeLinecap="round" />
              </svg>
            </span>
            RouterCraft
          </>
        )}
        {remoteHost ? (
          <small className="mode-tag" title="Driving the machine through a RouterCraft server on the network">{remoteHost}</small>
        ) : (
          (isMock || from) && <small className="mode-tag" title={isMock ? "A pretend machine" : "The computer the machine is plugged into"}>{isMock ? "mock" : from}</small>
        )}
      </div>
      )}

      {menus}
      </div>

      {/* Page tabs sit in the bar like folder tabs: the open one takes the page's color and joins it. */}
      <nav className="pagetabs" role="tablist" aria-label="Page">
        <button role="tab" aria-selected={!cam.open && !onNotes} className={!cam.open && !onNotes ? "on" : ""} onClick={() => { closeCam(); project.toggle(false); }} title="Jog, zero, load a job and cut it">Machine</button>
        <button role="tab" aria-selected={cam.open && !onNotes} className={cam.open && !onNotes ? "on" : ""} onClick={() => { project.toggle(false); openCam(); }} title="Draw or import shapes and make toolpaths">CAM</button>
        {/* Only while a project zip with notes or files is open. */}
        {notes.project && (
          <button role="tab" aria-selected={onNotes} className={onNotes ? "on" : ""} onClick={() => { closeCam(); project.toggle(true); }} title={`${notes.project.name}: notes and files from the project zip`}>
            Notes
            {!notes.seen && <span className="tab-dot" aria-label="not read yet" />}
          </button>
        )}
      </nav>

      <div className="topbar-right" {...drag}>
      {(cam.open || onNotes) && <JobStrip m={m} bar />}
      <div className={`conn${quickPort ? " conn-split" : ""}`}>
        {quickPort && (
          <button
            className="btn primary sm conn-quick"
            disabled={busy || !linkUp}
            title={`Connect to ${quickPort}`}
            onClick={() => connectTo(quickPort)}
          >
            Connect
          </button>
        )}
        <Menu
          className={quickPort ? "btn primary sm conn-pick" : `state ${pill}`}
          aria-label={quickPort ? "Pick another port" : undefined}
          title={conn === "disconnected" ? (quickPort ? "Pick another port" : "Connect to the machine") : "Connection"}
          label={
            <>
              {conn === "disconnected" ? (quickPort ? <span className="conn-hint">{quickPort.split(" ")[0]}</span> : "CONNECT") : label.toUpperCase()}
              {conn !== "disconnected" && port && <span className="chip-port">{port.split(" ")[0]}</span>}
              <span className="caret">▼</span>
            </>
          }
        >
          {(close) =>
            conn === "disconnected" ? (
              <>
                <div className="menu-head">Connect to</div>
                {ports.length === 0 && <div className="menu-head">No ports found</div>}
                {ports.map((p) => (
                  <MenuItem
                    key={p.name}
                    checked={p.name === port}
                    disabled={busy || !linkUp}
                    hint={p.desc}
                    onClick={() => {
                      close();
                      connectTo(p.name);
                    }}
                  >
                    {p.name}
                  </MenuItem>
                ))}
                <div className="menu-sep" />
                <MenuItem disabled={!linkUp} onClick={refresh}>Look for ports again</MenuItem>
                <div className="menu-head">{prefs.baud} baud · change it in Settings</div>
                {isTauri && <div className="menu-sep" />}
                {isTauri && (
                  <MenuItem hint={remoteHost ?? undefined} onClick={() => { close(); setRemoteOpen(true); }}>
                    {remoteHost ? "Server address…" : "Use a RouterCraft server on the network…"}
                  </MenuItem>
                )}
                {isTauri && remoteHost && <MenuItem onClick={() => { close(); setRemoteHost(null); }}>Use this PC's USB instead</MenuItem>}
              </>
            ) : (
              <>
                <div className="menu-head">{port}</div>
                {m.connected && connection.firmware && <div className="menu-head">{connection.firmware}</div>}
                <MenuItem
                  onClick={() => {
                    close();
                    act(conn === "connecting" ? "Cancel" : "Disconnect", api.disconnect);
                  }}
                >
                  {conn === "connecting" ? "Cancel connecting" : "Disconnect"}
                </MenuItem>
              </>
            )
          }
        </Menu>
        {conn === "connecting" && <button className="btn sm" onClick={() => act("Cancel", api.disconnect)}>Cancel</button>}
      </div>

      <div className="topbar-actions">
        {/* Home shows here only when it is the next thing to press and no banner below already offers it.
            Unlock and Reset live in the Machine menu (the alarm banner has its own Home and Unlock). */}
        {m.connected && needsHome && !m.jobActive && m.state !== "Alarm" && !(sf?.guard && sf?.require_home) && (
          <button className="btn primary" onClick={() => act("Home", api.home)} title="$H homing cycle">Home</button>
        )}
        <Menu className="btn machine-menu" label={<>Machine <span className="caret">▼</span></>} align="right" disabled={!m.connected} title="Home, unlock and reset">
          {(close) => (
            <>
              <MenuItem disabled={m.jobActive || !canHome} hint="$H" title={canHome ? undefined : "Homing is off in the controller ($22=0)"} onClick={() => { close(); act("Home", api.home); }}>Home the machine</MenuItem>
              <MenuItem hint="$X" onClick={() => { close(); act("Unlock", api.unlock); }}>Unlock after an alarm</MenuItem>
              <div className="menu-sep" />
              <MenuItem danger hint="Ctrl-X" onClick={() => { close(); reset(); }}>Reset the controller…</MenuItem>
            </>
          )}
        </Menu>
        <AgentButton prefs={prefs} setPrefs={setPrefs} />
        <PendantButton />
        <button className="btn icon ghost" onClick={onSettings} title="Settings" aria-label="Settings">
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
            <circle cx="12" cy="12" r="3" />
            <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h0a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51h0a1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v0a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
          </svg>
        </button>
      </div>
      <WindowControls />
      </div>
    </header>
    {/* outside the bar, or its buttons take the bar's colours */}
    {remoteOpen && <RemoteDialog onClose={() => setRemoteOpen(false)} />}
    {themesOpen && <ThemeDialog prefs={prefs} setPrefs={setPrefs} onClose={() => setThemesOpen(false)} />}
    {aboutOpen && <AboutDialog m={m} onClose={() => setAboutOpen(false)} />}
    </>
  );
}

/** The theme colours as dots. The first dot is the theme's own colour. */
export function AccentDots({ prefs, setPrefs }: { prefs: Prefs; setPrefs: SetPrefs }) {
  const theme = themeById(prefs.theme);
  if (theme.fixedAccent) return <div className="menu-head accent-fixed">{theme.name} keeps its own color</div>;
  const own = theme.c.accent.toLowerCase();
  const dots = [{ name: theme.id === "gantry" ? "Blue" : `${theme.name}'s own`, color: null as string | null, show: own }, ...ACCENTS.filter((a) => a.color !== own).map((a) => ({ name: a.name, color: a.color as string | null, show: a.color }))];
  return (
    <div className="accent-dots" role="radiogroup" aria-label="Theme color">
      {dots.map((d) => (
        <button
          key={d.show}
          role="radio"
          aria-checked={(prefs.accent ?? null) === d.color}
          className={`accent-dot${(prefs.accent ?? null) === d.color ? " on" : ""}`}
          style={{ background: d.show }}
          title={`${d.name}. Green = done and red = fault stay the same.`}
          aria-label={d.name}
          onClick={() => setPrefs({ accent: d.color })}
        />
      ))}
    </div>
  );
}
