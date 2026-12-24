// Saving every file of the job list out of RouterCraft, exactly as it will run, to look at it or
// keep it (one loaded job has its own Save… button in the Job panel). The desktop app writes
// a new folder in Downloads; a browser (a RouterCraft server on another computer) downloads each file.
import { call, errText, localFiles } from "../api/backend";
import { store } from "../api/useMachine";
import type { QItem } from "./jobQueue";

/** What the check of a leveled file against its flat original found (autolevel.rs `Check`). */
export type LevelCheck = {
  ok: boolean; points: number; worst: number; worst_at: [number, number, number]; worst_line: number;
  shift: [number, number]; outside: number; length: [number, number]; missing: number; problems: string[];
};

const stamp = () => {
  const d = new Date();
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}${p(d.getMinutes())}`;
};

export async function saveFiles(files: { name: string; text: string }[], what: string) {
  try {
    if (localFiles) {
      const r = await call<{ dir: string; files: string[] }>("job_export", { folder: `RouterCraft ${what} ${stamp()}`, files });
      store.toast("info", `Saved ${r.files.length} file${r.files.length === 1 ? "" : "s"} in ${r.dir}`);
      return;
    }
    for (const f of files) {
      const a = document.createElement("a");
      a.href = URL.createObjectURL(new Blob([f.text], { type: "text/plain" }));
      a.download = f.name;
      a.click();
      window.setTimeout(() => URL.revokeObjectURL(a.href), 10_000);
    }
    store.toast("info", `Downloaded ${files.length} file${files.length === 1 ? "" : "s"}.`);
  } catch (e) {
    store.toast("error", `Save: ${errText(e)}`);
  }
}

const inch = (mm: number, dp = 4) => `${mm >= 0 ? "+" : ""}${(mm / 25.4).toFixed(dp)} in`;

/** A plain-words report of which files of the list are bent to the height map and how each checked out. */
export function levelReport(items: QItem[]): string {
  const out = ["# RouterCraft leveling check", ""];
  for (const it of items) {
    out.push(it.name);
    if (!it.flat) {
      out.push("  NOT leveled: this file is flat, as it was opened.", "");
      continue;
    }
    out.push(`  Bent to the height map from ${it.flat.name}.`);
    const c = it.level;
    if (!c) {
      out.push("  It could not be checked.", "");
      continue;
    }
    out.push(`  Z change along the cuts: ${inch(c.shift[0])} to ${inch(c.shift[1])} (${c.shift[0].toFixed(3)} to ${c.shift[1].toFixed(3)} mm).`);
    out.push(`  Check: ${c.points} cutting points compared with the flat file; the largest difference is ${c.worst.toFixed(4)} mm (${(c.worst / 25.4).toFixed(5)} in).`);
    if (c.outside) out.push(`  NOTE: ${c.outside} of those points are outside the measured area; the height of the nearest edge of the map was used there.`);
    out.push(c.ok ? "  RESULT: OK. Every cut is at its original depth below the measured surface." : `  RESULT: PROBLEM. ${c.problems.join(" ")}`, "");
  }
  return out.join("\n");
}

/** Every file of the job list as it stands now (leveled or flat), plus the check report when any is leveled. */
export async function saveQueue(items: QItem[]) {
  const files = items.map((it) => ({ name: it.name, text: it.text }));
  if (items.some((it) => it.flat)) files.push({ name: "leveling-check.md", text: levelReport(items) });
  await saveFiles(files, items.some((it) => it.flat) ? "leveled" : "jobs");
}
