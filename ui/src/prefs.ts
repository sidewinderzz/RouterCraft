// The settings as a React hook. What there is, and how this screen keeps in step with prefs.json
// and with other screens, is in settings.ts.
import { useSyncExternalStore } from "react";
import { api, errText, transport } from "./api/backend";
import { store } from "./api/useMachine";
import { PrefsSync } from "./settings";

export * from "./settings";

const KEY = "gantry.prefs.v1";

function cached(): unknown {
  try {
    return JSON.parse(localStorage.getItem(KEY) ?? "null");
  } catch {
    return null;
  }
}

const sync = new PrefsSync(
  {
    get: api.prefsGet,
    patch: api.prefsPatch,
    keep(text) {
      try {
        localStorage.setItem(KEY, text);
      } catch {
        /* storage unavailable or full: only the first picture misses it */
      }
    },
    failed: (e) => store.toast("error", `Your settings aren't being saved: ${errText(e)}`),
  },
  cached(),
);
transport.onEvent((e) => e.type === "prefs" && sync.onSaved(e.patch, e.from));
transport.onLink((l) => l === "open" && void sync.load());
void sync.load();
transport.onEvent((e) => e.type === "closing" && sync.flush());
window.addEventListener("pagehide", sync.flush);

/** [settings, change some, whether they were read from prefs.json yet] */
export function usePrefs() {
  const prefs = useSyncExternalStore(sync.subscribe, () => sync.prefs);
  const loaded = useSyncExternalStore(sync.subscribe, () => sync.loaded);
  return [prefs, sync.update, loaded] as const;
}

export type SetPrefs = ReturnType<typeof usePrefs>[1];
