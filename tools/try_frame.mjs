// Installs RouterCraft on this Windows computer, uses it the way a person would, has it update itself, and takes
// it off again. GitHub's computers do that for every change (.github/workflows/installers.yml): a version
// whose updater doesn't work can't be repaired from afar.
//
//   npm install --no-save playwright-core
//   node tools/try_windows.mjs THIS-setup.exe NEXT-setup.exe
//
// NEXT is the same program with a higher version. A pretend GitHub on this computer offers it. That takes a
// change to the hosts file and to the certificates Windows trusts, so the script only runs on a computer
// that is thrown away afterwards.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import https from "node:https";
import path from "node:path";
import { createInterface } from "node:readline";
import { chromium } from "playwright-core";

const NAME = "RouterCraft";
const REPO = "sidewinderzz/RouterCraft";
/** The port where the window can be seen and pressed by this script. */
const PORT = 9222;
const PICTURES = "pictures";
/** Work zero is still where the machine homes, so all of its bed is on the minus side. */
const JOB = "G21 G90\nG0 Z-5\nG0 X-60 Y-60\nM3 S18000\nG1 Z-6 F600\nG1 X-160 F3000\nG1 Y-160\nG0 Z-5\nM5\nM30\n";

if (process.platform !== "win32" || !process.env.GITHUB_ACTIONS) {
  console.error("This changes the whole computer. It only runs on a Windows computer of GitHub Actions.");
  process.exit(2);
}
const setup = path.resolve(process.argv[2]);
const version = setup.match(/_(\d+\.\d+\.\d+)_/)[1];
const EXE = `${NAME.toLowerCase()}.exe`;
const folder = path.join(process.env.LOCALAPPDATA, NAME);
const data = path.join(process.env.APPDATA, `com.sidewinderzz.${NAME.toLowerCase()}`);
const hosts = path.join(process.env.SystemRoot, "System32", "drivers", "etc", "hosts");

const began = Date.now();
const say = (text) => console.log(`${String(Math.round((Date.now() - began) / 1000)).padStart(4)} s  ${text}`);
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const run = (file, ...args) => execFileSync(file, args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });

/** Asks again and again until the answer is something, and gives that. */
async function until(what, ask, seconds = 30) {
  for (const end = Date.now() + seconds * 1000; ; await sleep(300)) {
    const answer = await ask();
    if (answer) return answer;
    assert(Date.now() < end, `Waited ${seconds} s for ${what}.`);
  }
}

// ------------------------------------------------------------------ the program

/** The process numbers of a program that is open. */
const open = (file) => [...run("tasklist", "/FO", "CSV", "/NH").matchAll(/^"([^"]+)","(\d+)"/gm)].filter((m) => m[1] === file).map((m) => m[2]);

/** What is open in the program's window. Asking for this list doesn't touch the window. */
const pages = () => fetch(`http://127.0.0.1:${PORT}/json`).then((r) => r.json()).catch(() => []);

let page;
const wrong = [];

/** Waits for the window of the program that was just started, until it shows this version. */
async function look(version) {
  const shown = () => page.locator(".statusbar").getByText(`v${version}`);
  await until(`the window of version ${version}`, async () => {
    // To connect to a window that is just opening disturbs it: it can stay white.
    if (!(await pages()).some((p) => p.title === NAME)) return false;
    await sleep(3000);
    const browser = await chromium.connectOverCDP(`http://127.0.0.1:${PORT}`, { timeout: 10_000 }).catch(() => undefined);
    page = browser?.contexts()[0]?.pages()[0];
    return page && shown().waitFor({ timeout: 10_000 }).then(() => true, () => false);
  }, 90);
  page.setDefaultTimeout(20_000);
  page.on("pageerror", (e) => wrong.push(e.message));
  // GitHub's computers have no graphics card, which the browser mentions.
  page.on("console", (m) => m.type() === "error" && !/WebGL|GPU/.test(m.text()) && wrong.push(m.text()));
  // Loaded again to hear every complaint.
  await page.reload();
  await shown().waitFor();
}

