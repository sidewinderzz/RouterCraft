# How RouterCraft is built

This is the guide for people who change the code. How to use RouterCraft is in [MANUAL.md](MANUAL.md), and
how to write a tool without touching the program is in [PLUGINS.md](PLUGINS.md).

Every source file starts with a few lines on what it does and why. This page covers what you can't
see from one file: how the parts fit, what goes over the wire, and the rules that keep a machine
from being driven somewhere it shouldn't go.

1. [The parts](#the-parts)
2. [Commands and events](#commands-and-events)
3. [Sending G-code](#sending-g-code)
4. [Knowing where the machine is](#knowing-where-the-machine-is)
5. [Zeros, touch plates and bit length](#zeros-touch-plates-and-bit-length)
6. [Jobs](#jobs)
7. [Tools that change a job](#tools-that-change-a-job)
8. [CAM](#cam)
9. [The screen](#the-screen)
10. [Phones, browsers and the Raspberry Pi](#phones-browsers-and-the-raspberry-pi)
11. [The assistant](#the-assistant)
12. [The data folder](#the-data-folder)
13. [The simulator](#the-simulator)
14. [Tests](#tests)
15. [Where to change what](#where-to-change-what)

## The parts

```
crates/gantry-tools/       G-code as text and numbers: analyzer, trace, retract, rotate, leveling,
                           probing sequences, cut simulation, time estimate, plug-ins
crates/gantry-cam/         drawings in (.c2d, DXF, SVG, STEP), toolpaths and G-code out
crates/gantry-core/        the machine: serial link, streaming, travel guard, the commands the screen
                           calls, phone page, assistant
crates/gantry-sim/         a GRBL 1.1 controller in software, for trying things and for the tests
crates/gantry-dev-server/  RouterCraft in a browser: serves the screen and a WebSocket. Also the server on
                           a Raspberry Pi, and the home of the end-to-end tests
src-tauri/                 the desktop program: a window, file dialogs, updates. Built on its own
ui/                        the screen: React and three.js
pi/                        setup of a Raspberry Pi that stays at the machine
tools/simcheck/            a second opinion on toolpaths, written separately in Python
```

`gantry-tools` and `gantry-cam` know nothing about machines or screens. `gantry-core` uses both.
`gantry-sim` uses `gantry-core` for one trait, `Transport`, so a test that needs the simulator and
the core together lives in `gantry-dev-server`. The desktop program and the server are thin: both
hand every command to the same `Api::call`, so they behave the same.

**Units.** Millimeters and mm/min everywhere, in Rust and on the wire. The screen converts for
people who work in inches. A field in other units says so in its name (`_in`).

**Axes.** X to the right, Y to the back, Z up. A CAM job has its zero at the lower left corner of the
stock, on top.

## Commands and events

The screen makes calls and listens to events. Both look the same in the desktop program and in a
browser.

- **Desktop:** `invoke("call", { cmd, args })`, and `listen("gantry", …)` for events.
- **Browser:** a WebSocket at `/ws` on the server the page came from. A call is
  `{"id": 1, "cmd": "…", "args": {}, "beat": 1234}`, the answer `{"id": 1, "ok": …}` or
  `{"id": 1, "err": "…"}`, an event `{"event": {…}}`.

An error is a sentence for the user. Calls run on a pool of threads and can overtake each other, so
anything that has to happen in order is one command, not two.

**Late presses.** When a network link sticks for a few seconds, everything pressed meanwhile arrives
at once when it comes back. The server therefore sends `{"beat": ms}` every half second, and a screen
returns the last one with each call. A call that can move something is refused when its beat is more
than 2.5 s old. Reading, saving and stopping always go through. The list of what is harmless is in
`late.rs` and in `ui/src/api/late.ts`, and a test compares the two. A command that isn't on the list
counts as one that can move something.

**Screens on other computers** go through `Api::call_remote`, which leaves out what only makes sense
on the computer itself: opening a file by its path, saving to a path, and the settings that name a
program to run.

### Events

| type | what it carries |
|---|---|
| `connection` | `state` (disconnected, connecting, connected), `port`, `firmware`, `error` |
| `status` | the controller's state (`Idle`, `Run`, `Hold`, `Jog`, `Alarm`, `Home`, `Check`, `Door`, `Sleep`, `Tool`) and `sub_state`, `mpos`, `wpos`, `wco`, `feed`, `spindle`, `ov` (feed, rapid and spindle percent), `pins`, `buffer` |
| `console` | one line for the console: `kind` (sent, recv, ok, error, alarm, msg, info) and `text`. `sent` is only for lines the user sent |
| `job` | see [Jobs](#jobs) |
| `settings` | `values`: every `$` setting by its name, `$` included |
| `offsets` | G54 to G59, G28, G30, G92, TLO, PRB |
| `modal` | the `$G` line, the active work offset and the units |
| `safety` | see [Knowing where the machine is](#knowing-where-the-machine-is) |
| `alarm` | `code` and what it means |
| `probe` | the machine position of a touch, and whether it touched |
| `bore` | the stock corner found by a probe that sets no zero (Square to stock) |
| `job_loaded` | `analysis` of the job now loaded |
| `toast` | a short note: `level` (info, warn, error) and `text` |
| `prefs` | settings that were changed, and by which screen |
| `cam_saved` | a CAM job was saved (`file`, `stamp`) or deleted (an empty `stamp`) |
| `agent` | a line in the assistant's chat |
| `c2d` | a Carbide Create file in the watched folder is being read |
| `closing` | the desktop program closes in a moment: save now |

`get_state` answers the last event of each kind, without its `type`, plus the analysis of the loaded
job. A screen that opens late catches up with that one call.

### Commands

The full list is the `match` in `Api::call` (`crates/gantry-core/src/api.rs`). Most answer nothing.

| group | commands |
|---|---|
| Connection | `list_ports` (ends with `SIMULATOR`), `connect {port, baud}`, `disconnect`, `refresh {what}`, `get_state`, `build_info` |
| Lines | `send_line {line}`, `send_lines {lines, label}`, `realtime {op}`, `home`, `unlock`, `halt`, `set_setting {key, value}` |
| Moving | `jog`, `jog_stop`, `jog_alive`, `jog_to`, `jog_floor`, `jog_floor_ok`, `goto_zero`, `move_xy`, `move_machine_xy`, `set_zero {axes, value?}`, `set_wcs` |
| Job | `load_job {name, text}`, `open_path`, `get_job`, `job_text`, `job_start {from_line?, confirm_hits?, confirm_laser?, bit_ready?}`, `job_check`, `job_pause {spindle_off?}`, `job_resume`, `job_free_to_jog`, `job_stop {moves_first?}`, `job_unload`, `job_origin`, `job_restore`, `job_export`, `live_list`, `live_set` |
| After a stop | `resume_info`, `resume_load`, `resume_clear`, `recover_dismiss` |
| Tools | `tools_list`, `tool_run {id, inputs}`, `bitsetter_state`, `screws_list`, `screws_set`, `level_*`, `calib_*` |
| CAM | `cam_open`, `cam_open_bytes`, `cam_generate {job, load}`, `cam_simulate`, `cam_jobs_list`, `cam_job_save`, `cam_job_open`, `cam_job_delete`, `cam_offset`, `cam_boolean`, `cam_fonts`, `cam_text`, `cam_last`, `cam_save_last`, `stock_paint_step`, `c2d_open_bytes`, `c2d_watch` |
| Kept lists | `prefs_get`, `prefs_patch {patch, from}`, `macros_*`, `macro_run {name}`, `toollib_*`, `joblog_*`, `fw_backup`, `fw_backups`, `fw_backup_get` |
| Phone, assistant | `pendant_*`, `agent_*` |

The desktop program answers a few more itself (`src-tauri/src/main.rs`): `read_files`,
`project_file_open`, `project_file_save`, `open_link`, `open_data_folder`, `build_info` and `update_*`.

Settings are saved with `prefs_patch`, which writes only the keys that changed, so two screens don't
undo each other's changes.

## Sending G-code

One thread owns the serial link (`machine.rs`). Everything that goes to the controller goes through
it, so there is one place that counts bytes.

- **Buffer.** GRBL has 128 bytes for received lines. RouterCraft keeps at most 127 on the way and frees a
  line's bytes when its `ok` or `error` comes back. Realtime bytes don't count.
- **Cleaning.** Comments, spaces, blank lines and `%` lines are dropped and letters go upper case
  (`gantry_tools::gcode::clean_line`, the one cleaner that the streamer, the analyzer and the guard
  share). A line over 79 characters after that is refused when the job is loaded.
- **Not sent.** `T` words and `M6`. A line with M6 pauses the job for a bit change once everything
  before it is done. `M0` and `M1` pause too.
- **An error** in a job stops the sending, holds the machine and says which line it was.
- **An alarm** or a lost link ends the job. If the link comes back by itself within a minute the port
  is opened again, and nothing moves.
- **Saving a zero** (`G10`, `G28.1`, `G30.1`) or a `$` setting makes the controller deaf for some
  milliseconds. Such a line goes out alone, when the machine stands still, and is left out of a
  check, which would save it for real.
- **Jogs** wait for nothing behind them. A held jog has to be confirmed by `jog_alive`, and stops
  300 ms after the last one. Jog cancel (0x85) is never sent while a line is unanswered, because some
  controllers throw that line away. When an `ok` never comes, the line that is safe to repeat is
  sent again, and RouterCraft says so.
- **Homing** counts as moving from the moment `$H` goes out: GRBL answers nothing while it homes.
- **After a limit** (alarm 1 or 2) GRBL listens to nothing but a reset. Unlock and Home send one
  first.
- **`halt`** stops whatever moves, with or without a job.

The controller is asked where it is five times a second, ten times during a job, and faster while it
is being stopped.

## Knowing where the machine is

**Homed.** `$H` sets it. Connecting, a restart of the controller, and the alarms that lose the
position clear it.

**The travel guard** (`guard.rs`) reads every line on its way out: jobs, macros, plug-ins, jogs and
typed lines. It follows units, G90/G91, planes, arcs and work offsets, works out where each move ends
in machine coordinates, and compares that with the travel from `$130` to `$132`, which can be made
smaller in Settings. A lift past the top is made shorter, a probe past the end is made shorter, and
any other move that leaves the travel is refused with the reason. When it can't know where a move
ends, the line waits until the machine stands still. A job is run through a copy of the guard before
it starts.

**Machines that can't home** (`$22=0`) have no machine coordinates to trust. There the guard can't
check travel. A lift to a fixed machine height becomes a lift above the work: as high as the loaded
file goes by itself, or 10 mm above everything it names when it never moves around up there
(`clear_height` in `job.rs`). Moves to a machine position (`G53` in X or Y, `G28`, `G30`) are
refused. If somebody sets the machine to its corner by hand before switching it on, *I set machine
zero by hand* in Machine setup says so, and its machine coordinates count.

**Saved spots.** Marked screws, the height map and other spots are kept in machine coordinates. They
are only worth something as long as those mean the same. The `safety` event has a `place` for that:
`null` when positions count from the home switches, so homing brings them back, and otherwise a name
that changes when the controller restarts. A spot saves the `place` it was marked in, and
`Snapshot::knows` (in the screen: `stillThere`) says whether it still holds.

The `safety` event also has `homed`, `no_home`, the travel as `range` (lowest and highest machine
position per axis), `home_low` (axes that home at their low end), `zero_stale` (axes that need a new
zero after a restart on a machine that can't home), and `recover` (where the machine was when the
controller restarted).

## Zeros, touch plates and bit length

Probing is plain G-code from `gantry-tools/src/probe.rs`. Right after the slow touch comes
`G10 L20`, so the controller works out the zero itself from where it stopped.

- **What the machine has** comes from Machine setup (`setup.rs`): a corner plate with a bore (like
  the BitZero V2), a flat plate, or none, and whether there is a bit length sensor and where it is.
  Until somebody has said so there are no probe buttons, because a wrong plate height ruins a job.
- **The plate check.** Before a probe the plate is held to the bit once, and the controller has to
  see it. An unplugged plate would otherwise mean a bit driven into it. It can be switched off, and
  a user can skip it.
- **The bit length sensor.** The only number kept is the machine Z where the last bit touched
  (`bitsetter.json`). After a change the new bit is measured and Z zero moves by the difference.
  While a bit is over the sensor, no move but a lift is let through. The search goes slowly enough
  that a much longer bit does no harm.
- **Corners.** The zero can be set at any corner of the stock. The screen works out what X and Y are
  there, so X0 Y0 stays where the job has it.

## Jobs

States: `none`, `loaded`, `running`, `paused`, `hold` (the controller held by itself, or its own
button was pressed), `tool_change`, `error_paused`, `done`, `stopped`. A check in the controller's
`$C` mode goes through the same states with `check_mode: true`. A pause with `free: true` lets the
user jog, and Resume first goes back to where it stopped.

**Before a start** the machine has to be idle, homed if it can (a setting can turn that off), and the
job inside the travel. The backend refuses a job that comes too close to a marked screw (`confirm_hits`) and a router job on a
controller in laser mode (`confirm_laser`) until the user says yes.

**Bit changes.** At an M6 the router stops, Z lifts and the machine comes to the front. After the
change the screen offers to measure the bit. Before the next cut RouterCraft puts back what the job
expects: the motion mode, the spindle and the height.

**Starting from a line** replays what the lines before it had set up (units, offsets, plane, feed,
spindle), lifts, moves over the spot, starts the spindle, goes down and carries on. It is refused
where the state can't be known.

**Picking up after a crash.** A start puts a copy of the file aside, and while the job runs its place
goes into `resume.json` every two seconds. The next time RouterCraft is opened it offers to carry on from
the nearest safe line, or from the bit change if it stopped at one.

**Time left** follows GRBL's planner (`estimate.rs`): speeds and accelerations per axis, junction
deviation and 15 moves of look-ahead, corrected by how the run goes.

The analysis of a job has its `bounds`, `segs` (lines for the 3D view, six numbers each), `kinds`
(0 rapid, 1 feed, 2 arc), `line_of_seg`, `bits` (each bit with the line where it goes in),
`warnings`, and `notes` from the CAM. A move from a position the file doesn't tell is not drawn,
rather than guessed.

## Tools that change a job

`tools_list` gives the built-in tools and the plug-ins with their inputs, and the screen draws a form
from that. `tool_run` answers `{message, warnings, job | gcode | data}`. A tool either makes a changed
copy of the job, or makes G-code that is shown first, or only checks.

The rule they share: **a tool that can't know the answer refuses.** Lowering retracts needs to know
where the top of the stock is. A file with moves in G91, a change of units or a second zero is turned
away with the reason, not half changed.

- **Trace** (`trace.rs`, `perimeter.rs`): the job in the air with the spindle off, or a lap around
  what it cuts. The hover height counts from the top of the stock.
- **Height map** (`autolevel.rs`, `level.rs`): a grid of touches, then every cut follows the
  surface. Rapids ride over the high spots. The result is checked against the original, cut by cut,
  before it is handed back.
- **Cut preview** (`heightmap.rs`, `cutsim.rs`): the real shape of each bit cut into a grid. The
  depths go to the screen as 16 bit numbers in tiles, and only the part that changed is sent again.
- **Live filters** (`live.rs`): change job lines as they are sent, for example the retract height.
  The guard still sees the changed line.
- **Plug-ins** (`plugins.rs`): Rhai scripts without files, network or `eval`, and with limits on time
  and memory.

## CAM

A job is JSON (`gantry-cam/src/job.rs`): stock, shapes and toolpaths (`ops`). The screen owns it, saves
it as a `.gcam` file, and sends the whole of it to `cam_generate`. Toolpaths use Carbide Create's names
for their settings, so toolpaths from a .c2d and RouterCraft's own go through the same code.

- **Drawings** are untrusted. Numbers that aren't numbers, huge sizes and broken lines are skipped or
  refused with a note, and pictures named in an SVG are never opened.
- **Offsets** (`geom.rs`) come from a library that returns a wrong loop now and then. Each one is
  checked against the outline and made again another way if it fails, and a toolpath that can't be
  made right is reported, not guessed.
- **Last look.** Before G-code is handed out, it is checked that no sideways rapid is below the
  retract height.
- **What can go wrong is said.** `cam_generate` answers one entry per toolpath, in the job's order,
  with `status` (`made`, `off`, `skipped`, `failed`) and a `note`, and `notes` for the job.
- **Feeds from the library** (`speeds_lib: true`) are looked up when the G-code is made, by bit and
  material. `ui/src/cam/feeds.ts` and the assistant's `resolved()` do the same thing.
- **Two screens on one job.** Every saved version has a stamp. A save says which one it started from,
  and goes into a file of its own when somebody else saved in between (`camjobs.rs`, `cam/saver.ts`).
- **Sketches** (`ui/src/cam/sketch/`): points, lines, arcs and constraints, solved in the browser. The
  closed outlines become ordinary shapes. The solver changes whatever it may to make every constraint
  true, so an edit that takes a point away (a rounded corner, a trimmed line) has to leave the
  constraints with what is left of the lines, or the part changes size. `keepEqual` in `core.ts` does
  that. A shape dragged on the page goes through `follow` in `sync.ts`, which moves it as one piece or
  says what holds it.
- **STEP** (`step.rs`) is read without a solid modeler. It finds what can be cut from above: the
  outline, openings, flat floors and drilled holes, and it lists what it left out.

## The screen

- `api/backend.ts` picks how to reach RouterCraft: the desktop program, the WebSocket, or a fake machine
  in the browser (`?mock`). `api/useMachine.ts` keeps the last event of each kind.
- `settings.ts` has every setting with its default and what may stand in a saved file. **When you
  change a default, think of installs that rely on the old one:** `ONE_MACHINE` there and
  `setup::upgrade` in Rust fill in what an old install never wrote down, and a test compares them.
- `keys.ts` decides what the stop and pause keys do. Space never presses a focused button on the
  Machine page.
- `machines.ts` lists the machines Machine setup offers.
- `viewer/` is the 3D view, `cam/` the CAM page, `components/` everything else. `viewer/pick.ts` says
  which spot of the machine a click means: the one that is seen there, on the board or on the bed.
- The layout has to work without scrolling at 1280 x 720, and the phone page at 320 x 480.
  From 900 x 560 on, every control has to be in reach; the side columns may scroll there. A narrower
  screen, such as an upright tablet, shows the whole page smaller (`ui/src/small-screen.ts`).
- Colors come from the theme (`theme.ts`), never from the component. Text has at least 4.5:1
  contrast in every theme.

Code that decides something is kept in plain `.ts` files without React, so `npm test` can run it
under Node.

## Phones, browsers and the Raspberry Pi

**The phone page** (`pendant.rs`, `pendant.html`) is a small web server of its own on port 8096. It is
off until it is switched on, answers only addresses on the local network, and needs a code from
RouterCraft's screen. It can jog, zero, probe and run the user's macros while no job runs, and pause,
resume and stop a job. It can't start one. A held jog stops 200 ms after the phone was last heard.

**The browser server** (`gantry-dev-server`) answers only the computer it runs on, unless `--auth
<file>` (with a password) or `--lan` (without one) is given. A browser says which page a request came
from, and only RouterCraft's own page is let in, so a website can't reach through to the machine
(`access.rs`). Wrong passwords lock an address out for longer each time (`auth.rs`). `--help` lists
the options. `GET /status` tells programs on the same computer whether the machine is busy.

**The Raspberry Pi** (`pi/`) runs that server as a service, plus a page to put it on Wi-Fi. See
[pi/README.md](../pi/README.md).

None of this is encrypted. It is made for a network you trust.

## The assistant

Off until it is used. It draws, sets up toolpaths and checks them, with the tools in
`agent/tools.rs`. **None of those moves the machine**, and that has to stay so: there is no jog, zero,
probe or start among them.

It works through a program the user has signed in to (Claude Code, Codex or Gemini), which reaches the
tools through a local MCP server with a random token (`agent/mcp.rs`), or through the Anthropic API
with the user's own key. The programs can read files on the computer and search the web. Their shell
and their tools for writing files are switched off (Codex runs in its read-only sandbox). What the
assistant reads goes to the company that runs the model: the chat, the job, the tool
library, the job log and the pictures attached.

It is told who it helps (`agent/about.md`), the rules of the shop (`agent/shop-rules.md`, changed in the
program) and, for questions about RouterCraft, the user manual (`docs/MANUAL.md`, built in).

## The data folder

On Windows it is `%APPDATA%\com.sidewinderzz.routercraft`, for the browser server the folder given with
`--data`:

| file | what |
|---|---|
| `prefs.json` | settings |
| `macros.json`, `screws.json`, `toollib.json` | macros, marked screws, bits |
| `cam-jobs/*.gcam`, `cam-last.json` | CAM jobs |
| `bitsetter.json`, `heightmap.json` | the last bit measured, the last height map |
| `resume.json`, `resume-job.nc`, `last-position.json` | to carry on after a crash or a restart |
| `joblog.jsonl`, `kinematics.json` | the job log, the controller's speeds for time estimates |
| `backups/firmware-*.json` | saved controller settings |
| `pendant.json` | paired phones |
| `tools/*.rhai` | plug-ins |
| `agent/` | the assistant's chat, pictures, rules and API key |
| `serial-trace.log` | the last few megabytes sent and received |
| `update.json`, `update/`, `update.lock` | what is known about a newer version, its download, and a file that every open RouterCraft holds, because an update closes them all |

`files.rs` writes them so that a power cut leaves either the old file or the new one. The settings and
lists also keep the version before (`.bak`). A file that can't be read is put aside as `.damaged`, the
one before it is used, and the user is told.

**The machine's thread never touches the disk.** A write can take seconds (an SD card that tidies up, a
virus scanner that holds the file), and neither the cut nor Stop may wait for that. What this thread has
to save (the place in a job, the machine's position, the serial log, the job log) it leaves to the disk's
own thread with `files::later`. Code that reads one of these files calls `files::settle` first.

## The simulator

`gantry-sim` answers like GRBL 1.1h: the 128 byte buffer with overflows counted, 15 planner blocks,
delayed `ok`s, status reports, holds, jogs, homing, probing, soft limits, alarms, and the silences
(while homing, after a limit, while saving a setting). It starts in Alarm like a machine that homes.
Pick `SIMULATOR` as the port to use it.

`SimOptions` sets it up for a test: how fast time goes (`speed`), travel, where it homes, what a probe
touches, and faults such as a lost `ok`, a line that is dropped, an error on a chosen line or a cable
that falls out. `SimStatsHandle` counts bytes and presses the probe or a limit switch. In the server a
fresh simulator starts with each connect, like a machine that was switched off and on.

## Tests

```
cargo test --workspace                                  # Rust, with the end-to-end tests
cd ui && npm ci && npx tsc -b && npm test && npm run build
python3 -m unittest discover pi                         # the Raspberry Pi setup page
```

- The end-to-end tests are in `crates/gantry-dev-server/tests/`: the real core against the simulator.
  `safety.rs` and `streaming.rs` are the ones to add to when something about the machine changes. They run
  in real time and take a few minutes. A few of them time things closely and can fail on a very busy
  computer: run the one that failed again by itself (`cargo test -p gantry-dev-server NAME`).
- `gantry-tools/tests/golden.rs` compares three tools with output that was made by separate programs.
- `tools/simcheck/toolpath_check.py JOB.json JOB.nc` replays G-code move by move and compares it with
  the drawing. `cargo run --release -p gantry-cam --example audit` makes the jobs for it.

A bug at the machine starts with a test that fails.

## Where to change what

**A new command:** an arm in `Api::call`. If it only reads, saves or stops, add it to both lists of
harmless commands. Think of whether another computer may call it (`call_remote`).

**A new setting:** `Prefs`, its default and its check in `ui/src/settings.ts`. If the backend reads
it, read it with a default there too.

**A new tool on the Tools tab:** a plug-in, if it only works on G-code. Otherwise `builtin_tools()` in
`gantry-tools/src/tools.rs`, or `toolhost.rs` if it needs the machine.

**Another machine:** an entry in `ui/src/machines.ts`.

**A new toolpath:** `cam.rs` for the path, `lib.rs` to read its settings, `job.rs` if it needs a new
kind of op, `ui/src/cam/model.ts` and `OpsPanel.tsx` for the screen, and a job for the toolpath
checker.

**A line that moves the machine:** send it with `send_lines`, so the guard sees it. There is no other
way out to the controller, and there shouldn't be one.
