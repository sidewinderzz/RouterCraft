# Credits

RouterCraft is free software under the [GNU General Public License, version 3 or later](LICENSE). It is built
from the work of many other people. Thank you.

## In this repository

| What | Where | From | License |
|---|---|---|---|
| Inter, the typeface on screen | `ui/src/assets/fonts/` | [Inter](https://rsms.me/inter/) by The Inter Project Authors | [SIL Open Font License 1.1](ui/src/assets/fonts/OFL.txt) |
| Color themes | `ui/src/themes/` | listed in [NOTICE.md](ui/src/themes/NOTICE.md) | listed there |
| What the numbers of GRBL's errors and alarms mean | `crates/gantry-core/src/codes.rs` | [Grbl](https://github.com/gnea/grbl) by Sungeun K. Jeon and Simen Svale Skogsrud | GNU GPL 3 |
| The outline of a letter t, in a test | `crates/gantry-cam/tests/audit.rs` | [DejaVu fonts](https://dejavu-fonts.github.io/) | Bitstream Vera license |

## Built in

About 400 Rust crates and npm packages. The ones RouterCraft leans on most:

- [Tauri](https://tauri.app), the window of the desktop program
- [React](https://react.dev) and [three.js](https://threejs.org), the screen and the 3D view
- [cavalier_contours](https://github.com/jbuckmccready/cavalier_contours), [i_overlay](https://github.com/iShape-Rust/iOverlay)
  and [delaunator](https://github.com/mourner/delaunator-rs), the geometry under the toolpaths
- [usvg](https://github.com/linebender/resvg) and [ttf-parser](https://github.com/harfbuzz/ttf-parser),
  for drawings and letters
- [SQLite](https://sqlite.org) with [rusqlite](https://github.com/rusqlite/rusqlite), to read Carbide Create files
- [serialport](https://github.com/serialport/serialport-rs), the USB connection
- [Rhai](https://rhai.rs), the language of the plug-ins
- [Axum](https://github.com/tokio-rs/axum) and [Tokio](https://tokio.rs), the browser and Raspberry Pi version

`THIRD-PARTY-LICENSES.txt` names every one with its license text. It comes with each download, and
`python3 tools/licenses.py` makes it from the source.
