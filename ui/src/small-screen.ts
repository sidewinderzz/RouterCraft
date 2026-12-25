/** The least width the screen is laid out for, the same as `.app`'s in styles.css. */
const LEAST = 900;

/** The viewport line for a device this big. Apple gives the size of the upright screen, whichever way it is held. */
export function viewportFor(width: number, height: number, upright: boolean) {
  const wide = upright ? Math.min(width, height) : Math.max(width, height);
  return wide < LEAST ? `width=${LEAST}` : "width=device-width, initial-scale=1.0";
}

/** A phone or an upright tablet is narrower. It shows the whole screen smaller then, not a piece of it. */
export function fitSmallScreen() {
  const meta = document.querySelector('meta[name="viewport"]');
  const { screen } = window;
  const upright = () => screen.orientation?.type.startsWith("portrait") ?? window.matchMedia("(orientation: portrait)").matches;
  const fit = () => meta?.setAttribute("content", viewportFor(screen.width, screen.height, upright()));
  if (screen.orientation) screen.orientation.addEventListener("change", fit);
  else window.addEventListener("orientationchange", fit);
  fit();
}
