// Every theme has to stay readable: text at 4.5:1 or better on everything it can land on.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { ACCENTS, THEMES, contrast, mix, resolveTheme } from "../src/theme.ts";

const KEYS = ["header", "headerText", "pageTop", "pageBottom", "pageEdge", "panel", "panel2", "raised", "input", "hover", "border", "borderStrong", "text", "muted", "accent", "accentInk", "selected", "selectedInk", "green", "red", "amber", "blue", "cyan", "violet", "axisX", "axisY", "axisZ", "grid", "gridMajor"];

test("every theme names every colour, once", () => {
  assert.equal(new Set(THEMES.map((t) => t.id)).size, THEMES.length);
  for (const t of THEMES) {
    assert.deepEqual(Object.keys(t.c).sort(), [...KEYS].sort(), t.id);
    for (const [k, v] of Object.entries(t.c)) assert.match(v, k.startsWith("selected") ? /^(#[0-9a-f]{6})?$/i : /^#[0-9a-f]{6}$/i, `${t.id} ${k}`);
    assert.ok(t.base === "dark" || t.base === "light", t.id);
  }
});

test("text reads on every surface, in every theme and with every theme colour", () => {
  const low: string[] = [];
  for (const t of THEMES) {
    for (const accent of [null, ...ACCENTS.map((a) => a.color)]) {
      const v = resolveTheme(t.id, accent).vars;
      const need = (ink: string, on: string, name: string) => {
        const c = contrast(ink, on);
        if (c < 4.5) low.push(`${t.id} ${accent ?? "own"}: ${name} ${c.toFixed(2)}`);
      };
      const tiles = ["--panel", "--panel-2", "--input", "--raised", "--hover"];
      for (const ink of ["--text", "--muted", "--faint", "--accent-on-panel", "--green-ink", "--red-ink", "--amber-ink", "--blue-ink", "--violet-ink", "--axis-x-ink", "--axis-y-ink", "--axis-z-ink"])
        for (const s of tiles) need(v[ink], v[s], `${ink} on ${s}`);
      // A badge or a picked tool: the colour as text on a wash of itself.
      for (const [ink, col] of [["--accent-on-panel", "--accent"], ["--red-ink", "--red"], ["--green-ink", "--green"], ["--amber-ink", "--amber"], ["--blue-ink", "--blue"], ["--violet-ink", "--violet"]]) {
        need(v[ink], mix(v["--panel"], v[col], 0.14), `${ink} on its badge`);
        need(v[ink], mix(v["--raised"], v[col], 0.2), `${ink} on its button`);
      }
      for (const [ink, bg] of [["--header-text", "--header"], ["--header-muted", "--header"], ["--header-accent", "--header"], ["--header-amber", "--header"], ["--header-red", "--header"], ["--go-ink", "--go"], ["--pause-ink", "--pause"], ["--danger-ink", "--danger"], ["--accent-ink", "--accent"], ["--accent-text", "--accent-fill"], ["--seg-on-ink", "--seg-on"]])
        need(v[ink], v[bg], `${ink} on ${bg}`);
    }
  }
  assert.deepEqual(low, []);
});

test("the style sheet never colours text with a colour that isn't checked for it", () => {
  const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
  assert.deepEqual(css.match(/(?<![-\w])color: var\(--(accent|red|green|amber|warn|blue|cyan|violet|axis-[xyz])\)/g), null);
});
