//! Height-map probing for warped stock (`level_*` commands), for a machine that only has a
//! conductive touch plate (a BitZero, say), not a 3D touch probe.
//!
//! Three ways to measure each grid point:
//! - `auto`: the surface itself is the contact (foil or copper tape on the stock, or bare
//!   aluminum, wired to the touch plate with a jumper). RouterCraft probes every point itself.
//! - `plate`: RouterCraft moves over each point and waits; the user slides the plate under the
//!   bit and presses Probe. The plate thickness is subtracted.
//! - `touch`: RouterCraft moves over each point and waits; the user jogs down until a sheet of
//!   paper drags and presses Record.
//!
//! Every move is an ordinary block sent through `Machine::send_lines`, so the travel guard
//! checks it like any macro. Heights are stored in machine coordinates, so setting the work
//! zero again afterwards doesn't spoil the map. On a machine that can't home those coordinates
//! only hold until the controller restarts, and so does the map.

use crate::api::Api;
use crate::events::{toast, Sink};
use crate::machine::Machine;
use gantry_tools::autolevel::{apply, HeightMap};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Session {
    /// idle | moving | waiting | probing | done | error | cancelled
    state: String,
    mode: String,
    index: usize,
    pts: Vec<[f64; 2]>,
    z: Vec<Option<f64>>,
    message: String,
    go: bool,
    cancel: bool,
}

pub type Shared = Arc<Mutex<Session>>;

impl Session {
    fn busy(&self) -> bool {
        matches!(self.state.as_str(), "moving" | "waiting" | "probing")
    }
    fn json(&self) -> Value {
        json!({ "state": if self.state.is_empty() { "idle" } else { &self.state }, "mode": self.mode, "index": self.index,
                "total": self.pts.len(), "points": self.pts, "z": self.z, "message": self.message })
    }
}

struct Plan {
    mode: String,
    map: HeightMap, // machine coordinates
    wco: [f64; 3],
    thickness: f64,
    retract: f64, // how far above the highest contact so far to travel between points
    slow: f64,    // the last stretch above the expected contact that is probed slowly
    depth: f64,   // how far below the expected contact to keep looking
    feed: f64,    // slow probing feed
    fast_feed: f64, // feed for the quick drop to the slow zone
    safe_z: f64,
    inches: bool,
    /// Grid points left out (not under a cut). Empty = measure them all.
    skip: Vec<bool>,
    /// Fast tapping (plate mode): a short tap counts, and a tap while the machine is still
    /// travelling to the next point makes it probe on arrival without waiting.
    fast: bool,
    /// What to press instead of the button on screen: anything on the probe input will do.
    button: &'static str,
}

/// The BitSetter (or anything else on the probe input) used as a hand button: pressed, then
/// let go. Probing starts on release, because a probe can't start while the input is still
/// on. A press shorter than `hold` is ignored (a brush of the plate against the bit); with
/// fast tapping `hold` is zero and any press that a status report catches counts. A press
/// only counts after the input has been seen off, so the bit still resting on the plate
/// after a probe is never taken for one.
struct Tap {
    hold: Duration,
    armed: bool,
    since: Option<Instant>,
    held: bool,
}

impl Tap {
    const HOLD: Duration = Duration::from_millis(250);
    fn new(fast: bool) -> Tap {
        Tap { hold: if fast { Duration::ZERO } else { Self::HOLD }, armed: false, since: None, held: false }
    }
    /// Feed it the pin state now; true once, when a long enough press is released.
    fn step(&mut self, pressed: bool, now: Instant) -> bool {
        if pressed {
            if self.armed {
                let t0 = *self.since.get_or_insert(now);
                self.held |= now.duration_since(t0) >= self.hold;
            }
            false
        } else {
            self.armed = true;
            self.since = None;
            std::mem::take(&mut self.held)
        }
    }
}

fn num(a: &Value, k: &str, d: f64) -> f64 {
    a.get(k).and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(d)
}

/// Send a block and wait until it has run. Err when it stopped early (error, alarm, guard).
fn run_block(m: &Machine, sh: &Shared, lines: Vec<String>, label: &str) -> Result<(), String> {
    run_block_watch(m, sh, lines, label, &mut |_| {})
}

