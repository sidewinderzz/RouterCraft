// Which spot a click in the 3D view means.
import test from "node:test";
import assert from "node:assert/strict";
import { onLevel, seenSpot, type Bed, type Board } from "../src/viewer/pick.ts";

const v = (x: number, y: number, z: number) => ({ x, y, z });
type V = ReturnType<typeof v>;
const unit = (d: V) => {
  const l = Math.hypot(d.x, d.y, d.z);
  return v(d.x / l, d.y / l, d.z / l);
};
const bed: Bed = { x0: -100, y0: -100, x1: 700, y1: 500, z: -76.2 };
const block: Board = { x0: 0, y0: 0, x1: 200, y1: 150, bottom: -76.2, top: 0 };
const above = v(0, 0, -1);
/** The 3D button's direction: from the front right, a good 35 degrees above level. */
const tilted = unit(v(-0.9, 1.3, -1.1));
/** A click on a point: the line of sight from 900 mm away, `dir` being the way it looks. */
const click = (p: V, dir: V, board: Board | null = block) => seenSpot(v(p.x - 900 * dir.x, p.y - 900 * dir.y, p.z - 900 * dir.z), dir, board, bed);
const near = (got: { x: number; y: number } | null, x: number, y: number, tol = 1e-6) =>
  assert.ok(got && Math.hypot(got.x - x, got.y - y) <= tol, `${JSON.stringify(got)} is not ${x}, ${y}`);

test("straight down, the spot is the one under the pointer", () => {
  near(click(v(150, 100, 0), above), 150, 100);
  near(click(v(400, 300, -76.2), above), 400, 300);
  near(click(v(-60, 20, -76.2), above), -60, 20);
});

test("in the tilted view the bed beside a thick board is where it is seen", () => {
  near(click(v(150, 100, 0), tilted), 150, 100);
  near(click(v(500, 60, -76.2), tilted), 500, 60);
  // The plane through the board's top, which this used to go by, is crossed 109 mm away from there.
  const old = onLevel(v(500 - 900 * tilted.x, 60 - 900 * tilted.y, -76.2 - 900 * tilted.z), tilted, 0)!;
  assert.ok(Math.abs(Math.hypot(old.x - 500, old.y - 60) - 109.5) < 0.1);
});

test("a click on the board's side is a click on its edge", () => {
  near(click(v(100, 0, -40), tilted), 100, 0);
  near(click(v(200, 75, -40), tilted), 200, 75);
  near(click(v(100, 0, -40), v(0, 1, 0)), 100, 0);
});

test("from the front there is no bed to click on, only the board", () => {
  assert.equal(click(v(400, 0, -40), v(0, 1, 0)), null);
  assert.equal(click(v(100, 0, 30), v(0, 1, 0)), null);
  // As good as level: the plane of the bed is crossed, but miles away.
  assert.equal(click(v(400, 0, -40), unit(v(0, 1, -1e-9))), null);
  assert.equal(click(v(400, 0, -40), unit(v(0, 1, -0.04))), null);
  // Up from below, and past the horizon.
  assert.equal(click(v(400, 300, -76.2), v(0, 0, 1)), null);
  assert.equal(seenSpot(v(300, -500, 400), unit(v(0, 1, -0.06)), block, bed), null, "far behind the bed");
});

test("the floor of a pocket, its walls and a hole right through are where they are seen", () => {
  // A pocket 40 deep from 50 to 150 by 40 to 110, with a hole through its middle.
  const surface = (x: number, y: number) =>
    x > 80 && x < 120 && y > 60 && y < 90 ? -76.2 : x > 50 && x < 150 && y > 40 && y < 110 ? -40 : 0;
  const cut = { ...block, surface };
  near(click(v(20, 20, 0), tilted, cut), 20, 20, 0.3);
  near(click(v(60, 100, -40), tilted, cut), 60, 100, 0.3); // the floor
  near(click(v(100, 110, -10), tilted, cut), 100, 110, 0.3); // the wall at the back
  near(click(v(100, 88, -76.2), above, cut), 100, 88); // the bed, seen through the hole
  near(click(v(110, 80, -76.2), unit(v(0.2, 0.2, -1)), cut), 110, 80); // and at a slant
  near(click(v(150, 100, 0), above, cut), 150, 100, 0.3);
});

test("no board: the bed, and a spot beside it while nobody knows where the machine is", () => {
  near(click(v(300, 200, -76.2), tilted, null), 300, 200);
  near(click(v(-500, 200, -76.2), above, null), -500, 200);
  assert.equal(click(v(-5000, 200, -76.2), above, null), null);
});
