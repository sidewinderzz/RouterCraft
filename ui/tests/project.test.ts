// Project zip tests: sorting files by role, project.json, links in notes, and the Markdown reader.
// Run: npm test
import assert from "node:assert/strict";
import { mergeProjects, parseManifest, resolveLink, sortProject, summary, type Entry } from "../src/project/sort.ts";
import { parse, inline } from "../src/project/mdparse.ts";

const enc = new TextEncoder();
const f = (name: string, text = "G0 X0\n"): Entry => ({ name, bytes: enc.encode(text) });
const names = (l: { name: string }[]) => l.map((e) => e.name.split("/").pop());
let n = 0;
const test = (name: string, fn: () => void) => { fn(); n++; console.log(`ok  ${name}`); };

// A zip with everything in it, in its archive order.
const tray = () => [
  f("tray_1_pocket.gcam", "{}"), f("tray_2_text.gcam", "{}"),
  f("tray_1_pocket.nc"), f("tray_2_text.nc"), f("tray_3_lines.nc"), f("tray_4_profile.nc"),
  f("stock.step", "ISO-10303-21;"), f("SETUP_SHEET.md", "# Setup\n"), f("blank_layout_print.pdf", "%PDF"), f("tray_cutsheet.dxf", "0\nSECTION"),
];

test("every file in a project zip gets a role, nothing is left out", () => {
  const p = sortProject(tray(), { name: "tray_jobs_with_stock.zip", ordered: true });
  assert.equal(p.name, "tray_jobs_with_stock");
  assert.deepEqual(names(p.jobs), ["tray_1_pocket.nc", "tray_2_text.nc", "tray_3_lines.nc", "tray_4_profile.nc"]);
  assert.equal(p.stock?.name, "stock.step");
  assert.deepEqual(names(p.cam), ["tray_1_pocket.gcam", "tray_2_text.gcam"]);
  assert.deepEqual(p.notes.map((x) => x.name), ["SETUP_SHEET.md"]);
  assert.deepEqual(p.refs.map((x) => [x.name, x.kind]), [["blank_layout_print.pdf", "pdf"], ["tray_cutsheet.dxf", "dxf"]]);
  assert.equal(p.attachments.length, 0);
  assert.equal(p.warnings.length, 0);
  assert.match(summary(p), /4 G-code files queued, stock from stock\.step, 2 CAM jobs, 1 note, 2 references\. The Notes tab has/);
});

test("numbered G-code runs in number order, otherwise a zip keeps its own order", () => {
  const numbered = sortProject([f("10-finish.nc"), f("2-rough.nc"), f("1-face.nc")], { ordered: true });
  assert.deepEqual(names(numbered.jobs), ["1-face.nc", "2-rough.nc", "10-finish.nc"]);
  const plain = sortProject([f("rough.nc"), f("finish.nc"), f("face.nc")], { ordered: true });
  assert.deepEqual(names(plain.jobs), ["rough.nc", "finish.nc", "face.nc"]);
  const loose = sortProject([f("rough.nc"), f("finish.nc"), f("face.nc")]);
  assert.deepEqual(names(loose.jobs), ["face.nc", "finish.nc", "rough.nc"], "loose files go by name");
});

test("README.md is the main note; notes/ files are more tabs; references/ files are references", () => {
  const p = sortProject([
    f("notes/zz-later.md", "x"), f("notes/hold-down.md", "x"), f("extra.md", "x"), f("README.md", "# Hi"), f("SETUP_SHEET.md", "x"),
    f("references/photo.jpg", ""), f("references/feeds.txt", "18000 rpm"), f("notes/clamps.txt", "x"), f("job.nc"), f("readme.txt", "x"), f("tool.lib", "x"),
    f("__MACOSX/._job.nc", "junk"), f(".DS_Store", "junk"), f("folder/"),
  ]);
  assert.deepEqual(p.notes.map((x) => x.path), ["README.md", "extra.md", "SETUP_SHEET.md", "notes/hold-down.md", "notes/zz-later.md"]);
  assert.equal(p.notes[0].title, "README");
  assert.deepEqual(names(p.jobs), ["job.nc"], "text in notes/ and readme.txt never run as G-code");
  assert.deepEqual(p.refs.map((x) => x.path), ["notes/clamps.txt", "references/feeds.txt", "references/photo.jpg"]);
  assert.deepEqual(p.attachments.map((x) => x.path), ["readme.txt", "tool.lib"]);
});

test("SETUP_SHEET.md is the main note when there is no README.md", () => {
  const p = sortProject([f("a-notes.md", "x"), f("SETUP_SHEET.md", "x")]);
  assert.equal(p.notes[0].name, "SETUP_SHEET.md");
});