/// [`run_block`], showing `watch` the machine's state every few hundredths of a second while
/// the block runs (to catch a tap on the BitSetter during a move).
fn run_block_watch(m: &Machine, sh: &Shared, lines: Vec<String>, label: &str, watch: &mut dyn FnMut(&crate::machine::Snapshot)) -> Result<(), String> {
    let before = m.snapshot().blocks_done;
    m.send_lines(lines, label)?;
    let t0 = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(30));
        let s = m.snapshot();
        watch(&s);
        if s.blocks_done > before {
            if !s.last_block_ok {
                return Err(format!("\"{label}\" didn't finish."));
            }
            // GRBL has accepted every line; now wait until it has also stopped moving
            // (a status report newer than the last line, saying Idle).
            for _ in 0..15 {
                std::thread::sleep(Duration::from_millis(30));
                watch(&m.snapshot());
            }
            loop {
                let s = m.snapshot();
                watch(&s);
                match s.state.as_str() {
                    "Idle" => return Ok(()),
                    "Alarm" => return Err(format!("\"{label}\" ended in an alarm.")),
                    _ if !s.connected => return Err("The machine disconnected.".into()),
                    _ => {}
                }
                if sh.lock().unwrap().cancel {
                    let _ = m.stop();
                    return Err("Stopped.".into());
                }
                if t0.elapsed() > Duration::from_secs(180) {
                    return Err(format!("\"{label}\" took too long."));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        if sh.lock().unwrap().cancel {
            let _ = m.stop();
            return Err("Stopped.".into());
        }
        if !s.connected {
            return Err("The machine disconnected.".into());
        }
        if t0.elapsed() > Duration::from_secs(180) {
            return Err(format!("\"{label}\" took too long."));
        }
    }
}

/// Wait for the user to press Probe/Record on screen, or to press and let go of the
/// BitSetter. Err on cancel.
fn wait_user(m: &Machine, sh: &Shared, message: String, tap: &mut Tap) -> Result<(), String> {
    {
        let mut s = sh.lock().unwrap();
        s.state = "waiting".into();
        s.message = message;
        s.go = false;
    }
    loop {
        std::thread::sleep(Duration::from_millis(30));
        let snap = m.snapshot();
        let tapped = tap.step(snap.pins.contains('P'), Instant::now()) && snap.state == "Idle";
        let mut s = sh.lock().unwrap();
        if s.cancel {
            return Err("Stopped.".into());
        }
        if s.go || tapped {
            s.go = false;
            s.state = "moving".into();
            s.message.clear();
            return Ok(());
        }
    }
}

fn run(m: Machine, sh: Shared, p: Plan) -> Result<HeightMap, String> {
    let mut map = p.map.clone();
    let pts: Vec<(usize, [f64; 2])> = map.points().into_iter().filter(|(i, _)| !p.skip.get(*i).copied().unwrap_or(false)).collect();
    let total = pts.len();
    let ahead_ok = p.fast && p.mode == "plate";
    let restore = |mut v: Vec<String>| {
        if p.inches {
            v.push("G20".into());
        }
        v
    };
    let set = |state: &str, n: usize, msg: String| {
        let mut s = sh.lock().unwrap();
        s.state = state.into();
        s.index = n;
        s.message = msg;
    };
    // Work Z where the bit is expected to make contact, and the highest contact so far.
    // Before the first point that is a guess: Z zero is on the stock top.
    let mut expect = p.thickness;
    let mut high = p.thickness;
    for (n, (idx, mp)) in pts.iter().enumerate() {
        let (wx, wy) = (mp[0] - p.wco[0], mp[1] - p.wco[1]);
        let travel = high + p.retract;
        set("moving", n, format!("Moving to point {} of {total}", n + 1));
        let mut go = vec!["G21 G90".to_string()];
        if n == 0 {
            go.push(format!("G53 G0 Z{:.3}", p.safe_z));
            go.push(format!("G0 X{wx:.3} Y{wy:.3}"));
            go.push(format!("G0 Z{travel:.3}"));
        } else {
            go.push(format!("G0 Z{travel:.3}"));
            go.push(format!("G0 X{wx:.3} Y{wy:.3}"));
        }
        // One hand button per point. With fast tapping it is already listening during the move.
        let mut tap = Tap::new(p.fast);
        let mut ahead = false;
        if ahead_ok && n > 0 {
            run_block_watch(&m, &sh, restore(go), "Height map move", &mut |s| ahead |= tap.step(s.pins.contains('P'), Instant::now()))?;
        } else {
            run_block(&m, &sh, restore(go), "Height map move")?;
        }

        let z_machine = if p.mode == "touch" {
            wait_user(&m, &sh, format!("Point {} of {total}: jog Z down until a sheet of paper just drags under the bit, then press Record (or {} for a moment).", n + 1, p.button), &mut tap)?;
            let s = m.snapshot();
            if s.state != "Idle" {
                return Err("The machine wasn't standing still when Record was pressed.".into());
            }
            if (0..3).any(|i| (s.wco[i] - p.wco[i]).abs() > 0.002) {
                return Err(format!("Point {}: the work zero was changed while the map was being measured. Start the height map again.", n + 1));
            }
            let z = s.mpos[2];
            run_block(&m, &sh, restore(vec!["G21 G90".into(), format!("G0 Z{travel:.3}")]), "Height map lift")?;
            z
        } else {
            let no_contact = |e: String| {
                if e == "Stopped." {
                    e
                } else {
                    format!("Point {}: the probe didn't make contact. Check the clip and the wire, unlock the machine and start again.", n + 1)
                }
            };
            let mut again = String::new();
            loop {
                if p.mode == "plate" && !ahead {
                    let how = if p.fast { "" } else { " for a moment and let go" };
                    wait_user(&m, &sh, format!("{again}Point {} of {total}: put the touch plate flat on the stock under the bit (clip on the bit), then press Probe, or {}{how}.", n + 1, p.button), &mut tap)?;
                }
                ahead = false;
                // The machine must still be over this point. While RouterCraft waited for Probe the
                // controller can reset, be homed or jogged, or run a BitSetter measurement (a reset
                // mid-map, then Probe pressed at the BitSetter, once sent the bit straight down there).
                let snap = m.snapshot();
                let here = snap.mpos;
                if (here[0] - mp[0]).abs() > 0.5 || (here[1] - mp[1]).abs() > 0.5 {
                    return Err(format!(
                        "Point {}: the machine is no longer over the point (it moved, was homed, or the controller reset). Nothing was probed. Start the height map again.",
                        n + 1
                    ));
                }
                // Every height here counts from the zero the map started with.
                if (0..3).any(|i| (snap.wco[i] - p.wco[i]).abs() > 0.002) {
                    return Err(format!("Point {}: the work zero was changed while the map was being measured. Nothing was probed. Start the height map again.", n + 1));
                }
                set("probing", n, format!("Probing point {} of {total}", n + 1));
                // Quick drop to the top of the slow zone. It is a probe move too (G38.3: no alarm
                // when nothing is touched), so a surface that sits higher than expected stops it.
                let mut probe = vec!["G21 G90".to_string()];
                let slow_top = expect + p.slow;
                if travel > slow_top + 0.05 {
                    run_block(&m, &sh, restore(vec!["G21 G90".into(), format!("G38.3 Z{slow_top:.3} F{:.0}", p.fast_feed)]), "Height map approach").map_err(no_contact)?;
                    if let Some((pos, true)) = m.snapshot().last_probe {
                        // Touched on the way down: back off and measure it again slowly.
                        probe.push(format!("G0 Z{:.3}", pos[2] - p.wco[2] + p.slow.min(2.0)));
                    }
                }
                // The first point may be well off the guess, so it looks as far down as it always did.
                let floor = if n == 0 { (expect - p.depth).min(-p.depth) } else { expect - p.depth };
                // With the plate moved by hand a miss is no alarm: the bit lifts and waits for
                // the plate again, so one slip doesn't lose the points already measured.
                let g = if p.mode == "plate" { "G38.3" } else { "G38.2" };
                probe.push(format!("{g} Z{floor:.3} F{:.0}", p.feed));
                probe.push(format!("G0 Z{travel:.3}"));
                run_block(&m, &sh, restore(probe), "Height map probe").map_err(no_contact)?;
                match m.snapshot().last_probe {
                    Some((pos, true)) => break pos[2],
                    Some((_, false)) if p.mode == "plate" => {
                        again = format!("Nothing touched within {:.2} mm of where the plate was expected, so the bit lifted again. ", if n == 0 { expect - floor } else { p.depth });
                        tap = Tap::new(p.fast);
                    }
                    _ => return Err(format!("Point {}: no probe result came back.", n + 1)),
                }
            }
        };
        let contact = z_machine - p.wco[2];
        expect = contact;
        high = if n == 0 { contact } else { high.max(contact) };
        let z = z_machine - p.thickness;
        map.z[*idx] = z;
        sh.lock().unwrap().z[n] = Some(z - p.wco[2]);
    }
    set("moving", total, "Lifting clear".into());
    run_block(&m, &sh, restore(vec!["G21 G90".into(), format!("G53 G0 Z{:.3}", p.safe_z)]), "Height map done")?;
    if !p.skip.is_empty() {
        let have: Vec<bool> = p.skip.iter().map(|s| !s).collect();
        map.fill_missing(&have);
    }
    Ok(map)
}

/// The grid for these arguments, in work coordinates, and the points to leave out.
fn layout(api: &Api, a: &Value) -> Result<(HeightMap, Vec<bool>), String> {
    // The area: given, or the loaded job's cutting area plus a margin.
    let margin = num(a, "margin", 0.0);
    let job = api.job_struct();
    let (min, max) = match (a.get("x0"), job.as_ref().and_then(|j| j.bounds)) {
        (Some(_), _) => ([num(a, "x0", 0.0), num(a, "y0", 0.0)], [num(a, "x1", 0.0), num(a, "y1", 0.0)]),
        (None, Some(b)) => ([b.min[0] - margin, b.min[1] - margin], [b.max[0] + margin, b.max[1] + margin]),
        _ => return Err("Open a job first, or give the area to measure.".into()),
    };
    if max[0] - min[0] < 5.0 || max[1] - min[1] < 5.0 {
        return Err("The area to measure is smaller than 5 mm.".into());
    }
    let spacing = num(a, "spacing", 50.0).clamp(5.0, 500.0);
    let map = HeightMap::layout(min, max, spacing, 31);
    // "Only under the cuts": keep the grid points the job's cutting moves actually read.
    let mut skip = vec![];
    if a.get("cuts_only").and_then(Value::as_bool) == Some(true) {
        let j = job.ok_or("Open a job first: there are no cuts to follow.")?;
        let cuts = (0..j.seg_count()).filter(|&i| j.kinds[i] != 0).map(|i| {
            let (s, e) = j.seg(i);
            [s[0], s[1], e[0], e[1]]
        });
        skip = map.points_under(cuts).into_iter().map(|k| !k).collect();
        if skip.iter().all(|s| *s) {
            return Err("None of the job's cuts are inside the area to measure.".into());
        }
    }
    Ok((map, skip))
}

fn start(api: &Api, sh: &Shared, a: &Value) -> Result<Value, String> {
    let m = api.machine().clone();
    let snap = m.snapshot();
    if sh.lock().unwrap().busy() {
        return Err("A height map is already being measured.".into());
    }
    if !snap.connected || snap.state != "Idle" || snap.job_state.active() {
        return Err("Connect, home, and wait until the machine is Idle with no job running.".into());
    }
    let mode = a.get("mode").and_then(Value::as_str).unwrap_or("auto").to_string();
    if !matches!(mode.as_str(), "auto" | "plate" | "touch") {
        return Err("mode must be auto, plate or touch".into());
    }
    let (mut map, skip) = layout(api, a)?;
    let wco = snap.wco;
    map.x0 += wco[0];
    map.y0 += wco[1];
    let thickness = num(a, "thickness", match mode.as_str() { "plate" => 15.5, "touch" => 0.1, _ => 0.02 });
    // Refuse a thickness nobody has, instead of quietly clamping it: 15.5 typed into an inch
    // box is 394 mm, and clamped to 50 it once put every saved point 34.5 mm too low.
    if !(0.0..=25.0).contains(&thickness) {
        return Err(format!(
            "A plate height of {thickness:.1} mm ({:.2} in) can't be right. Check the units of that box: a BitZero lying flat, say, is 15.5 mm = 0.610 in.", thickness / 25.4
        ));
    }
    let prefs = api.prefs();
    // "clearance" is the old name for the retract height.
    let retract = num(a, "retract", num(a, "clearance", 5.0)).clamp(1.0, 50.0);
    let plan = Plan {
        mode: mode.clone(),
        wco,
        thickness,
        retract,
        slow: num(a, "slow", 3.0).clamp(0.5, 25.0),
        depth: num(a, "depth", 6.0).clamp(0.5, 25.0),
        feed: num(a, "feed", 75.0).clamp(10.0, 300.0),
        fast_feed: num(a, "fast", 800.0).clamp(100.0, 1500.0),
        safe_z: crate::setup::safe_z(&prefs),
        inches: api.modal_text().map(|t| t.split(' ').any(|w| w == "G20")).unwrap_or(false),
        map: map.clone(),
        fast: mode == "plate" && a.get("fast_tap").and_then(Value::as_bool) == Some(true),
        button: if crate::setup::has_bitsetter(&prefs) { "press the BitSetter" } else { "touch the plate to the bit" },
        skip: skip.clone(),
    };
    {
        let mut s = sh.lock().unwrap();
        *s = Session { state: "moving".into(), mode: mode.clone(), ..Default::default() };
        s.pts = map.points().iter().filter(|(i, _)| !skip.get(*i).copied().unwrap_or(false)).map(|(_, p)| [p[0] - wco[0], p[1] - wco[1]]).collect();
        s.z = vec![None; s.pts.len()];
    }
    // The bit in the spindle now, as the BitSetter last measured it. A later bit change moves
    // Z zero by the length difference; the saved map is shifted by the same amount when used.
    let bit_mz = crate::toolhost::bitsetter_state(api).reference_mz;
    let place = snap.place.clone();
    let sh2 = sh.clone();
    let sink: Sink = api.sink();
    let file: PathBuf = api.data_dir().join("heightmap.json");
    std::thread::Builder::new()
        .name("gantry-level".into())
        .spawn(move || {
            // Quick status reports for the whole session, so a short tap is seen.
            m.set_fast_status(true);
            let r = run(m.clone(), sh2.clone(), plan);
            m.set_fast_status(false);
            let mut s = sh2.lock().unwrap();
            match r {
                Ok(map) => {
                    let (lo, hi) = map.range();
                    let saved = json!({ "map": map, "mode": mode, "thickness": thickness, "wco_at_probe": wco, "bit_mz": bit_mz, "place": place,
                        "saved_unix": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) });
                    let kept = crate::files::save_json(&file, &saved);
                    s.state = if kept.is_ok() { "done" } else { "error" }.into();
                    s.message = match kept {
                        Ok(()) => format!("Measured {} points. The surface varies by {:.2} mm.", s.pts.len(), hi - lo),
                        Err(e) => format!("Measured {} points, but the map couldn't be saved: {e}", s.pts.len()),
                    };
                    sink(toast(if s.state == "done" { "info" } else { "error" }, s.message.clone()));
                }
                Err(e) => {
                    s.state = if s.cancel { "cancelled".into() } else { "error".into() };
                    s.message = e.clone();
                    sink(toast(if s.cancel { "warn" } else { "error" }, format!("Height map: {e}")));
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(sh.lock().unwrap().json())
}

/// How far the bit now in the spindle reaches past the one the map was measured with (mm,
/// machine Z of its BitSetter touch, so a longer bit is positive). 0 when either is unknown.
fn bit_shift(saved: &Value, now: Option<f64>) -> f64 {
    match (saved.get("bit_mz").and_then(Value::as_f64), now) {
        (Some(then), Some(now)) => now - then,
        _ => 0.0,
    }
}

/// Whether Z zero was set again since the map was measured (beyond a BitSetter bit change,
/// which moves it by exactly `shift`). Then the map can't say where today's Z zero sits on it.
fn zero_reset(saved: &Value, wco_z: f64, shift: f64) -> bool {
    match saved.get("wco_at_probe").and_then(|w| w.get(2)).and_then(Value::as_f64) {
        Some(then) => (wco_z - (then + shift)).abs() > 0.05,
        None => false,
    }
}

/// The saved map in today's work coordinates, or why there is none.
///
/// The map holds the machine Z where the measuring bit touched the surface. A longer bit
/// touches the same surface with the spindle higher, by the same amount the BitSetter moved
/// Z zero, so each height is shifted by the bit difference before Z zero is taken off.
/// Without that, a bit change between measuring and cutting put the whole job the length
/// difference too deep (longer bit) or in the air (shorter bit).
fn saved_map(api: &Api) -> Result<(HeightMap, Value), String> {
    let none = "There is no height map yet. Measure one first.";
    let v = api.read_data("heightmap.json").ok_or(none)?;
    let mut map: HeightMap = v.get("map").and_then(|m| serde_json::from_value(m.clone()).ok()).ok_or(none)?;
    if map.nx < 2 || map.ny < 2 || map.z.len() != map.nx * map.ny || !(map.dx > 0.0 && map.dy > 0.0) {
        return Err("The saved height map is damaged. Measure it again.".into());
    }
    let snap = api.machine().snapshot();
    if !snap.knows(v.get("place").and_then(Value::as_str)) {
        return Err(if snap.no_home {
            "The height map was measured before the controller (or RouterCraft) last started. This machine can't home, so nobody knows where on the table it belongs any more. Measure it again."
        } else {
            "The height map was measured before the machine was homed, so nobody knows where on the table it belongs. Measure it again."
        }
        .into());
    }
    let wco = snap.wco;
    let shift = bit_shift(&v, crate::toolhost::bitsetter_state(api).reference_mz);
    map.x0 -= wco[0];
    map.y0 -= wco[1];
    for z in map.z.iter_mut() {
        *z += shift - wco[2];
    }
    Ok((map, v))
}

/// A map is lined up with the work offset the machine is in. A file that switches to another
/// one would be bent in the wrong place.
fn same_offset(api: &Api, text: &str) -> Result<(), String> {
    let on = api.modal_text().and_then(|t| t.split(' ').find_map(|w| w.strip_prefix('G')?.parse::<u8>().ok().filter(|n| (54..=59).contains(n)))).unwrap_or(54);
    match gantry_tools::autolevel::work_offsets(text)[..] {
        [] => Ok(()),
        [n] if n == on => Ok(()),
        [n] => Err(format!("this file works from the G{n} zero and the machine is on G{on} now, which is what the height map is lined up with. Send G{n}, set that zero on the stock, and try again.")),
        _ => Err("this file uses more than one work zero (G54 to G59), so one height map can't fit all of it.".into()),
    }
}

struct Bent {
    name: String,
    text: String,
    moves: usize,
    check: Value,
    warnings: Vec<String>,
}

/// Bend one file to the map (work coordinates) and check the result against the flat file.
fn bend(api: &Api, name: &str, text: &str, map: &HeightMap, reference: f64, step: f64) -> Result<Bent, String> {
    same_offset(api, text)?;
    if gantry_tools::autolevel::leveled_elsewhere(name, text) {
        return Err("this file was already leveled outside RouterCraft (its name or its first comments say so), and it doesn't say with which map. Bending it again would add the warp twice. Open the flat original instead.".into());
    }
    // A copy RouterCraft bent before is flattened first, so the warp is only ever in it once.
    let flat = gantry_tools::autolevel::flatten(text)?;
    let flat = flat.as_deref().unwrap_or(text);
    let out = apply(text, map, reference, step)?;
    let mut warnings = vec![];
    let check = match gantry_tools::autolevel::check(flat, &out.text) {
        Ok(c) => {
            if c.outside > 0 {
                warnings.push("Part of the job is outside the measured area. Out there the height of the nearest edge is used.".to_string());
            }
            if !c.ok {
                warnings.push(format!("CHECK FAILED: {}", c.problems.join(" ")));
            }
            serde_json::to_value(&c).unwrap_or(Value::Null)
        }
        Err(e) => {
            warnings.push(format!("The leveled file could not be checked: {e}"));
            Value::Null
        }
    };
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if e.len() <= 6 => (s, e),
        _ => (name, "nc"),
    };
    let stem = stem.trim_end_matches("-leveled");
    Ok(Bent { name: format!("{stem}-leveled.{ext}"), text: out.text, moves: out.moves, check, warnings })
}

/// The check result in a sentence for the message line.
fn check_words(c: &Value) -> String {
    match (c.get("ok").and_then(Value::as_bool), c.get("worst").and_then(Value::as_f64)) {
        (Some(true), Some(w)) => format!("Checked against the flat job: every cut is at its original depth below the measured surface (largest difference {w:.3} mm)."),
        (Some(false), _) => "The check against the flat job FAILED. Do not run this file.".to_string(),
        _ => String::new(),
    }
}

pub fn call(api: &Api, sh: &Shared, cmd: &str, a: &Value) -> Result<Value, String> {
    match cmd {
        "level_start" => start(api, sh, a),
        // How many points these settings would measure, without starting.
        "level_preview" => {
            let (map, skip) = layout(api, a)?;
            Ok(json!({ "nx": map.nx, "ny": map.ny, "total": if skip.is_empty() { map.nx * map.ny } else { skip.iter().filter(|s| !**s).count() } }))
        }
        "level_continue" => {
            let mut s = sh.lock().unwrap();
            if s.state != "waiting" {
                return Err("RouterCraft isn't waiting at a point.".into());
            }
            s.go = true;
            Ok(Value::Null)
        }
        "level_cancel" => {
            let mut s = sh.lock().unwrap();
            if s.busy() {
                s.cancel = true;
            }
            Ok(Value::Null)
        }
        "level_status" => {
            let mut v = sh.lock().unwrap().json();
            let connected = api.machine().snapshot().connected;
            v["saved"] = match saved_map(api) {
                Ok((map, meta)) if connected => {
                    let (lo, hi) = map.range();
                    json!({ "map": map, "min": lo, "max": hi, "at_zero": map.at(0.0, 0.0), "mode": meta["mode"], "saved_unix": meta["saved_unix"] })
                }
                _ => Value::Null,
            };
            Ok(v)
        }
        "level_clear" => {
            for f in ["heightmap.json", "heightmap.json.bak"] {
                let _ = std::fs::remove_file(api.data_dir().join(f));
            }
            Ok(Value::Null)
        }
        "level_apply" => {
            if !api.machine().snapshot().connected {
                return Err("Connect to the machine first: the map is stored against the machine's own coordinates.".into());
            }
            let (map, meta) = saved_map(api)?;
            // "absolute": the job's Z0 is the measured surface everywhere.
            // "zero": keep Z zero as it is at X0 Y0 and only follow the shape.
            let shape_only = a.get("reference").and_then(Value::as_str) == Some("zero");
            let now_bit = crate::toolhost::bitsetter_state(api).reference_mz;
            let shift = bit_shift(&meta, now_bit);
            if !shape_only && zero_reset(&meta, api.machine().snapshot().wco[2], shift) {
                return Err("Z zero was set again after the height map was measured, so the map can't tell how deep today's zero is. Set Z zero on the stock at X0 Y0 and tick \"only follow the shape\", or measure the map again.".into());
            }
            let reference = if shape_only { map.at(0.0, 0.0) } else { 0.0 };
            let (lo, hi) = map.range();
            let worst = (lo - reference).abs().max((hi - reference).abs());
            if worst > 6.0 {
                return Err(format!(
                    "The measured surface is up to {worst:.1} mm away from Z zero. Set Z zero on the stock surface first, or choose \"only follow the shape\"."
                ));
            }
            let step = (map.dx.min(map.dy) / 4.0).clamp(1.0, 10.0);
            let allow = format!(" ({:+.2} to {:+.2} mm){}", lo - reference, hi - reference,
                if shift.abs() > 0.005 { format!(", allowing {shift:+.2} mm for the bit change since it was measured") } else { String::new() });
            // Several files at once (the job list of a zip): every one is bent and handed back,
            // none is loaded. All or nothing, so the list is never half bent.
            if let Some(files) = a.get("files").and_then(Value::as_array) {
                let mut out = vec![];
                for f in files {
                    let name = f.get("name").and_then(Value::as_str).ok_or("a file has no name")?;
                    let text = f.get("text").and_then(Value::as_str).ok_or("a file has no text")?;
                    let b = bend(api, name, text, &map, reference, step).map_err(|e| format!("{name}: {e} Nothing was changed."))?;
                    out.push(json!({ "from": name, "name": b.name, "text": b.text, "moves": b.moves, "check": b.check, "warnings": b.warnings }));
                }
                let bad = out.iter().filter(|f| f["check"]["ok"] != json!(true)).count();
                let moves: u64 = out.iter().filter_map(|f| f["moves"].as_u64()).sum();
                // The same warning on several files is said once, naming the files.
                let mut grouped: Vec<(String, Vec<String>)> = vec![];
                for f in &out {
                    for w in f["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                        let name = f["from"].as_str().unwrap_or("").to_string();
                        match grouped.iter_mut().find(|(text, _)| text == w) {
                            Some((_, names)) => names.push(name),
                            None => grouped.push((w.to_string(), vec![name])),
                        }
                    }
                }
                let warnings: Vec<String> = grouped
                    .into_iter()
                    .map(|(w, names)| if names.len() == out.len() && out.len() > 1 { format!("All {} files: {w}", out.len()) } else { format!("{}: {w}", names.join(", ")) })
                    .collect();
                return Ok(json!({ "files": out, "warnings": warnings,
                    "message": format!("Bent {} files ({moves} moves) to the measured surface{allow}. {}", out.len(),
                        if bad == 0 { "Checked: every cut is at its original depth below the measured surface.".to_string() } else { format!("{bad} of them did NOT pass the check. Do not run them.") }) }));
            }
            let (name, text) = api.job_text().ok_or("Open a job first.")?;
            let b = bend(api, &name, &text, &map, reference, step)?;
            let analysis = api.load_changed(&b.name, &b.text)?;
            Ok(json!({ "job": analysis, "warnings": b.warnings, "check": b.check,
                "message": format!("Bent {} moves to the measured surface{allow}. {}", b.moves, check_words(&b.check)) }))
        }
        _ => Err(format!("unknown command '{cmd}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_change_shifts_the_map_by_the_length_difference() {
        let saved = json!({ "bit_mz": -80.0, "wco_at_probe": [0.0, 0.0, -100.0] });
        // A bit 12 mm longer touches the BitSetter 12 mm higher, and the BitSetter moved Z zero up 12.
        let shift = bit_shift(&saved, Some(-68.0));
        assert!((shift - 12.0).abs() < 1e-9);
        assert!(!zero_reset(&saved, -88.0, shift));
        // Surface touched at machine Z -101 with the first bit is 1 mm below zero, and still is.
        let surface_now = (-101.0 + shift) - (-88.0);
        assert!((surface_now - -1.0).abs() < 1e-9);
        // Z zero set again by hand (not by the BitSetter) is caught.
        assert!(zero_reset(&saved, -87.0, shift));
        // Old maps without a bit record: no shift, as before.
        assert_eq!(bit_shift(&json!({ "wco_at_probe": [0.0, 0.0, -100.0] }), Some(-68.0)), 0.0);
        assert_eq!(bit_shift(&saved, None), 0.0);
    }

    #[test]
    fn bitsetter_tap_needs_a_hold_and_fires_on_release() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut tap = Tap::new(false);
        // Already on when it starts listening (the bit still on the plate): never a press.
        assert!(!tap.step(true, at(0)));
        assert!(!tap.step(true, at(0) + Duration::from_secs(1)));
        assert!(!tap.step(false, at(0)));
        // A brush (the plate bumping the bit) is ignored.
        assert!(!tap.step(true, at(0)));
        assert!(!tap.step(true, at(80)));
        assert!(!tap.step(false, at(120)));
        // Held for a moment: nothing while it is down, one go when it is let go.
        assert!(!tap.step(true, at(400)));
        assert!(!tap.step(true, at(700)));
        assert!(tap.step(false, at(740)));
        assert!(!tap.step(false, at(780)));
        // Fast tapping: one sighting of the press is enough, still fired on release.
        let mut tap = Tap::new(true);
        assert!(!tap.step(false, at(0)));
        assert!(!tap.step(true, at(40)));
        assert!(tap.step(false, at(80)));
        assert!(!tap.step(false, at(120)));
    }
}
