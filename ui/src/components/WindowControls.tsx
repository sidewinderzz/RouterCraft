import { useEffect, useState } from "react";
import { isTauri } from "../api/backend";

// RouterCraft can draw its own title bar (the top bar) instead of Windows' default one, with these
// minimize / maximize / close buttons. It is switched OFF: on Windows a window without the
// native frame did not pass touch-screen taps through to the page, so nothing could be tapped.
// The window uses the normal Windows title bar (tauri.conf.json "decorations": true). To try
// the custom bar again, set decorations to false and make customChrome `isTauri || preview`,
// and test on a touch screen first.

const preview = typeof window !== "undefined" && new URLSearchParams(window.location.search).has("chrome");
export const customChrome = preview;

async function win() {
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  return getCurrentWindow();
}

export function WindowControls() {
  const [max, setMax] = useState(false);

  useEffect(() => {
    if (!isTauri) return;
    let unlisten: (() => void) | undefined;
    let alive = true;
    win().then(async (w) => {
      if (!alive) return;
      setMax(await w.isMaximized());
      unlisten = await w.onResized(async () => setMax(await w.isMaximized()));
    });
    return () => {
      alive = false;
      unlisten?.();
    };
  }, []);

  if (!customChrome) return null;
  const run = (f: (w: Awaited<ReturnType<typeof win>>) => Promise<void>) => () => {
    if (isTauri) win().then(f).catch(() => {});
  };

  return (
    <div className="winctl" role="group" aria-label="Window">
      <button className="winbtn" title="Minimize" aria-label="Minimize" onClick={run((w) => w.minimize())}>
        <svg width="10" height="10" viewBox="0 0 10 10"><path d="M1 5.5h8" stroke="currentColor" strokeWidth="1.2" /></svg>
      </button>
      <button className="winbtn" title={max ? "Restore" : "Maximize"} aria-label={max ? "Restore" : "Maximize"} onClick={run((w) => w.toggleMaximize())}>
        {max ? (
          <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" strokeWidth="1.1">
            <rect x="1" y="3" width="6" height="6" />
            <path d="M3 3V1h6v6H7" />
          </svg>
        ) : (
          <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" strokeWidth="1.1">
            <rect x="1" y="1" width="8" height="8" />
          </svg>
        )}
      </button>
      <button className="winbtn close" title="Close" aria-label="Close" onClick={run((w) => w.close())}>
        <svg width="10" height="10" viewBox="0 0 10 10" stroke="currentColor" strokeWidth="1.2"><path d="M1 1l8 8M9 1l-8 8" /></svg>
      </button>
    </div>
  );
}
