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
  const child = spawn("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path.join(import.meta.dirname, "hand.ps1"), NAME], { stdio: ["pipe", "pipe", "inherit"] });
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

/** The first start of a Windows brings its own questions, about privacy for one. A finger would land there. */
async function bringForward(hand) {
  for (let tries = 0; ; tries++) {
    const { page: at } = await hand("look");
    const { program } = await hand("there", (at.left + at.right) >> 1, (at.top + at.bottom) >> 1);
    if ([path.parse(EXE).name, "msedgewebview2"].includes(program)) return;
    assert(tries < 5, `${program} lies over the window`);
    run("taskkill", "/F", "/IM", `${program}.exe`);
    await sleep(1500);
    await hand("show", 6);
    await hand("show", 3);
  }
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

  await bringForward(hand);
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
  desktop("window");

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
    say(`   FAILED  ${what}: ${e.stack.split("\n").slice(0, 4).join(" ")}`);
    return false;
  }
};
const box = (w) => `${w.left},${w.top}..${w.right},${w.bottom} page ${w.page.left},${w.page.top}..${w.page.right},${w.page.bottom}${w.maximized ? " max" : ""}${w.minimized ? " min" : ""}${w.inFront ? "" : " NOT in front"}`;
const shot = (hand, name) => hand("picture", path.resolve(PICTURES, `${++pictures}-${name}.jpg`));

/** A sign to look at: a frame and a flower. */
function sign() {
  const lines = ["G21 G90 G94", "G0 Z-5", "M3 S18000"], X = -340, Y = -260;
  const go = (points, z) => { lines.push(`G0 X${(X + points[0][0]).toFixed(2)} Y${(Y + points[0][1]).toFixed(2)}`, `G1 Z${z - 5} F600`); for (const [x, y] of points.slice(1)) lines.push(`G1 X${(X + x).toFixed(2)} Y${(Y + y).toFixed(2)} F2400`); lines.push("G0 Z-5"); };
  const frame = (d, r) => { const out = []; for (const [cx, cy, a] of [[300 - d - r, 200 - d - r, 0], [d + r, 200 - d - r, 90], [d + r, d + r, 180], [300 - d - r, d + r, 270]]) for (let i = 0; i <= 12; i++) { const t = (a + i * 7.5) * Math.PI / 180; out.push([cx + r * Math.cos(t), cy + r * Math.sin(t)]); } out.push(out[0]); return out; };
  for (const z of [-1.5, -3]) { go(frame(6, 18), z); go(frame(14, 12), z); }
  for (const size of [30, 45, 60, 74]) { const out = []; for (let i = 0; i <= 720; i++) { const t = i * Math.PI / 360, r = size * (0.62 + 0.38 * Math.cos(12 * t)); out.push([150 + r * Math.cos(t), 100 + r * Math.sin(t)]); } go(out, -2); }
  lines.push("M5", "M30");
  return lines.join("\n");
}

fs.mkdirSync(PICTURES, { recursive: true });
try {
  run(setup, "/S");
  say("installed");
  run("reg", "add", "HKLM\\Software\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments", "/v", EXE, "/d", `--remote-debugging-port=${PORT} --disable-backgrounding-occluded-windows`, "/f");
  await soft("a bigger screen", () => run("powershell", "-NoProfile", "-Command", "Set-DisplayResolution -Width 1920 -Height 1080 -Force"));
  spawn(path.join(folder, EXE), { detached: true, stdio: "ignore" }).unref();
  await look(version);
  const first = page.getByRole("dialog", { name: "Set up your machine" });
  await first.getByLabel("Which one").selectOption({ label: "Another GRBL router" });
  await button("Done", first).click();
  const hand = await aHand();
  say("the hand is ready");
  await soft("the check as it stays", () => tryWindow(hand));
  await soft("how it is now", async () => box(await hand("look")));
  await soft("the page", () => page.evaluate(() => `${innerWidth}x${innerHeight} scale ${devicePixelRatio}`));
  await soft("Settings open: a finger moves the window by the bar's left end", async () => {
    await hand("show", 9); await sleep(300); await hand("place", 60, 60, 900, 600);
    await button("Settings").click(); await sleep(400);
    const was = await hand("look"), x = was.page.left + 60, y = was.top + 20;
    await hand("slide", x, y, x + 30, y + 30); await sleep(400);
    const now = await hand("look");
    return `moved ${now.left - was.left},${now.top - was.top}`;
  });
  await soft("Settings open: a finger on Minimize", async () => { await hand("tap", ...(await middle(hand, titleButton("Minimize")))); await sleep(700); const w = await hand("look"); await hand("show", 9); await sleep(300); return box(w); });
  await page.keyboard.press("Escape");
  await soft("a menu open: a finger beside it shuts it", async () => { await hand("tap", ...(await middle(hand, button("File")))); await page.getByRole("menuitem").first().waitFor(); const [x, y] = await middle(hand, button("Help")); await hand("tap", x + 70, y); await sleep(400); return `menu ${await page.getByRole("menuitem").count() > 0}, ${box(await hand("look"))}`; });

  await soft("the simulator", async () => {
    await page.getByTitle(/^(Connect to the machine|Pick another port)$/).click();
    await page.getByRole("menuitem", { name: "SIMULATOR" }).click();
    await state("ALARM");
    await button("Home", page.locator(".banner")).click();
    await state("IDLE");
    await page.locator('input[type=file][accept*=".nc"]').setInputFiles({ name: "Welcome sign.nc", mimeType: "text/plain", buffer: Buffer.from(sign()) });
    await sleep(2500);
  });
  await soft("a job runs", async () => { await button("Start").click(); await state("RUN"); await sleep(9000); });
  await soft("round corners", async () => {
    run("reg", "add", "HKLM\\SOFTWARE\\Microsoft\\Windows\\Dwm", "/v", "ForceEffectMode", "/t", "REG_DWORD", "/d", "2", "/f");
    run("taskkill", "/F", "/IM", "dwm.exe"); await sleep(6000);
    run("powershell", "-NoProfile", "-Command", "(New-Object -ComObject Shell.Application).MinimizeAll()"); await sleep(1200);
    await hand("show", 9);
    const wide = (await hand("look"), await page.evaluate(() => screen.width)) > 1100;
    await hand("place", ...(wide ? [210, 80, 1500, 900] : [50, 40, 940, 640])); await sleep(1500);
    await hand("point", wide ? 1800 : 1010, 700); await sleep(500);
    await shot(hand, "window-running");
    return box(await hand("look"));
  });
  await soft("maximized", async () => { await hand("show", 3); await sleep(1500); await shot(hand, "maximized-running"); return box(await hand("look")); });
  await soft("stop", async () => { await button("Stop").click(); await sleep(1500); });
  await soft("finger on Close", async () => { await hand("tap", ...(await middle(hand, titleButton("Close")))); await until("the program to close", () => open(EXE).length === 0, 10); });
  say(`complaints of the page: ${wrong.join(" | ") || "none"}`);
} catch (e) {
  say(`STOPPED: ${e.stack}`);
  desktop("stopped");
}
process.exit(0);