let pictures = 0;
const picture = (name) => page.screenshot({ path: path.join(PICTURES, `${++pictures}-${name}.jpg`), type: "jpeg", quality: 70 });
/** The whole screen, as a person in front of it sees it. */
function desktop(name) {
  const file = path.resolve(PICTURES, `${++pictures}-${name}.jpg`);
  try {
    run("powershell", "-NoProfile", "-Command", `
      Add-Type -AssemblyName System.Drawing, System.Windows.Forms
      $all = [Windows.Forms.Screen]::PrimaryScreen.Bounds
      $image = New-Object Drawing.Bitmap $all.Width, $all.Height
      [Drawing.Graphics]::FromImage($image).CopyFromScreen($all.Location, [Drawing.Point]::Empty, $all.Size)
      $image.Save('${file}', [Drawing.Imaging.ImageFormat]::Jpeg)`);
  } catch (e) {
    say(`No picture of the whole screen: ${e.message}`);
  }
}
const button = (name, where = page) => where.getByRole("button", { name, exact: true });
/** GitHub's computers have a small screen. What stops the machine has to be on it all the same. */
async function stopIsThere() {
  const { width, height } = await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
  const at = await button("Stop").boundingBox();
  assert(at && at.x >= 0 && at.y >= 0 && at.x + at.width <= width && at.y + at.height <= height, `Stop is off the window (${width} x ${height})`);
  return `${width} x ${height}`;
}
/** Waits until the machine's state, at the top of the window, is this one. */
const state = (name) => page.locator(".conn button", { hasText: new RegExp(`^${name}`) }).waitFor();

/** Presses "Check for update" in Settings, and gives what it says there then. */
async function askForUpdate() {
  await button("Settings").click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  const asked = () => page.evaluate(() => window.__TAURI_INTERNALS__.invoke("call", { cmd: "update_poll", args: {} })).then((u) => u.checkedMs);
  const before = await asked();
  await button("Check for update", settings).click();
  await until("GitHub's answer", async () => (await asked()) > before, 60);
  // The screen looks once a second how it stands.
  await sleep(1500);
  return settings.locator("section", { hasText: "Version" }).locator(".hint").first().innerText();
}

// ------------------------------------------------------------------ the window

/** The mouse and a finger, as Windows gets them from a person (hand.ps1). Gives what takes the orders. */
async function aHand() {
  const child = spawn("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path.join(import.meta.dirname, "hand.ps1"), NAME.toLowerCase()], { stdio: ["pipe", "pipe", "inherit"] });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  const answer = async () => {
    const { value } = await lines.next();
    assert(value, "hand.ps1 has stopped");
    return JSON.parse(value);
  };
  assert((await answer()).touch, "This Windows takes no finger");
  return async (...order) => {
    child.stdin.write(`${order.join(" ")}\n`);
    const said = await answer();
    assert(!said.wrong, `${order.join(" ")}: ${said.wrong}`);
    return said;
  };
}

/** Minimize, Maximize or Restore, Close. */
const titleButton = (name) => button(name, page.getByRole("group", { name: "Window", exact: true }));

/** Where the middle of something on the page is on the screen. */
async function middle(hand, what) {
  const { x, y, width, height } = await what.boundingBox();
  const { page: at } = await hand("look");
  const scale = await page.evaluate(() => devicePixelRatio);
  return [at.left + (x + width / 2) * scale, at.top + (y + height / 2) * scale].map(Math.round);
}

/** The top bar is the title bar of the window too, which the program has to do itself then (src-tauri/src/frame.rs).
 *  Pressing a button from inside the page proves nothing here: it is Windows that decides whether the page hears of
 *  a click or a finger at all. */
async function tryWindow(hand) {
  const is = (what, test) => until(what, async () => {
    const now = await hand("look");
    return test(now) && now;
  }, 10);
  /** A place of the bar with nothing to press: past the last of its menus. */
  const free = async () => {
    const [x, y] = await middle(hand, button("Help"));
    return [x + 60, y];
  };
  const near = (a, b) => Math.abs(a - b) <= 12;

  const whole = await is("a window that fills the screen", (w) => w.maximized);
  assert.deepEqual([whole.page.left, whole.page.top], [0, 0], "The page starts in the corner of the screen");

  await page.evaluate(() => addEventListener("pointerdown", (e) => (window.pressedBy = e.pointerType), true));
  await hand("tap", ...(await middle(hand, button("File"))));
  await page.getByRole("menuitem").first().waitFor();
  assert.equal(await page.evaluate(() => window.pressedBy), "touch");
  await page.keyboard.press("Escape");

  await hand("tap", ...(await middle(hand, titleButton("Restore"))));
  await is("a window that is not maximized", (w) => !w.maximized);
  await titleButton("Maximize").waitFor();
  await hand("place", 60, 60, 900, 600);
  let was = await hand("look");
  assert.equal(was.page.top, was.top, "The page reaches the top of the window");
  await picture("window");

  for (const [how, x, y] of [["pull", 50, 30], ["slide", -40, -25]]) {
    const from = await free();
    await hand(how, ...from, from[0] + x, from[1] + y);
    was = await is(`the window to move (${how})`, (w) => near(w.left, was.left + x) && near(w.top, was.top + y));
  }

  await hand("pull", was.page.left + 300, was.top + 2, was.page.left + 300, was.top - 28);
  await is("the window to get taller", (w) => near(w.top, was.top - 30) && w.bottom === was.bottom);

  await hand("twice", ...(await free()));
  await is("a double click to maximize", (w) => w.maximized);
  await hand("twice", ...(await free()));
  await is("a double click to restore", (w) => !w.maximized);

  await hand("click", ...(await middle(hand, titleButton("Minimize"))));
  await is("the window to go", (w) => w.minimized);
  await hand("show", 9);
  await is("the window to come back", (w) => !w.minimized);
  await hand("click", ...(await middle(hand, titleButton("Maximize"))));
  await is("a maximized window", (w) => w.maximized);
}


