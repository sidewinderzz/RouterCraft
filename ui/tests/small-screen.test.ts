import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { viewportFor } from "../src/small-screen.ts";

const own = "width=device-width, initial-scale=1.0";

test("a phone and an upright tablet show the whole screen smaller", () => {
  assert.equal(viewportFor(390, 844, true), "width=900");
  assert.equal(viewportFor(844, 390, false), "width=900");
  assert.equal(viewportFor(820, 1180, true), "width=900");
});

test("a tablet on its side and a PC keep their own size", () => {
  assert.equal(viewportFor(1180, 820, false), own);
  assert.equal(viewportFor(820, 1180, false), own); // an iPad on its side
  assert.equal(viewportFor(1920, 1080, false), own);
});

test("the page itself is never narrower than that", () => {
  const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
  assert.match(css, /^\.app \{[^}]*min-width: 900px;/m);
});
