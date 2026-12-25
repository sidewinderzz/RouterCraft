// On Windows the desktop program has no title bar over the top bar: the top bar is the title bar
// (src-tauri/src/frame.rs). This is what it does besides: its free places move the window, its upper
// edge makes the window taller, and at its end are minimize, maximize and close. All of it is drawn
// apart from the rest of the screen, so that it also works over an open dialog, and when the rest of
// the screen has failed.
import { useEffect, useState } from "react";
import { isTauri } from "../api/backend";
import { currentTheme, onTheme, type Resolved } from "../theme";

// `?frame` shows it in a browser, to look at.
const preview = typeof window !== "undefined" && new URLSearchParams(window.location.search).has("frame");
/** On Linux and a Mac the window keeps the title bar it has there. */
export const ownTitleBar = preview || (isTauri && navigator.userAgent.includes("Windows"));

const loaded = () => import("@tauri-apps/api/window").then((m) => m.getCurrentWindow());
/** Has the window do something. A browser has none to ask. */
const ask = (what: (w: Awaited<ReturnType<typeof loaded>>) => Promise<unknown>) => {
  if (isTauri) loaded().then(what);
};

export function WindowFrame() {
  const [max, setMax] = useState(false);
  const [front, setFront] = useState(true);

  // What the system still draws goes with the theme: the thin line round the window and its menu, and
  // on Linux the title bar.
  useEffect(() => {
    let was: string | undefined;
    const paint = ({ theme: { base } }: Resolved) => base !== was && ask((w) => w.setTheme((was = base)));
    paint(currentTheme());
    return onTheme(paint);
  }, []);

  useEffect(() => {
    if (!ownTitleBar) return;
    const off: (() => void)[] = [];
    let gone = false;
    let wait = 0;
    ask(async (w) => {
      const look = () => w.isMaximized().then(setMax);
      off.push(await w.onFocusChanged((e) => setFront(e.payload)));
      // Many of these come while an edge is pulled.
      off.push(await w.onResized(() => {
        clearTimeout(wait);
        wait = window.setTimeout(look, 50);
      }));
      if (gone) off.forEach((f) => f());
      await look();
    });
    return () => {
      gone = true;
      off.forEach((f) => f());
    };
  }, []);

  if (!ownTitleBar) return null;
  const button = (name: string, path: string, press: Parameters<typeof ask>[0], className = "") => (
    // Like the buttons of every other window it doesn't take the keyboard from a field.
    <button className={`winbtn ${className}`} title={name} aria-label={name} tabIndex={-1} onMouseDown={(e) => e.preventDefault()} onClick={() => ask(press)}>
      <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" aria-hidden="true"><path d={path} /></svg>
    </button>
  );
  return (
    <>
      <div className="win-drag" />
      {!max && <div className="win-edge" onPointerDown={(e) => e.pointerType === "mouse" && e.button === 0 && ask((w) => w.startResizeDragging("North"))} />}
      <div className={`winctl${front ? "" : " behind"}`} role="group" aria-label="Window">
        {button("Minimize", "M0 5.5h10", (w) => w.minimize())}
        {max
          ? button("Restore", "M.5 2.5h7v7h-7zM2.5 2.5v-2h7v7h-2", (w) => w.toggleMaximize())
          : button("Maximize", "M.5 .5h9v9h-9z", (w) => w.toggleMaximize())}
        {button("Close", "M.5 .5l9 9M9.5 .5l-9 9", (w) => w.close(), "close")}
      </div>
    </>
  );
}
