// View > Themes: every theme as a small picture of the window, so a pick is made by eye.
import type { Prefs, SetPrefs } from "../prefs";
import { THEMES, resolveTheme, themeById, type Theme } from "../theme";
import { AccentDots } from "./TopBar";
import { Dialog } from "./ui";

export function ThemeDialog({ prefs, setPrefs, onClose }: { prefs: Prefs; setPrefs: SetPrefs; onClose: () => void }) {
  // By what shows, not by the saved name: a theme this version doesn't have shows as the default.
  const cur = themeById(prefs.theme).id;
  const groups: [string, Theme[]][] = [
    ["Dark", THEMES.filter((t) => t.base === "dark")],
    ["Light", THEMES.filter((t) => t.base === "light")],
  ];
  return (
    <Dialog title="Themes" onClose={onClose} wide className="themes">
      <div className="row theme-accent">
        <span className="muted">Color</span>
        <AccentDots prefs={prefs} setPrefs={setPrefs} />
      </div>
      {groups.map(([name, list]) => (
        <section key={name}>
          <h3>{name}</h3>
          <div className="theme-grid">
            {list.map((t) => (
              <ThemeCard key={t.id} t={t} on={cur === t.id} accent={prefs.accent} onPick={() => setPrefs({ theme: t.id })} />
            ))}
          </div>
        </section>
      ))}
    </Dialog>
  );
}

function ThemeCard({ t, on, accent, onPick }: { t: Theme; on: boolean; accent: string | null; onPick: () => void }) {
  const v = resolveTheme(t.id, accent).vars;
  const r = Math.min(3, parseFloat(v["--radius"]));
  return (
    <button className={`theme-card${on ? " on" : ""}`} onClick={onPick} aria-pressed={on} title={t.from || t.name}>
      <svg viewBox="0 0 120 68" aria-hidden>
        <rect width="120" height="68" fill={v["--page-top"]} />
        <rect width="120" height="9" fill={v["--header"]} />
        <path d="M50 9v-4a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v4z" fill={v["--page-top"]} />
        <rect x="5" y="2.5" width="14" height="3" rx="1" fill={v["--accent"]} />
        <rect x="4" y="14" width="26" height="22" rx={r} fill={v["--panel"]} stroke={v["--tile-edge"]} strokeWidth="0.6" />
        <rect x="4" y="39" width="26" height="22" rx={r} fill={v["--panel"]} stroke={v["--tile-edge"]} strokeWidth="0.6" />
        <rect x="90" y="14" width="26" height="33" rx={r} fill={v["--panel"]} stroke={v["--tile-edge"]} strokeWidth="0.6" />
        <rect x="7" y="17" width="12" height="2" rx="1" fill={v["--text"]} />
        <rect x="7" y="22" width="20" height="4" rx={r / 2} fill={v["--input"]} stroke={v["--border"]} strokeWidth="0.4" />
        <rect x="7" y="28" width="20" height="4" rx={r / 2} fill={v["--accent-fill"]} />
        <rect x="93" y="17" width="20" height="5" rx={r / 2} fill={v["--accent"]} />
        <rect x="93" y="25" width="14" height="2" rx="1" fill={v["--muted"]} />
        <rect x="93" y="30" width="18" height="2" rx="1" fill={v["--muted"]} opacity="0.6" />
        <rect x="90" y="51" width="12" height="10" rx={r} fill={v["--green"]} />
        <rect x="104" y="51" width="5.5" height="10" rx={r} fill={v["--amber"]} />
        <rect x="110.5" y="51" width="5.5" height="10" rx={r} fill={v["--red"]} />
        <g stroke={v["--grid-major"]} strokeWidth="0.5">
          <path d="M38 18h44M38 30h44M38 42h44M38 54h44M38 18v36M49 18v36M60 18v36M71 18v36M82 18v36" fill="none" />
        </g>
        <path d="M44 48c6-22 14-22 18-8s10 10 16-14" fill="none" stroke={v["--accent"]} strokeWidth="1.4" strokeLinecap="round" />
        <rect y="64" width="120" height="4" fill={v["--page-edge"]} />
      </svg>
      <span className="theme-name">{t.name}</span>
    </button>
  );
}
