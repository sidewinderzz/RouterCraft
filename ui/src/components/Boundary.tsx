// When drawing a part of the screen fails, React takes the whole window away unless something
// catches it. That must never leave a running machine behind a blank page: each big part of the
// screen has a boundary of its own, and the window as a whole has one with a Stop button.
import { Component, useEffect, useState, type ReactNode } from "react";
import { api, errText } from "../api/backend";

type Props = {
  children: ReactNode;
  /** the part that stopped, to start a sentence with: "The 3D view" */
  what: string;
  /** where the message goes; "window" replaces everything and also listens for Escape */
  look?: "panel" | "page" | "dialog" | "window";
  /** what to do about it, under the heading */
  hint?: ReactNode;
  /** the part isn't on show right now (another page is) */
  hidden?: boolean;
  /** this part held the Stop button, so the message has one too */
  stop?: boolean;
  /** runs before trying again, e.g. to let go of what it tripped over */
  before?: () => void;
  againLabel?: string;
  /** when this changes, it tries again by itself */
  resetKey?: unknown;
};
type State = { error: string | null; where: string };

export class Boundary extends Component<Props, State> {
  state: State = { error: null, where: "" };

  static getDerivedStateFromError(e: unknown): Partial<State> {
    return { error: (e instanceof Error && e.stack) || errText(e) || "unknown error" };
  }
  componentDidCatch(_e: unknown, info: { componentStack?: string | null }) {
    this.setState({ where: info.componentStack ?? "" });
  }
  componentDidUpdate(was: Props) {
    if (this.state.error !== null && was.resetKey !== this.props.resetKey) this.again();
  }
  again = () => {
    this.props.before?.();
    this.setState({ error: null, where: "" });
  };

  render() {
    const { error, where } = this.state;
    const p = this.props;
    if (error === null) return p.children;
    if (p.hidden) return null;
    const card = <Failed what={p.what} look={p.look ?? "panel"} hint={p.hint} stop={p.stop} againLabel={p.againLabel} details={`${error}\n${where}`} onAgain={this.again} />;
    return p.look === "dialog" ? <div className="backdrop">{card}</div> : card;
  }
}

function Failed(p: { what: string; look: string; hint?: ReactNode; stop?: boolean; againLabel?: string; details: string; onAgain: () => void }) {
  const whole = p.look === "window";
  const [said, setSaid] = useState<string | null>(null);
  const stop = () => api.halt().then(() => setSaid("Stop sent. A running job is paused with the router off."), (e) => setSaid(`Stop didn't get through: ${errText(e)}. Use the machine's own switch.`));
  useEffect(() => {
    if (!whole) return;
    const on = (e: KeyboardEvent) => e.key === "Escape" && !e.repeat && void stop();
    window.addEventListener("keydown", on);
    return () => window.removeEventListener("keydown", on);
  }, [whole]);
  return (
    <div className={`failed failed-${p.look}`} role="alert">
      <div className="failed-title">{p.what} stopped working</div>
      <p>{p.hint ?? (whole ? "The machine is not affected: a job that is running keeps running. Stop it here, or open the screen again to carry on." : "The rest of RouterCraft works on, and so does the machine.")}</p>
      <div className="row">
        {(whole || p.stop) && <button className={`btn danger${whole ? " big" : ""}`} onClick={stop}>Stop the machine</button>}
        <button className={`btn primary${whole ? " big" : ""}`} onClick={whole ? () => window.location.reload() : p.onAgain}>{whole ? "Open the screen again" : p.againLabel ?? "Try again"}</button>
      </div>
      {said && <p role="status">{said}</p>}
      <details>
        <summary>What went wrong</summary>
        <pre className="mono">{p.details}</pre>
        <button className="btn sm" onClick={() => navigator.clipboard?.writeText(p.details).then(() => setSaid("Copied."), () => {})}>Copy</button>
      </details>
    </div>
  );
}
