// The buttons about a new version. Run: npm test
import assert from "node:assert/strict";
import { test } from "node:test";
import type { UpdateOffer, UpdateState } from "../src/api/backend.ts";
import { megabytes, offerButton, percent } from "../src/update.ts";

const offer: UpdateOffer = { version: "0.2.0", mine: "0.1.0", notes: "", page: "", size: 9_800_000, came: 0, command: null, problem: "", quiet: false };
const at = (state: string, o: Partial<UpdateOffer> | null) =>
  ({ state, message: "", commit: "", subject: "", busy: false, checkedMs: 0, action: "", restarts: true, about: "", offer: o && { ...offer, ...o } }) as UpdateState;

test("a new version has a button until it is downloaded", () => {
  assert.equal(offerButton(null), null);
  assert.equal(offerButton(at("idle", null)), null);
  assert.equal(offerButton(at("offer", {})), "Update to 0.2.0");
  assert.equal(offerButton(at("loading", { came: 4_214_000 })), "Updating 43%");
  assert.equal(offerButton(at("ready", {})), null, "Restart to update is there instead");
});

test("how far the download is", () => {
  assert.equal(percent({ came: 0, size: 0 }), 0);
  assert.equal(percent({ came: 9_799_999, size: 9_800_000 }), 99);
  assert.equal(percent({ came: 9_900_000, size: 9_800_000 }), 100);
  assert.equal(megabytes(9_800_000), "9.8");
});
