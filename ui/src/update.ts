// What the buttons about a new version say. Pure, so tests can run it under plain Node.
import type { UpdateOffer, UpdateState } from "./api/backend";

/** How much of the download is here. */
export const percent = (o: Pick<UpdateOffer, "came" | "size">) => (o.size > 0 ? Math.min(100, Math.floor((100 * o.came) / o.size)) : 0);
export const megabytes = (bytes: number) => (bytes / 1e6).toFixed(1);

/** The button that opens the window about a new version. None when there is no new one, or when only the
 *  restart is left, which has a button of its own. */
export function offerButton(u: UpdateState | null): string | null {
  if (!u?.offer || u.state === "ready") return null;
  return u.state === "loading" ? `Updating ${percent(u.offer)}%` : `Update to ${u.offer.version}`;
}
