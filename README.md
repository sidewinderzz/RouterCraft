# RouterCraft

RouterCraft is a desktop program for CNC routers that run GRBL. It draws or imports a design, makes the
toolpaths, shows the cut in 3D, and runs the machine over USB. It works offline, without an account.

![The Machine page with a job loaded](docs/screenshots/machine.png)

> **This is an early version.** It was made for one machine, a Shapeoko 5 Pro, and has cut real work on
> it. Everything else is tested against a simulator only. Go through
> [First start](docs/MANUAL.md#first-start) before you cut anything, and keep the machine's own switch
> in reach.

## What it does

**Runs the machine**

- Position, jogging (buttons, keys, a phone), zeroing on any corner of the stock, macros.
- Touch plates, Carbide 3D's BitZero V2 and BitSetter. After a bit change the new bit is measured and Z
  zero follows.
- Opens G-code, Carbide Create files (.c2d, without Carbide Create) and zips with a whole project.
- Several files in a row, with a stop for each bit. Start from any line. Picks a job up again after a
  crash or a power cut.
- Checks every line it sends against the machine's travel, whether it comes from a job, a macro or the
  keyboard. Warns before a cut runs into a marked screw.
- Height map for boards that aren't flat, squaring to a crooked board, surfacing, a lap around the job
  with the router off, a time estimate that knows how GRBL plans.

**Makes toolpaths** (2.5D)

- Imports DXF, SVG, STEP and .c2d, or draws: sketches with constraints, text, tabs you can click into
  place.
- Contours, pockets, drilling, V-carving, surfacing. Feeds come from a tool library, by material.
- Shows the finished board in 3D, cut with the real shape of each bit.

![The CAM page](docs/screenshots/cam.png)

**Around it**

- A pendant on your phone, over your own Wi-Fi.
- A server for a Raspberry Pi that stays at the machine ([pi/](pi/README.md), experimental).
- Plug-ins: a small script adds a tool ([how](docs/PLUGINS.md)).
- An assistant that draws and sets up toolpaths when you ask it to. It is optional, needs an AI program
  or key of your own, and can't move the machine.

## Which machines

| Machine | |
|---|---|
| Shapeoko 5 Pro, GRBL 1.1h | What RouterCraft is made for and used on |
| Other Shapeokos, Nomads and GRBL 1.1 routers with home switches | Should work, not tried yet |
| GRBL 1.1 routers without home switches | Work [with limits](docs/MANUAL.md#first-start). Tried in the simulator only |
| grblHAL boards | RouterCraft knows where they differ from GRBL. Not tried on a board |
| Lasers, plasma, mills, lathes, a fourth axis | Not made for these |
| GRBL 1.0 and older | No. RouterCraft says so when you connect |
| Other controllers (Marlin, Mach, LinuxCNC, Masso) | No |

If you try one of these, a [machine report](../../issues/new/choose) helps everybody after you.

## Install

**Windows 10 and 11:** download the installer from [Releases](../../releases): `x64` for most
computers, `arm64` for ones with a Snapdragon. The installer has no paid signature, so Windows says it
doesn't know the publisher. Press **More info**, then **Run anyway**. `SHA256SUMS.txt` beside it lets you
check the download.

**Linux:** there is a .deb for Debian 12, Ubuntu 24.04 and newer in the same place. Your user has to be in
the group that owns the serial port: `sudo usermod -aG dialout $USER`, then log out and in.

**macOS:** has to be [built from source](CONTRIBUTING.md#building), and nobody has tried it yet.

**Raspberry Pi:** see [pi/README.md](pi/README.md).

Only one program can hold the USB port. Close Carbide Motion, gSender or UGS first.

## Try it without a machine

Press **Connect ▾**, pick **SIMULATOR**, and press **Home**. It behaves like a GRBL board: load a file, set
zero, press Start, try Pause and Stop.

## Learn it

- [The manual](docs/MANUAL.md): from the first start to alarms and errors.
- [Plug-ins](docs/PLUGINS.md)
- [How it is built](docs/ARCHITECTURE.md) and [how to help](CONTRIBUTING.md)

## Safety

A router can hurt you, start a fire and ruin a machine. RouterCraft's checks catch many mistakes, not all of
them, and its Stop button goes through a computer and a cable. Stay with the machine, wear eye and ear
protection, and have a switch you can hit. RouterCraft comes without any warranty (see [LICENSE](LICENSE)):
what you cut with it is your own risk.

## What it sends out

Nothing about you or your jobs. There is no account and no tracking. RouterCraft talks to the internet in two
cases:

- Once a day the desktop program asks GitHub which version is the newest. It downloads that one only when
  you press **Update now**, and **Settings** can turn the daily question off.
- The assistant, if you use it, sends what it works with to the company whose AI you chose.

The phone page and the server are for your own network. What they send isn't encrypted, so use them only
on a network you trust. More in [SECURITY.md](SECURITY.md).

## License and thanks

RouterCraft is free software under the [GNU GPL, version 3 or later](LICENSE). Code and fonts by others are
listed in [THIRD-PARTY.md](THIRD-PARTY.md).

Much of the code was written with the help of AI (Claude), and is checked by tests, a simulator and a
separate program that replays the toolpaths.

RouterCraft is not made, endorsed or supported by Carbide 3D or any other company named here. Shapeoko, Nomad,
Carbide Create, Carbide Motion, BitSetter, BitZero and BitRunner are names of Carbide 3D. Other names
belong to their owners. They are used only to say what RouterCraft works with.