test("project.json sets the order, the stock, the notes, references, skips and titles", () => {
  const manifest = JSON.stringify({
    name: "Walnut tray",
    notes: ["notes/hold-down.md", "SETUP_SHEET.md"],
    jobs: ["4_profile.nc", "1_pocket.nc"],
    stock: "board_blank.STEP",
    references: ["views.png", "cutsheet.dxf"],
    skip: ["1_pocket-leveled.nc"],
    titles: { "notes/hold-down.md": "Hold-down", "views.png": "Four views" },
  });
  const p = sortProject([
    f("project.json", manifest), f("1_pocket.nc"), f("2_text.nc"), f("4_profile.nc"), f("1_pocket-leveled.nc"),
    f("board_blank.STEP", "ISO"), f("stock.step", "ISO"), f("SETUP_SHEET.md", "x"), f("README.md", "x"), f("notes/hold-down.md", "x"),
    f("cutsheet.dxf", ""), f("views.png", ""), f("print.pdf", ""),
  ], { name: "x.zip", ordered: true });
  assert.equal(p.name, "Walnut tray");
  assert.deepEqual(names(p.jobs), ["4_profile.nc", "1_pocket.nc", "2_text.nc"], "named first in its order, then the rest");
  assert.equal(p.stock?.name, "board_blank.STEP");
  assert.deepEqual(p.notes.map((x) => [x.path, x.title]), [["notes/hold-down.md", "Hold-down"], ["SETUP_SHEET.md", "SETUP SHEET"], ["README.md", "README"]]);
  assert.deepEqual(p.refs.map((x) => [x.name, x.title]), [["views.png", "Four views"], ["cutsheet.dxf", "cutsheet.dxf"], ["print.pdf", "print.pdf"], ["stock.step", "stock.step"]]);
  assert.deepEqual(p.attachments.map((x) => x.name), ["1_pocket-leveled.nc"], "skipped files are still listed");
  assert.ok(!p.attachments.some((x) => x.name === "project.json"), "a good project.json isn't an attachment");
  assert.deepEqual(p.warnings, []);
});

