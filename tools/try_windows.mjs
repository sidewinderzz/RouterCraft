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
const [setup, nextSetup] = process.argv.slice(2).map((p) => path.resolve(p));
const [version, next] = [setup, nextSetup].map((p) => p.match(/_(\d+\.\d+\.\d+)_/)[1]);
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

/** Puts the window over all others. At its first start Windows opens things of its own, like questions about
 *  privacy, and those still lie over it. A finger would land there, so they are closed. */
async function bringForward(hand) {
  await hand("front");
  for (let tries = 0; ; tries++) {
    const { page: at } = await hand("look");
    const { program, window } = await hand("there", (at.left + at.right) >> 1, (at.top + at.bottom) >> 1);
    if ([path.parse(EXE).name, "msedgewebview2"].includes(program)) return;
    assert(window === "Windows.UI.Core.CoreWindow" && tries < 5, `${program} lies over the window`);
    run("taskkill", "/F", "/IM", `${program}.exe`);
    await sleep(1500);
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

// ------------------------------------------------------------------ the pretend GitHub

/** Answers in place of GitHub, with NEXT as the newest release. Its certificate is like the one of a virus
 *  scanner that looks into web traffic: Windows trusts it, and it names no place to ask whether it was taken
 *  back. */
async function pretendGitHub() {
  const names = ["api.github.com", "github.com", "release-assets.githubusercontent.com"];
  const dir = fs.mkdtempSync(path.join(process.env.RUNNER_TEMP, "hub-"));
  const at = (name) => path.join(dir, name);
  fs.writeFileSync(at("cnf"), `
[req]
distinguished_name = subject
x509_extensions = root
[subject]
[root]
basicConstraints = critical, CA:TRUE
[hub]
subjectAltName = ${names.map((n) => `DNS:${n}`).join(", ")}
extendedKeyUsage = serverAuth
`);
  const request = ["req", "-config", at("cnf"), "-newkey", "rsa:2048", "-nodes"];
  run("openssl", ...request, "-x509", "-days", "2", "-subj", "/CN=Pretend scanner", "-keyout", at("root.key"), "-out", at("root.crt"));
  run("openssl", ...request, "-subj", "/CN=github.com", "-keyout", at("hub.key"), "-out", at("hub.csr"));
  run("openssl", "x509", "-req", "-in", at("hub.csr"), "-CA", at("root.crt"), "-CAkey", at("root.key"), "-CAcreateserial", "-days", "2", "-extfile", at("cnf"), "-extensions", "hub", "-out", at("hub.crt"));
  run("certutil", "-addstore", "-f", "Root", at("root.crt"));

  const file = fs.readFileSync(nextSetup);
  const name = path.basename(nextSetup);
  const sums = `${createHash("sha256").update(file).digest("hex")}  ${name}\n`;
  const files = { [name]: file, "SHA256SUMS.txt": Buffer.from(sums) };
  const download = `/${REPO}/releases/download/v${next}/`;
  const latest = {
    tag_name: `v${next}`,
    body: "- A version to try the updater with",
    assets: Object.entries(files).map(([name, { length }]) => ({ name, size: length, browser_download_url: `https://github.com${download}${name}` })),
  };
  const asked = [];
  const server = https.createServer({ key: fs.readFileSync(at("hub.key")), cert: fs.readFileSync(at("hub.crt")) }, (req, res) => {
    const { host } = req.headers;
    asked.push(`${host}${req.url}`);
    if (host === names[0] && req.url === `/repos/${REPO}/releases/latest`) res.end(JSON.stringify(latest));
    // GitHub sends the question for a file on to another server.
    else if (host === names[1] && req.url.startsWith(download)) res.writeHead(302, { location: `https://${names[2]}/${req.url.slice(download.length)}` }).end();
    else if (host === names[2] && files[req.url.slice(1)]) res.end(files[req.url.slice(1)]);
    else res.writeHead(404).end();
  });
  await new Promise((done, failed) => server.on("error", failed).listen(443, "127.0.0.1", done));
  fs.appendFileSync(hosts, `\r\n${names.map((n) => `127.0.0.1 ${n}`).join("\r\n")}\r\n`);
  run("ipconfig", "/flushdns");
  return asked;
}

// ------------------------------------------------------------------ what a person does

async function tryIt() {
  run(setup, "/S");
  const program = path.join(folder, EXE);
  assert(fs.existsSync(program), `${program} is missing`);
  assert(fs.existsSync(path.join(process.env.APPDATA, "Microsoft/Windows/Start Menu/Programs", `${NAME}.lnk`)), "It isn't in the Start menu");
  // Windows doesn't have this file until some other program brings it.
  assert(!fs.readFileSync(program).includes("VCRUNTIME140"), "It needs Microsoft's C++ package");
  say(`${path.basename(setup)} is installed.`);

  // Every start of the program listens to this, also the one after the update.
  run("reg", "add", "HKLM\\Software\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments", "/v", EXE, "/d", `--remote-debugging-port=${PORT} --disable-backgrounding-occluded-windows`, "/f");
  spawn(program, { detached: true, stdio: "ignore" }).unref();
  await look(version);
  const first = page.getByRole("dialog", { name: "Set up your machine" });
  await first.getByLabel("Which one").selectOption({ label: "Another GRBL router" });
  await picture("first-start");
  await button("Done", first).click();
  say(`Version ${version} is open, and asked which machine it is for.`);

  await page.getByTitle(/^(Connect to the machine|Pick another port)$/).click();
  await page.getByRole("menuitem", { name: "SIMULATOR" }).click();
  await state("ALARM");
  await button("Home", page.locator(".banner")).click();
  await state("IDLE");
  await page.locator('input[type=file][accept*=".nc"]').setInputFiles({ name: "square.nc", mimeType: "text/plain", buffer: Buffer.from(JOB) });
  await button("Start").click();
  await state("RUN");
  const size = await stopIsThere();
  await page.locator(".progress-meta").getByText("100.0%").waitFor();
  await state("IDLE");
  await picture("job-done");
  say(`The simulator is connected, homed, and ran a job, all in a window of ${size}.`);

  const hand = await aHand();
  await tryWindow(hand);
  say("The top bar moves the window, with the mouse and with a finger, and its buttons work.");

  // The real GitHub, with the curl of this Windows. It may be tired of questions from this address.
  const real = await askForUpdate();
  say(`GitHub says: ${real}`);
  assert(!/reach/.test(real), "The program can't reach GitHub");
  await page.keyboard.press("Escape");

  const asked = await pretendGitHub();
  const before = open(EXE);
  await askForUpdate();
  await button(`Update to ${next}`, page.getByRole("dialog", { name: "Settings" })).click();
  const offer = page.getByRole("dialog", { name: `${NAME} ${next} is out` });
  await button("Update now", offer).waitFor();
  await picture("update");
  await button("Update now", offer).click();
  await button("Restart to update", offer).waitFor({ timeout: 60_000 });
  say(`The update to ${next} is downloaded and checked.`);
  await button("Restart to update", offer).click();
  await until("the old version to close", () => !open(EXE).some((n) => before.includes(n)));
  say(`Version ${version} is closed.`);
  await until("the installer to finish", () => open(path.basename(nextSetup)).length === 0, 60);
  say("The installer is done.");
  await look(next);
  await picture("updated");
  desktop("whole-screen");
  assert.equal(open(EXE).length, 1, "Only one is open");
  assert.equal(await page.getByRole("dialog").count(), 0, "It still knows the machine");
  say(`Version ${next} opened by itself, with the settings of ${version}.`);
  assert.match(await askForUpdate(), /This is the newest version/);
  await until("the download to go", () => fs.readdirSync(path.join(data, "update")).length === 0);
  console.log(asked.map((a) => `        asked for ${a}`).join("\n"));

  await page.keyboard.press("Escape");
  await hand("tap", ...(await middle(hand, titleButton("Close"))));
  await until("the program to close", () => open(EXE).length === 0);
  run(path.join(folder, "uninstall.exe"), "/S");
  await until("the program to go", () => !fs.existsSync(program));
  assert(fs.existsSync(path.join(data, "prefs.json")), "The settings stay");
  say("It is uninstalled. The settings are still there.");
  assert.deepEqual(wrong, [], "The window complained");
}

fs.mkdirSync(PICTURES, { recursive: true });
const hostsBefore = fs.readFileSync(hosts);
let failed = 0;
try {
  await tryIt();
} catch (e) {
  failed = 1;
  say(`FAILED: ${e.stack}`);
  console.log(`Open programs: ${[...new Set(run("tasklist", "/FO", "CSV", "/NH").match(/^"[^"]+/gm))].map((p) => p.slice(1)).join(", ")}`);
  console.log(`Its window has: ${(await pages()).map((p) => `"${p.title}" at ${p.url}`).join(", ") || "nothing"}`);
  desktop("failed");
  if (page) {
    console.log(`The window is at ${page.url()}. It complained: ${wrong.join("\n") || "no"}`);
    const says = await page.locator("body").innerText({ timeout: 5_000 }).catch((e) => e.message);
    console.log(`The window says: ${says.replace(/\s+/g, " ")}`);
    await picture("failed").catch(() => {});
  }
} finally {
  // The next steps need the real GitHub.
  fs.writeFileSync(hosts, hostsBefore);
}
process.exit(failed);
