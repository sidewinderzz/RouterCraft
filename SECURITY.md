# Security

## Reporting a hole

Please don't open a public issue for it. Use **Report a vulnerability** on the
[Security page](../../security), which only the maintainer can read. Say which version, what somebody could
do with it, and how to try it. This is a small project in somebody's spare time, so an answer can take some
days.

Only the newest release gets fixes.

## What RouterCraft protects, and what it doesn't

RouterCraft moves a machine that can hurt people. These are the lines it holds:

- **Files from others.** A job, a drawing, a zip or a settings file can be wrong or malicious. It must not be
  able to run a program, write outside its folder, crash RouterCraft in the middle of a cut, or send the machine
  past its travel. A program is still only as good as whoever made it: RouterCraft can't know whether a cut makes
  sense.
- **Web pages.** A page open in your browser can't reach the desktop program. It can't use the browser
  server either: that one only answers its own pages.
- **The network.** The desktop program opens nothing to the network until you switch the phone page on. A
  phone has to be paired with a code from the screen. The browser server only lets this computer in, unless
  it is started with a password for the others (`--auth`, as on the Raspberry Pi) or, at your own risk,
  without one (`--lan`).
- **The assistant** can't move the machine, run commands or write files outside RouterCraft's folder. It can read
  files on the computer and search the web. What it reads goes to the company whose AI you use.

And these it doesn't:

- **Traffic on your own network isn't encrypted.** Somebody who can listen in on it can read the password of
  the server or take over a paired phone. Use it on a network you trust, and never open its ports to the
  internet. From outside, use a VPN.
- **Somebody at the computer** with your user account can do what you can.
- **Plug-ins** can't reach files or the network, but they change G-code. Read one before you use it, and try
  it with the simulator.
- **The installers have no paid signature,** so Windows can't tell you who made them. They are built on GitHub
  from the tagged source, by `.github/workflows/release.yml`. The checksums beside them show whether a
  download arrived whole, and **Update now** in RouterCraft compares them by itself. Somebody who got into the
  project's GitHub account could change both.

## Software is not the emergency stop

Stop in RouterCraft goes through a computer, a cable and the controller. Any of them can hang. Keep the machine's own
switch or an emergency stop in reach.
