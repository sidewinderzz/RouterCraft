// Saves CAM jobs as they are worked on. Every job that was opened has a place of its own here,
// so a save that is slow, late or tried again can only go into the file it belongs to, whatever
// is open by then.
//
// Another screen or the assistant can work on the same job. Each version of a job's file has a
// stamp, and a save says which version it started from: when the file has changed since, the
// backend puts this one in a new file instead of over it (crates/gantry-core/src/camjobs.rs).
import type { CamJob } from "./model";

export type SaveReply = { file: string; stamp: string; /** the file had changed, so this went into a new one */ moved?: boolean };
/** `null`: nothing to say (a new job with nothing in it yet). */
export type SaveState = "saved" | "saving" | "error" | null;

export type SaverHooks = {
  put(job: CamJob, file: string | null, stamp: string | null): Promise<SaveReply>;
  get(file: string): Promise<{ job: CamJob; stamp: string }>;
  /** The open job's state, shown beside its name. */
  state(s: SaveState): void;
  say(level: "info" | "error", text: string): void;
  /** Somebody else changed the open job: this is how it is now. */
  take(job: CamJob): void;
};

type Slot = {
  job: CamJob;
  /** What is in the file. */
  done: CamJob | null;
  file: string | null;
  stamp: string | null;
  timer: ReturnType<typeof setTimeout> | undefined;
  /** The person knows that saving fails. */
  told: boolean;
};

const words = (e: unknown) => (e instanceof Error ? e.message : String(e));
/** Is there anything in it worth a file? */
const empty = (j: CamJob) => !j.shapes.length && !j.ops.length;

export class JobSaver {
  private hooks: SaverHooks;
  private wait: number;
  private again: number;
  private cur: Slot | null = null;
  /** Every job with changes that aren't in its file yet. */
  private unsaved = new Set<Slot>();
  private queue: Promise<void> = Promise.resolve();

  constructor(hooks: SaverHooks, wait = 700, again = 5000) {
    this.hooks = hooks;
    this.wait = wait;
    this.again = again;
  }

  /** `job` takes the place of the open one, which is saved first. `file` is where it came from,
   *  with its stamp; without one it gets a file of its own once there is something in it. */
  open(job: CamJob | null, file: string | null = null, stamp: string | null = null) {
    this.flush();
    this.cur = job && { job, done: file || empty(job) ? job : null, file, stamp, timer: undefined, told: false };
    this.hooks.state(file ? "saved" : null);
    if (this.cur && !this.cur.done) this.later(this.cur, this.wait);
  }

  /** The open job as it is now. */
  change(job: CamJob) {
    const s = this.cur;
    if (!s || s.job === job) return;
    s.job = job;
    if (s.job !== s.done) return this.later(s, this.wait);
    // Undone back to what is in the file.
    clearTimeout(s.timer);
    this.unsaved.delete(s);
    this.hooks.state(s.file ? "saved" : null);
  }

  /** Save now what is still waiting. The promise is for when that is done. */
  flush = (): Promise<void> => {
    for (const s of this.unsaved) this.send(s);
    return this.queue;
  };

  /** Its file was deleted: nothing may bring it back. */
  forget(file: string) {
    for (const s of this.unsaved) {
      if (s.file !== file || s === this.cur) continue;
      clearTimeout(s.timer);
      s.done = s.job;
      this.unsaved.delete(s);
    }
  }

  /** A job was saved somewhere (`cam_saved`), maybe by us. */
  async heard(file: string, stamp: string) {
    // The answer to our own save says which version it made, and can come after this.
    await this.queue;
    const s = this.cur;
    // With changes of ours waiting there is nothing to do here: their save finds out.
    const news = (now: string) => s === this.cur && s?.file === file && s.stamp !== now && s.job === s.done;
    if (!stamp || !s || !news(stamp)) return;
    const r = await this.hooks.get(file).catch(() => null);
    if (!r || !news(r.stamp)) return;
    s.job = s.done = r.job;
    s.stamp = r.stamp;
    this.hooks.take(r.job);
    this.hooks.say("info", "This job was just changed by the assistant or on another screen, and this is how it is now. Undo goes back.");
  }

  private later(s: Slot, ms: number) {
    clearTimeout(s.timer);
    this.unsaved.add(s);
    s.timer = setTimeout(() => this.send(s), ms);
  }

  private send(s: Slot) {
    clearTimeout(s.timer);
    this.queue = this.queue.then(() => this.write(s));
  }

  /** One at a time, so a new job's first save has its file's name before the second one starts. */
  private async write(s: Slot) {
    const job = s.job;
    if (job === s.done) return void this.unsaved.delete(s);
    const show = (state: SaveState) => s === this.cur && this.hooks.state(state);
    show("saving");
    try {
      const r = await this.hooks.put(job, s.file, s.stamp);
      s.done = job;
      s.file = r.file;
      s.stamp = r.stamp;
      s.told = false;
      if (r.moved) this.hooks.say("info", `${job.name}: this job was changed on another screen or by the assistant meanwhile. Both are kept: yours is now ${r.file.replace(/\.gcam$/, "")}.`);
      if (s.job !== job) return; // changed again while it was being saved: that has its own timer
      this.unsaved.delete(s);
      show("saved");
    } catch (e) {
      show("error");
      if (!s.told) this.hooks.say("error", `${job.name} isn't saved: ${words(e)}. RouterCraft keeps trying.`);
      s.told = true;
      this.later(s, this.again);
    }
  }
}