const soft = async (what, how) => {
  try {
    const r = await how();
    say(`   ok      ${what}${r === undefined ? "" : `: ${typeof r === "string" ? r : JSON.stringify(r)}`}`);
    return true;
  } catch (e) {
    say(`   FAILED  ${what}: ${e.message.split("\n").slice(0, 2).join(" ")}`);
    return false;
  }
};
const listen = () => page.evaluate(() => {
  window.heard = [];
  for (const t of ["pointerdown", "pointerup", "pointercancel", "click", "dblclick", "contextmenu"]) addEventListener(t, (e) => window.heard.push(`${t}:${e.pointerType ?? ""}@${Math.round(e.clientX)},${Math.round(e.clientY)}`), true);
});
const heard = async () => { await sleep(300); return page.evaluate(() => window.heard.splice(0).join(" ") || "nothing"); };
const box = (w) => `${w.left},${w.top}..${w.right},${w.bottom} page ${w.page.left},${w.page.top}..${w.page.right},${w.page.bottom}${w.maximized ? " max" : ""}${w.minimized ? " min" : ""}${w.inFront ? "" : " NOT in front"}`;
const shot = (hand, name) => hand("picture", path.resolve(PICTURES, `${++pictures}-${name}.jpg`));

async function variant(name, hand, also) {
  console.log(`\n=== ${name}`);
  const program = path.join(folder, EXE);
  spawn(program, { detached: true, stdio: "ignore", env: { ...process.env, ...(name === "tauri" ? { TRY_FRAME: "tauri" } : {}) } }).unref();
  await look(version);
  const first = page.getByRole("dialog", { name: "Set up your machine" });
  if (await first.isVisible()) { await first.getByLabel("Which one").selectOption({ label: "Another GRBL router" }); await button("Done", first).click(); }
  // What lies over it: Windows asks about privacy at the first start of a computer.
  for (let i = 0; i < 6; i++) {
    const w = await hand("look");
    const over = await hand("there", Math.round((w.page.left + w.page.right) / 2), 300);
    say(`in the middle of the screen: ${JSON.stringify(over)}`);
    if (new RegExp(NAME, "i").test(over.program) || /msedgewebview2/.test(over.program)) break;
    await soft(`close ${over.program}`, async () => { run("taskkill", "/F", "/IM", `${over.program}.exe`); await sleep(1500); });
    await hand("show", 6); await hand("show", 9); await hand("show", 3); await sleep(800);
  }
  await listen();
  const free = async () => { const [x, y] = await middle(hand, button("Help")); return [x + 60, y]; };
  const seen = async (what, at) => soft(`there: ${what} ${at}`, () => hand("there", ...at));
  await soft("at the start", async () => box(await hand("look")));
  await seen("free place", await free());
  await seen("File", await middle(hand, button("File")));
  await seen("Close", await middle(hand, titleButton("Close")));
  await seen("Tools", await middle(hand, page.getByRole("tab", { name: /^Tools/ })));
  await soft("finger on File", async () => { await hand("tap", ...(await middle(hand, button("File")))); const h = await heard(); return `${h} | menu ${await page.getByRole("menuitem").count() > 0}`; });
  await page.keyboard.press("Escape");
  await soft("mouse on File", async () => { await hand("click", ...(await middle(hand, button("File")))); const h = await heard(); return `${h} | menu ${await page.getByRole("menuitem").count() > 0}`; });
  await page.keyboard.press("Escape");
  await soft("finger on the tab Tools", async () => { await hand("tap", ...(await middle(hand, page.getByRole("tab", { name: /^Tools/ })))); return heard(); });
  await soft("finger on Restore", async () => { await hand("tap", ...(await middle(hand, titleButton("Restore")))); const h = await heard(); await sleep(700); return `${h} | ${box(await hand("look"))}`; });
  if ((await hand("look")).maximized) await hand("show", 9);
  await hand("place", 60, 60, 900, 600); await sleep(500);
  await soft("placed at 60,60 900x600", async () => box(await hand("look")));
  await soft("the page's size", () => page.evaluate(() => `${innerWidth}x${innerHeight} scale ${devicePixelRatio}`));
  { const w = await hand("look"); for (const y of [0, 1, 3, 6]) await seen(`${y} px under the top edge`, [w.page.left + 300, w.top + y]); await seen("left edge", [w.left + 3, w.top + 300]); await seen("bottom edge", [w.left + 300, w.bottom - 3]); }
  const move = (how, dx, dy) => soft(`${how} by ${dx},${dy}`, async () => { const was = await hand("look"); const [x, y] = await free(); await hand(how, x, y, x + dx, y + dy); await sleep(400); const now = await hand("look"); return `moved ${now.left - was.left},${now.top - was.top}; heard ${await heard()}${now.maximized ? " MAX" : ""}`; });
  await move("pull", 50, 30);
  await move("slide", -40, -25);
  await move("slide", 30, 40);
  await soft("top edge up by 30", async () => { const was = await hand("look"); await hand("pull", was.page.left + 300, was.top + 2, was.page.left + 300, was.top - 28); await sleep(400); const now = await hand("look"); return `top ${now.top - was.top}, bottom ${now.bottom - was.bottom}, width ${now.right - now.left - was.right + was.left}`; });
  await soft("left edge by -20", async () => { const was = await hand("look"); const y = was.top + 300; await hand("pull", was.left + 3, y, was.left - 17, y); await sleep(400); const now = await hand("look"); return `left ${now.left - was.left}, right ${now.right - was.right}`; });
  const twice = (how) => soft(`${how} on the bar`, async () => { const at = await free(); if (how === "two taps") { await hand("tap", ...at); await hand("tap", ...at); } else await hand("twice", ...at); await sleep(900); return `${box(await hand("look"))}; heard ${await heard()}`; });
  await twice("double click"); await twice("double click");
  if ((await hand("look")).maximized) await hand("show", 9);
  await twice("two taps"); await sleep(500);
  if ((await hand("look")).maximized) await hand("show", 9);
  await soft("mouse on Minimize", async () => { await hand("click", ...(await middle(hand, titleButton("Minimize")))); await sleep(700); return box(await hand("look")); });
  await hand("show", 9); await sleep(500);
  await soft("mouse on Maximize", async () => { await hand("click", ...(await middle(hand, titleButton("Maximize")))); await sleep(700); return box(await hand("look")); });
  await shot(hand, `${name}-max`);
  await soft("a dialog open: finger on the bar's left end moves it", async () => { await hand("show", 9); await sleep(300); await hand("place", 60, 60, 900, 600); await button("Settings").click(); await sleep(400); const was = await hand("look"); const x = was.page.left + 60, y = was.top + 20; await hand("slide", x, y, x + 30, y + 30); await sleep(400); const now = await hand("look"); return `moved ${now.left - was.left},${now.top - was.top}`; });
  await shot(hand, `${name}-dialog`);
  await page.keyboard.press("Escape");
  if (also) await also();
  await soft("finger on Close", async () => { await hand("tap", ...(await middle(hand, titleButton("Close")))); await until("the program to close", () => open(EXE).length === 0, 10); });
  if (open(EXE).length) run("taskkill", "/F", "/IM", EXE);
  await until("the program to close", () => open(EXE).length === 0);
  await sleep(1500);
}

