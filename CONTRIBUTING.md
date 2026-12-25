# Helping with RouterCraft

You don't have to write code to help.

- **You tried it on a machine?** Write a [machine report](../../issues/new/choose), also when all went
  well. RouterCraft was made for one machine, and every report about another one helps.
- **Something goes wrong?** Write it down in a [problem report](../../issues/new/choose). In the program,
  **Help**, **About RouterCraft**, **Copy** gives the version and the controller for it.
- **A security hole?** Not in public, please: [SECURITY.md](SECURITY.md).
- **An idea?** There is a form for that too. Tell about the work you are doing, not only the button you want.

## Building

You need [Rust](https://rustup.rs) (stable), [Node.js](https://nodejs.org) 22.18 or newer, and what your
system needs for the window:

| System | |
|---|---|
| Windows 10, 11 | `winget install Microsoft.VisualStudio.2022.BuildTools`, and tick **Desktop development with C++**. On a PC with an ARM processor also the ARM64 build tools |
| Debian 12, Ubuntu 22.04 and newer | `sudo apt install build-essential curl libgtk-3-dev libwebkit2gtk-4.1-dev librsvg2-dev` |
| macOS | `xcode-select --install`. The code compiles, but nobody has run it there yet |

**The desktop program.** On Windows, `build-local.ps1` does all of it and makes an installer:

```
powershell -ExecutionPolicy Bypass -File build-local.ps1
```

With `-Run` it starts the program instead. Elsewhere:

```
(cd ui && npm ci && npm run build)
cd src-tauri
npx @tauri-apps/cli@2 build --bundles deb       # app on a Mac
```

**In the browser,** which is the quickest way to work on something. In two terminals:

```
cargo run -p gantry-dev-server                  # the program, on port 8095
cd ui && npm ci && npm run dev                  # the screen: open http://localhost:5173
```

A change to the screen shows at once. Under **Connect** pick **SIMULATOR**: no machine needed. With
`http://localhost:5173/?mock` the Machine page runs alone, on made-up answers, without the program.

## Changing something

[How RouterCraft is built](docs/ARCHITECTURE.md) explains the parts and the rules, and ends with a list of where
to change what. In the code many names begin with `gantry`, such as those of the crates: that was the
program's name before it was public. A tool that only works on G-code can be a [plug-in](docs/PLUGINS.md),
without touching the program.

Before you put a lot of work into something big, open an idea and ask.

**The tests:**

```
cargo test --workspace
cd ui && npm test && npm run build
python3 -m unittest discover pi
```

**A few rules:**

- A change that can move the machine, or keep it from stopping, comes with a test against the simulator.
  Say in the pull request whether you tried it on a real machine, and which one.
- A bug that is fixed gets a test that failed before.
- Lines for the controller go out through the machine's thread, never around it. That is where the bytes
  are counted and where the travel guard looks at them.
- What the user reads is plain English: say what happened and what to do next.
- Everything in millimeters inside. The screen converts.
- A new package has to have a license that fits the GPL. `python3 tools/licenses.py --list` checks it.

AI-written code is welcome, like the rest of RouterCraft. You answer for it all the same: read it, run it, and
say so if you couldn't try something.

## Making a release

1. Set the number, and write in [CHANGELOG.md](CHANGELOG.md) what is new, one line for each thing. RouterCraft
   shows that to everybody it offers the version to:

   ```
   python3 tools/version.py 0.2.0
   ```

2. Put that on `main`. Then open **Actions** on GitHub, pick **Release** and press **Run workflow**. GitHub
   runs the tests, builds the installers and puts them on a draft under **Releases**, which nobody else sees.

3. Try the one for your computer at a machine, then press **Publish release** on the draft. That sets the tag
   `v0.2.0` too, and from then on every RouterCraft offers the version within a day. Leave the files as they are:
   RouterCraft finds the right one by the end of its name, and compares it with `SHA256SUMS.txt`.

Is something wrong with the draft? Correct it on `main` and press **Run workflow** again. The new draft takes
the place of the old one.

GitHub builds the installers for every change on `main` too, so that a release can't fail on the day. It also
installs them and looks whether RouterCraft opens. On Windows it runs a job on the simulator, moves the window with
the mouse and with a finger, and RouterCraft has to update itself to a pretend next version
(`tools/try_windows.mjs`, `tools/try_linux.sh`). To try an installer yourself, open **Actions**, **Installers**
and a run: the files and some pictures are at the bottom of its page. **Run workflow** there builds them for
another branch.

## License

RouterCraft is under the [GNU GPL, version 3 or later](LICENSE). What you contribute comes under the same license.
