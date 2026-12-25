# Using RouterCraft

RouterCraft runs GRBL routers over USB and has its own CAM. This page goes from the first start to the
things that go wrong. Names in **bold** are what the screen says. To try any of it without a machine,
pick **SIMULATOR** under **Connect**.

1. [Before you cut](#before-you-cut)
2. [First start](#first-start)
3. [The window](#the-window)
4. [Moving the machine](#moving-the-machine)
5. [Setting zero](#setting-zero)
6. [Running a job](#running-a-job)
7. [After a stop, a crash or a restart](#after-a-stop-a-crash-or-a-restart)
8. [The 3D view](#the-3d-view)
9. [The Tools tab](#the-tools-tab)
10. [The CAM page](#the-cam-page)
11. [Macros and plug-ins](#macros-and-plug-ins)
12. [Phone, another computer, Raspberry Pi](#phone-another-computer-raspberry-pi)
13. [The assistant](#the-assistant)
14. [Settings](#settings)
15. [Updates](#updates)
16. [Keys](#keys)
17. [When something goes wrong](#when-something-goes-wrong)

## Before you cut

- Keep the machine's own switch in reach. **Stop** on a screen goes through a program, a computer and
  a cable, on a phone through Wi-Fi as well, and any of them can fail.
- Stay with the machine while it cuts, and wear eye and ear protection.
- Look at a new job in the 3D view first, and run **Trace** to see where it goes with the router off.
- RouterCraft's checks catch many mistakes, not all of them. They only know what you told RouterCraft about the
  machine, the stock and the bits.

## First start

**Set up your machine** opens by itself the first time. Later it is in Settings, on the **Machine**
tab. Say which machine and router you have, whether it has a BitSetter (a bit length sensor), and
which touch plate. Buttons for a sensor or a plate only show up once you said you have one, because a
wrong plate height ruins a job.

Then try the machine out, with nothing clamped down:

1. Plug it in, switch it on and press **Connect**. The arrow beside it lists the ports.
2. If it has home switches, press **Home**. It lifts Z first.
3. Jog a little in every direction. X+ has to go right, Y+ to the back and Z+ up, and a jog of 1 in or
   10 mm has to be that far on a ruler.
4. With a BitSetter: home, jog the bit right above its button and press **Set BitSetter position** in
   Settings, on the **Machine** tab.
5. If the machine reaches less far than its controller thinks, enter the **Real travel** there too.
6. Cut something small in scrap before anything that matters.

**A machine without home switches** works, with less help. It loses its zero whenever its controller
restarts, RouterCraft can't check whether a move leaves the travel, and jobs with moves to fixed machine
positions are refused. RouterCraft doesn't know where the top is either: before a trip across it lifts as
high as the loaded file does by itself, or 10 mm above the work. Keep clamps and screws lower than
that. If you always push the machine to its corner by hand before switching it on, say so with
**I set machine zero by hand** on the Machine tab.

## The window

- **Pages**, on top: **Machine** moves the machine and runs jobs, **CAM** draws and makes toolpaths.
  **Notes** appears while a project zip with notes is open.
- **Menus:** **File** (open a job, Settings), **View** (themes, hide the side panels, **Big view**) and
  **Help** (keyboard shortcuts, which version this is).
- **On the right of the top bar:** the connection, **Machine ▾** (home, unlock, reset the controller),
  the assistant, the phone pendant and Settings.
- **On Windows** the top bar is the window's title bar too. Drag a free place of it to move the window, or
  double-click it to fill the screen.
- **The Machine page** has the position, the jog pad and the macros on the left, the 3D view in the
  middle, the **Job** and **Tools** tabs on the right, and one line of console at the bottom. Click that
  line to open it. Commands typed there go to the controller, through the same checks as a job.

A small **i** beside a word explains it. Point at a button to see what it does.

## Moving the machine

- **Jog pad:** tap for one step, hold to keep moving until you let go. The number in the middle is the
  step: click for the next size, right-click to go back. With Shift a tap is a tenth of a step, and
  holding goes slowly.
- **Keyboard** (switch on the Jog card): arrows move X and Y, Page Up and Page Down move Z.
- **Go to XY0** lifts Z, then goes to X0 Y0 and stays up. The arrow beside it has the corners and the
  center of the stock.
- **Right-click in the 3D view** for **Move here**, **Go to X0 Y0** or a stock corner. They lift Z
  first and never lower it. **Set X/Y zero here** and your macros are in the same menu. Its top line is
  the X and Y of the spot you clicked.
- **Travel guard:** on a homed machine, a move that would leave the travel is refused, and RouterCraft says
  why. That goes for jobs, macros and typed lines too.

## Setting zero

The zero is where the job's X0, Y0 and Z0 are on your board. Most files have it at the lower left
corner, on top of the stock. The big numbers under **Position** count from there, the small ones from the
machine's own zero, the home corner.

**By hand:** jog the bit's center over the corner and press **Zero XY**. Lower the bit until a sheet of
paper just drags under it, and press **Zero** on the Z line.

**On another corner**, when a clamp sits on the first one: on the **Job** tab open **Stock** and pick
the **Zero corner** you can reach. RouterCraft writes in the numbers that belong to that corner, and the job
stays where it was. This needs the size of the stock.

**With a touch plate** (buttons in Macros):

- **Probe Z** sets Z. Put the plate on the stock under the bit.
- **Probe XYZ** (Carbide 3D's BitZero V2) sets all three. Hook the BitZero over the corner and lower the
  bit into its hole without touching it.
- Clip the probe's lead to the bit, router off. Before the first probe RouterCraft asks you to touch the
  plate to the bit once, so that a loose wire is found by hand and not by the bit.
- A BitZero V2 is 15.5 mm high lying flat on the stock and 13 mm hooked over a corner. RouterCraft asks which
  way it sits. The wrong answer makes every cut 2.5 mm too deep or too shallow.

**Bit length with a BitSetter:** set Z zero with the first bit, then press **Measure bit** once. From
then on use **Change bit** whenever you swap: the new bit is measured, and Z zero moves by the
difference in length. Without a BitSetter, set Z zero again after every bit change.

**After switching off:** a machine with home switches gets its zero back when it homes. Without them the
zero is gone, and has to be set again.

## Running a job

1. **Open file**, or drop it on the window: G-code from any CAM with a GRBL post, a Carbide Create
   .c2d, or a zip.
2. **Look it over.** The Job tab shows the size, the time, the feeds, the depth, every bit in order and
   any warnings, also when the job doesn't fit the travel from where zero is now.
3. **Trace** moves the bit around the job in the air with the router off. The arrow picks what it
   follows: all of the cut area, each part, or the stock. **Whole job as a dry run…** is in the same
   menu. **Check** sends the file through the controller without moving, to find lines it won't take.
4. **Start.** RouterCraft asks whether the right bit is in and, with a BitSetter, whether to measure it.
   Router dial numbers are shown for the routers it knows.

**While it runs:**

- **Pause** stops the cut and leaves the router running. **Resume** carries on.
- **Escape** pauses and turns the router off too. Resume starts the router, waits for it to spin up,
  and goes on.
- **Stop** ends the job.
- **Feed**, **Rapid** and **Spindle** change the speeds on the fly. The router's own dial is not
  RouterCraft's to turn.
- **Live adjust** can lower the retracts to save time. It never goes below the top of the stock.

**Bit changes:** at an M6 in the file the router stops, Z goes up and the machine comes to the front.
Put the bit in, then press **Bit is in: measure and resume** with a BitSetter, or set Z zero with the
new bit and press **Resume** without one.

**The router isn't on?** If a file never turns it on, RouterCraft pauses before the first cut and says so.

**Several files:** open them together, or as a zip. They run one after another, in the order of the
numbers in their names (`1-pocket.nc`, `2-profile.nc`), and RouterCraft stops between them for the bit. The
arrows in the list change the order.

**A zip can be a whole project.** `README.md` and other .md files become notes, pictures and PDFs can be
looked at, a `.gcam` opens on the CAM page, and a model named `stock.step` paints the stock. The **i**
beside "No job loaded" has the details, with an example of `project.json`.

**Slide a job** with **Move job**, for example to miss a screw. **Save…** saves the job exactly as it
will run.

## After a stop, a crash or a restart

- **Start from a line:** right-click a cut in the 3D view and pick **Start the job from here**, or drag
  the slider under the view and press **Start from here**. RouterCraft sets the units, the speeds and the
  router as they were at that line, comes down over the spot and carries on. Pick a spot a little before
  where it stopped.
- **After a crash or a power cut** the Job tab says which job didn't finish. **Load it at line …** opens
  it at the right place. Home first, check that the same bit is in, and don't touch the zero.
- **When the controller restarts** (a cable, a power blip, a limit switch), a bar on top says where the
  machine was. **Home**, and it offers to go back there.
- A job never carries on by itself.

## The 3D view

- Drag to turn, right-drag to move, wheel to zoom. **Top**, **3D**, **Front**, **Side** and **Fit** are
  above it.
- The slider underneath runs through the job. **Show ▾** picks what is drawn: colors by depth or by kind
  of move, the rapids, and **Cut stock**, which shows the board as the real bits leave it.
- Marked screws and the height map are drawn as well.

## The Tools tab

**Before a cut**

- **Trace:** height, speed and clearance of the Trace button.
- **Start from a line.**

**Setup**

- **Square to stock:** for a board that lies crooked. Measure two corners and the job is turned to
  match.
- **Screws and clamps:** jog to a screw and press **Mark screw here**, or type where it is. RouterCraft then
  warns before a cut that comes too close.
- **Surface a board:** flattens a board or the spoilboard. Type the size, or jog to its corners and mark
  them. The bit turns around off the board, so it never stops in the wood.
- **Height map:** measures how uneven the board is and bends the cuts to follow it. For engraving and
  V-carving on boards that aren't flat. It measures by itself with foil and a jumper wire, or point by
  point with the plate or a sheet of paper.
- **Faster retracts:** makes a copy of the job that lifts less between cuts.

**Shop**

- **Tool library:** your bits, with feeds for each material. The CAM and the bit questions use it.
- **Job log:** every job that ran, with room for notes. **Export CSV** saves it.
- **Calibrate machine:** checks whether the gantry is square, and corrects the steps per mm.

## The CAM page

It cuts from the top in flat steps (2.5D): outlines, pockets, holes, V-carving, surfacing. It does not
make 3D relief toolpaths.

1. **Import a design** (DXF, SVG, STEP or .c2d), or **New drawing**.
2. **Job setup:** press **Edit** and set the stock's size, the material and the **Retract** height. Zero
   is the lower left corner, on top.
3. **Draw** with the tools on the left: lines, arcs, rectangles, circles, text. They snap to points. Alt
   turns snapping off while you hold it. The **Shape** card sets size, position and depth, and offsets
   or combines shapes. A shape that a dimension holds in place can't be dragged until you change that
   dimension in the sketch.
4. **Toolpaths:** pick shapes and press **Contour**, **Pocket**, **Drill** or **V-carve**, or press
   **Auto** to make toolpaths from the depth of each shape. A toolpath has the pages **Cut**, **Passes**
   and **Tabs**. Feeds come from the tool library unless you type your own.
5. **Tabs** hold a part in place while it is cut free. Set how many **Per shape**, or press **Place
   tabs** and click where you want them. Cut parts out last, after everything inside them.
6. **Preview** shows the board after the cut.
7. **Send to machine** loads it on the Machine page. Nothing moves until you press Start there.

Jobs save themselves. **Saved** opens an older one, and **Job ▾** saves a copy as a .gcam file.

A STEP model is read from above: its outline, openings, flat floors and drilled holes. What can't be cut
that way is listed.

## Macros and plug-ins

A macro is a button that sends lines of G-code. **New macro…** and **Edit macros** are in the menu of the
Macros card. **Import…** reads macros exported from gSender or UGS. Only plain G-code works: lines with
`%` or `[ ]` belong to other programs, and RouterCraft marks macros that have them. **Probe and bit options…**
in the same menu has the corner to probe, the touch speeds and what happens with the bit at a start.

A plug-in is a small script that adds a tool to the Tools tab. [PLUGINS.md](PLUGINS.md) explains how to
write one, or have an AI write one.

## Phone, another computer, Raspberry Pi

**Phone:** press the phone icon, turn it on and scan the code. The phone has to be on the same Wi-Fi. It
can jog, zero, probe and run macros while no job runs, and pause, resume and stop a job. It can't start
one.

**Another computer** can hold the USB cable, for example a Raspberry Pi that stays at the machine
([pi/README.md](../pi/README.md)). In the desktop program pick **Use a RouterCraft server on the network…**
under Connect, or open the server's address in a browser.

Use both only on a network you trust. What goes over it is not encrypted.

## The assistant

The sparkle icon opens it. It draws, imports, makes toolpaths and checks them, looks at the last cut in
the logs, and answers questions about RouterCraft. It can't move the machine: no jogging, zeroing, probing,
homing, changing of controller settings or starting. Look at what it made, and press Start yourself.

It needs an AI program on the computer that you are signed in to (Claude Code, Codex or Gemini), or your
own Anthropic API key. Both are under **Setup** on its card. What it works with goes to the company that
runs the AI: your messages and pictures, the job, the tool library, the logs. If you don't use it, none
of that is sent.

**Shop rules** are notes it reads before every job. Write down what it should always do in your shop.

## Settings

- **App:** the travel guard and homing rules, the baud rate, units, jog steps and speeds, the folder
  Carbide Create saves to (new files in it load by themselves), and **Open folder** for everything RouterCraft
  keeps: settings, jobs, logs, backups, plug-ins.
- **Machine:** what First start asked, the size of the bed, the real travel, and the height for trips.
- **Firmware ($$):** the controller's own settings. Press **Back up** before you change one.
- **Offsets ($#):** the saved zeros, G54 to G59.

Themes are under **View**.

## Updates

The desktop program asks GitHub once a day which version is the newest. When there is a newer one,
**Update to …** shows up at the bottom right. It opens a window with what is new:

- **Update now** downloads it and checks that it is the file that was released. You can keep working.
- On Windows, **Restart to update** then closes RouterCraft, installs the new version and opens it. That has
  to wait while a job runs or the machine moves. Settings, macros and jobs stay as they are.
- On Linux the window shows the command that installs the package. Run it in a terminal, then close
  RouterCraft and open it again.
- **Remind me later** keeps it quiet for three days, **Skip this version** until the one after it.

**Check for update** in **Settings** looks for a new version right away. The switch for the daily look is
there too. A RouterCraft that you built yourself can only open the download page. The Raspberry Pi has
[its own way](../pi/README.md#updating).

## Keys

| key | what it does |
|---|---|
| Escape | During a job: pause, router off. Any other move: stop. On the CAM page it first puts down the tool in your hand |
| Space | Pause or resume the job. The router keeps running |
| F1 | Go to the home corner |
| F2, F3, F4 | Go to the spots you saved |
| F5 | Start the job, after a question |
| F6 | Resume |
| Arrows, Page Up, Page Down | Jog, when **Keyboard** is on. With Shift: slow |
| Ctrl+O | Open a job |
| ? | All keys, to change them and to save spots |

These are for the RouterCraft window when it is in front. None of them is an emergency stop.

## When something goes wrong

**It won't connect.** Close other programs that use the port, such as gSender, UGS or Carbide Motion.
Unplug the USB cable and plug it in again. The speed is 115200 baud on nearly every GRBL board (Settings,
**App**). The controller needs GRBL 1.1 or newer. RouterCraft says so when it finds an older one.

**ALARM.** The controller stopped everything and waits. The bar on top says why.

| alarm | meaning | what to do |
|---|---|---|
| 1 | A limit switch was hit | Home. If it stands on the switch, **Unlock** and jog off it first |
| 2 | A move would have left the travel (soft limit) | Check where zero is, and whether the job fits |
| 3 | A reset during a move | Home, because the position may be off |
| 4, 5 | The probe was touching already, or never touched | Check the clip and the plate, and start closer |
| 6 to 9 | Homing failed | Check the switches and that nothing is in the way |

**Unlock** (under **Machine ▾**) lets the machine move again. If the position was lost, it asks to be
homed before anything but a jog.

**An error during a job** stops it at that line and says what the controller didn't like. The common
ones: 20 (a command GRBL doesn't know, often a wrong post in the CAM), 22 (no feed rate), 33 (a bad arc),
9 (locked by an alarm).

**The cut is too deep or too shallow.** Nearly always Z zero: set with another bit, set on another spot,
or a BitZero that lay flat when RouterCraft took it as hooked on the corner. **Job log** has what ran, and the
assistant's **Last cut** goes through the record of it.

**It moves the wrong distance or the wrong way.** That is in the controller's settings: steps per mm are
`$100` to `$102`, directions `$3`. **Calibrate machine** works out the steps.

**Reporting a problem:** **Help**, **About RouterCraft** copies the version and the controller's name for you.
`serial-trace.log` in RouterCraft's folder (**Settings**, **App**, **Open folder**) has everything that went to
and from the controller. When a controller stops answering, a copy of the last part goes to your
Downloads folder by itself.