fs.mkdirSync(PICTURES, { recursive: true });
try {
  run(setup, "/S");
  say("installed");
  run("reg", "add", "HKLM\\Software\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments", "/v", EXE, "/d", `--remote-debugging-port=${PORT} --disable-backgrounding-occluded-windows`, "/f");
  const hand = await aHand();
  say("the hand is ready");
  await soft("before", () => hand("there", 500, 300));
  for (const [name, also] of [["tauri"], ["ours", async () => {
    await soft("the check as it stays: tryWindow", async () => { if (!(await hand("look")).maximized) await hand("show", 3); await sleep(500); await tryWindow(hand); });
    await hand("show", 9); await hand("place", 60, 60, 900, 600); await sleep(500);
    await shot(hand, "ours-window");
    await soft("round corners", async () => {
      run("reg", "add", "HKLM\\SOFTWARE\\Microsoft\\Windows\\Dwm", "/v", "ForceEffectMode", "/t", "REG_DWORD", "/d", "2", "/f");
      run("taskkill", "/F", "/IM", "dwm.exe"); await sleep(6000);
      await hand("show", 6); await hand("show", 9); await sleep(1500);
      await shot(hand, "ours-round");
      return box(await hand("look"));
    });
  }]]) await variant(name, hand, also).catch((e) => { say(`${name} stopped: ${e.stack}`); run("taskkill", "/F", "/IM", EXE); });
  say(`complaints of the page: ${wrong.join(" | ") || "none"}`);
} catch (e) {
  say(`STOPPED: ${e.stack}`);
}
process.exit(0);
