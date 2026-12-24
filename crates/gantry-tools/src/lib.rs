//! Pure G-code code for RouterCraft (see docs/ARCHITECTURE.md and docs/PLUGINS.md).
//!
//! Everything here works on text and numbers; the only I/O is reading plug-in files from
//! a folder ([`plugins`], [`tools::list_tools`]). Units are millimetres and mm/min unless a
//! name says otherwise (`_in`, `_ipm`).
//!
//! - [`gcode`]: modal interpreter, [`analyze`] -> [`Analysis`] (viewer segments + stats),
//!   [`clean_line`] for the streamer.
//! - [`trace`], [`retract`], [`rotate`]: rewrite a job's text, line by line (see tests/golden.rs).
//! - [`screws`]: which cuts come too close to a marked screw or clamp.
//! - [`probe`]: Z / XYZ-corner touch plate and BitSetter G-code.
//! - [`heightmap`]: material removal simulation for the 3D view.
//! - [`plugins`]: sandboxed Rhai script tools.
//! - [`tools`]: the Tools panel registry (built-ins + plug-ins).

pub mod autolevel;
pub mod calibrate;
pub mod estimate;
pub mod gcode;
pub mod heightmap;
pub mod perimeter;
pub mod plugins;
pub mod probe;
pub mod retract;
pub mod rotate;
pub mod shift;
pub mod screws;
pub mod tools;
pub mod trace;
mod util;

pub use gcode::{analyze, clean_line, Analysis, Bounds};
pub use screws::{find_hits, Hit, Screw};
pub use tools::{list_tools, run_tool, ToolContext, ToolInfo, ToolInput, ToolResult};