test("project.json mistakes are warnings, never a failed open", () => {
  const bad = sortProject([f("project.json", "{ nope"), f("a.nc"), f("README.md", "x")]);
  assert.equal(bad.manifest, null);
  assert.match(bad.warnings[0], /isn't valid JSON/);
  assert.deepEqual(names(bad.jobs), ["a.nc"]);
  assert.deepEqual(bad.attachments.map((x) => x.name), ["project.json"], "a broken project.json is kept so it can be looked at");

  const missing = sortProject([f("project.json", JSON.stringify({ jobs: ["gone.nc", "a.nc"], stock: "cut.dxf", colour: "red" })), f("a.nc"), f("cut.dxf", "")]);
  assert.deepEqual(names(missing.jobs), ["a.nc"]);
  assert.equal(missing.stock, null);
  assert.ok(missing.warnings.some((w) => /not in the zip: gone\.nc/.test(w)));
  assert.ok(missing.warnings.some((w) => /isn't a STEP file/.test(w)));
  assert.ok(missing.warnings.some((w) => /didn't use "colour"/.test(w)));

  assert.equal(parseManifest("[1,2]").manifest, null);
  assert.deepEqual(parseManifest(JSON.stringify({ notes: "README.md" })).manifest, { notes: ["README.md"] }, "a single name works as a list of one");
  assert.match(parseManifest(JSON.stringify({ jobs: [1] })).warnings[0], /"jobs" should be a list/);
});

test("names in project.json match any case, with or without the folder", () => {
  const p = sortProject([f("project.json", JSON.stringify({ notes: ["setup.MD"], references: ["References/Photo.JPG"] })), f("docs/Setup.md", "x"), f("references/photo.jpg", "")]);
  assert.equal(p.notes[0].path, "docs/Setup.md");
  assert.equal(p.refs[0].path, "references/photo.jpg");
  assert.deepEqual(p.warnings, []);
});

test("a zip and loose files opened together make one project", () => {
  const a = sortProject(tray(), { name: "tray.zip", ordered: true });
  const b = sortProject([f("5_extra.nc"), f("shop-notes.md", "x")]);
  const m = mergeProjects([a, b])!;
  assert.equal(m.jobs.length, 5);
  assert.deepEqual(m.notes.map((x) => x.name), ["SETUP_SHEET.md", "shop-notes.md"]);
  assert.equal(m.stock?.name, "stock.step");
  assert.equal(mergeProjects([]), null);
});

test("links and pictures in a note find files next to it, in other folders, or by name", () => {
  const p = sortProject([f("notes/setup.md", "x"), f("README.md", "x"), f("references/views.png", ""), f("print.pdf", ""), f("tool.lib", "")]);
  assert.equal(resolveLink(p, "notes/setup.md", "../references/views.png")?.ref?.path, "references/views.png");
  assert.equal(resolveLink(p, "README.md", "references/views.png")?.ref?.path, "references/views.png");
  assert.equal(resolveLink(p, "notes/setup.md", "views.png")?.ref?.path, "references/views.png", "by name alone");
  assert.equal(resolveLink(p, "notes/setup.md", "../README.md")?.note?.path, "README.md");
  assert.equal(resolveLink(p, "README.md", "notes/setup.md#hold-down")?.note?.path, "notes/setup.md");
  assert.equal(resolveLink(p, "README.md", "print%2Epdf")?.ref?.name, "print.pdf");
  assert.equal(resolveLink(p, "README.md", "tool.lib")?.ref?.name, "tool.lib", "attachments too");
  assert.equal(resolveLink(p, "README.md", "https://example.com/x.png"), null);
  assert.equal(resolveLink(p, "README.md", "#top"), null);
  assert.equal(resolveLink(p, "README.md", "nothing.png"), null);
  assert.equal(resolveLink(p, "README.md", "50% scale.png"), null, "a plain % in a name is not an error");
});

test("markdown: headings, tables, code, quotes and rules", () => {
  const b = parse("# Title\n\nSome *text* and **bold** and `code`.\n\n| # | File | Depth |\n|---|:---|--:|\n| 1 | `a.nc` | 0.015\" |\n| 2 | b \\| c |\n\n```\nG0 X0\n```\n\n> **Note:** careful\n> second line\n\n---\n## Title\n");
  assert.deepEqual(b.map((x) => x.t), ["h", "p", "table", "code", "quote", "hr", "h"]);
  const t = b[2];
  if (t.t !== "table") throw new Error();
  assert.deepEqual(t.align, [null, "left", "right"]);
  assert.equal(t.rows.length, 2);
  assert.deepEqual(t.rows[1][1], [{ t: "text", v: "b | c" }]);
  assert.deepEqual(t.rows[1][2], [], "short rows are padded");
  const code = b[3];
  assert.ok(code.t === "code" && code.v === "G0 X0");
  const h1 = b[0], h2 = b[6];
  assert.ok(h1.t === "h" && h2.t === "h" && h1.id === "title" && h2.id === "title-1", "repeated headings get their own ids");
});

test("markdown: checklists number their boxes in order, nested lists nest", () => {
  const b = parse("1. Home\n2. Zero:\n   - [ ] X and Y\n   - [x] Z\n3. Run\n\n- [ ] Air cut\n  more text\n- [x] Cut\n");
  assert.equal(b.length, 2);
  const [ol, ul] = b;
  if (ol.t !== "list" || ul.t !== "list") throw new Error();
  assert.equal(ol.ordered, true);
  assert.equal(ol.items.length, 3);
  const sub = ol.items[1].sub[0];
  if (sub.t !== "list") throw new Error("no nested list");
  assert.deepEqual(sub.items.map((i) => [i.box, i.check]), [[0, false], [1, true]]);
  assert.deepEqual(ul.items.map((i) => [i.box, i.check]), [[2, false], [3, true]]);
  assert.deepEqual(ul.items[0].c, [{ t: "text", v: "Air cut more text" }]);
});

test("markdown: inline links, pictures, snake_case and HTML stay as text", () => {
  assert.deepEqual(inline("see [the print](blank_layout_print.pdf) and ![views](four_views.png)"), [
    { t: "text", v: "see " },
    { t: "link", href: "blank_layout_print.pdf", c: [{ t: "text", v: "the print" }] },
    { t: "text", v: " and " },
    { t: "img", alt: "views", src: "four_views.png" },
  ]);
  assert.deepEqual(inline("tray_1_pocket.nc"), [{ t: "text", v: "tray_1_pocket.nc" }]);
  assert.deepEqual(inline("<script>alert(1)</script>"), [{ t: "text", v: "<script>alert(1)</script>" }]);
  assert.deepEqual(inline("~~old~~ _new_"), [{ t: "del", c: [{ t: "text", v: "old" }] }, { t: "text", v: " " }, { t: "em", c: [{ t: "text", v: "new" }] }]);
  assert.equal(inline("go to https://example.com.")[1].t, "link");
});

test("markdown: a note made to stall the reader shows as it is written, a picture inside a note still shows", () => {
  const t = performance.now();
  for (const s of ["*a ", "**a ", "~~a ", "`a ", "[", "[a](", "![a", "| a ", "> ", "- ", " ", "_a "]) {
    parse(s.repeat(60_000));
    parse((s.repeat(1000) + "\n\n").repeat(60));
  }
  assert.ok(performance.now() - t < 5000, `took ${Math.round(performance.now() - t)} ms`);
  assert.equal(parse(">".repeat(3000)).length, 1, "quotes in quotes in quotes");
  const pic = "data:image/png;base64," + "iVBORw0K".repeat(5000);
  const b = parse(`# Setup\n\n![the vise](${pic})\n\nMore *text*.\n`);
  assert.deepEqual(b.map((x) => x.t), ["h", "p", "p"]);
  assert.deepEqual(b[1], { t: "p", c: [{ t: "img", alt: "the vise", src: pic }] });
});

console.log(`${n} tests passed`);
