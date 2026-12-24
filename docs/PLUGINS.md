# RouterCraft plug-ins

A plug-in adds a tool to RouterCraft's **Tools** tab. It is one small text file ending in
`.rhai`, written in [Rhai](https://rhai.rs/book/), a simple scripting language that looks a
lot like JavaScript. You don't need to be a programmer: describe the tool you want to an AI
assistant, paste it this whole page, and save what it writes as a `.rhai` file.

## Adding a plug-in

1. Open RouterCraft's folder: Settings, **App** tab, **Open folder**. The plug-ins go in the folder
   named `tools` inside it. (A RouterCraft server on another computer has it in the folder it was
   started with, on a Raspberry Pi `/var/lib/routercraft/tools`.)
2. Save your file there, for example `feed-scaler.rhai`. One file = one tool. The file name
   becomes the tool's id (`plugin:feed-scaler`), so keep it short and don't rename it later.
3. Click the **Job** tab and then **Tools** again. The tool appears with the name from the file.
4. If something is wrong with the file, the tool still shows up, named
   `feed-scaler.rhai (not working)`, and its description says what is wrong and on which
   line. Fix the file (or paste the message to the AI) and open the tab again.

Always try a new tool with the **SIMULATOR** connection or a trace dry run before you cut.

## The four kinds of tool

| kind | what it does | what it returns |
|---|---|---|
| `"transform"` | Makes a changed copy of the loaded job (e.g. scale feeds). The copy is loaded as a new job with the tool's name added, e.g. `sign-feed-scaler.nc`. The original file is not touched. | `job` |
| `"generate"` | Makes new G-code to run now (e.g. a surfacing pattern). RouterCraft shows it and runs it only when you confirm. | `gcode` |
| `"check"` | Looks at the job and reports problems. Changes nothing. | `message`, `warnings` |
| `"live"` | Rewrites job lines one at a time as they are sent, so its inputs can change while the job runs. It appears under **Live adjust** in the Job panel, not in Tools. Define `fn live(line, params)` and return the new line as a string, or `()` to keep the line. `this` is a map that keeps its values from line to line and starts empty for each job. Every rewritten line still goes through the travel guard; an empty line, a line over 79 characters or a `$` command is ignored and the original is sent. After 3 errors the filter turns itself off. | a line |

## What a plug-in file contains

Two functions: `info()` describes the tool, `run(inputs, ctx)` does the work.

```rhai
fn info() {
    #{
        name: "My tool",                 // shown on the Tools tab
        summary: "One line about it.",   // shown under the name
        kind: "generate",                // "transform", "generate" or "check"
        inputs: [                        // the boxes the user fills in (can be [])
            #{ id: "depth", label: "Depth", type: "number", unit: "mm", value: 1.0 }
        ]
    }
}

fn run(inputs, ctx) {
    // inputs.depth is what the user typed in the "Depth" box.
    #{ gcode: ["G21 G90", "G0 Z5"], message: "Done." }
}
```

`#{ ... }` is a map (a list of `name: value` pairs) and `[ ... ]` is a list.

### Inputs

Each input is a map with:

| field | meaning |
|---|---|
| `id` | name used in the script: `inputs.<id>`. Letters, digits and `_` only. |
| `label` | text next to the box |
| `type` | `"number"`, `"text"`, `"bool"` (a tick box), `"select"` (a drop-down), `"position"` (X/Y/Z; the UI can fill it from the machine position) |
| `value` | the starting value (note: **`value`**, not `default`; `default` is a reserved word in Rhai) |
| `unit` | `"mm"` for lengths. RouterCraft shows them in the user's units but always gives the script **millimeters**. |
| `options` | for `select`: the choices, e.g. `["X", "Y"]` |
| `help` | a hint shown under the box |

Numbers always arrive as decimals (`3` becomes `3.0`), so `inputs.depth / 2` is `1.5`, not `1`.
A `position` arrives as a map: `inputs.corner.x`, `inputs.corner.y`, `inputs.corner.z`.

### `ctx`: what the tool can see

| field | meaning |
|---|---|
| `ctx.job` | the loaded G-code as a list of lines (`""` when no job is loaded) |
| `ctx.job_name` | its file name, e.g. `"sign.nc"` |
| `ctx.pos` | the work position: `ctx.pos.x`, `ctx.pos.y`, `ctx.pos.z` (mm) |
| `ctx.mpos` | the machine position (mm) |
| `ctx.units` | the units the user sees: `"mm"` or `"in"` |

The job's own numbers are in the file's units: a Carbide Create file with `G20` is in inches.

### What `run` returns

A map with any of these:

| field | meaning |
|---|---|
| `gcode` | generate tools: the G-code, as a list of lines (or one text) |
| `job` | transform tools: the new job, as a list of lines (or one text) |
| `name` | transform tools, optional: file name for the new job |
| `message` | a short note shown to the user |
| `warnings` | a list of warnings shown to the user |
| `data` | anything else (shown to developers only) |

To stop with an error message, use `throw "The depth must be more than 0.";`.
`print("...")` lines are added to the message (handy while testing).

## Helpers for G-code

| helper | example | result |
|---|---|---|
| `parse_words(line)` | `parse_words("G1 X1.5 F300")` | list of `#{letter, value, text}`: `G 1`, `X 1.5`, `F 300` |
| `get_word(line, letter)` | `get_word("G1 X1.5 F300", "F")` | `300.0`, or `()` when missing |
| `has_word(line, letter)` | `has_word("G0 Z5", "X")` | `false` |
| `set_word(line, letter, value, decimals)` | `set_word("G1X1F300", "F", 150, 1)` | `"G1X1F150"` (replaces it, or adds it at the end; comments kept) |
| `remove_word(line, letter)` | `remove_word("M3 S18000", "S")` | `"M3"` |
| `strip_comment(line)` | `strip_comment("G0 X1 (move)")` | `"G0 X1"` |
| `comment_of(line)` | `comment_of("G0 X1 (move)")` | `"(move)"` |
| `clean_line(line)` | `clean_line(" g0 x1 ; go")` | `"G0X1"` (what is sent to GRBL; `""` for nothing) |
| `fmt(number, decimals)` | `fmt(1.50, 3)` | `"1.5"` (trailing zeros removed; `fmt(x)` = 3 decimals) |
| `num(x)` | `num("2.5")` | `2.5` (text or whole number to decimal) |
| `mm_to_in(x)`, `in_to_mm(x)` | `in_to_mm(0.5)` | `12.7` |
| `lines(text)`, `join_lines(list)` | | split text into lines / join lines into text |
| `analyze(job)` | `analyze(ctx.job)` | `#{lines, units, est_min, feeds: [min, max], tools, warnings, bounds: #{min_x, max_x, min_y, max_y, min_z, max_z}}` (mm; `bounds` is `()` if nothing cuts) |

Rhai's own functions work too: `line.contains("G20")`, `line.to_upper()`, `x.abs()`,
`x.sqrt()`, `x.floor()`, `list.len()`, `list.push(item)`, `for line in ctx.job { ... }`,
`if a > b { ... } else { ... }`, `loop { ...; break; }`.

## Rules and limits

Plug-ins can't read or write files, use the network, load other scripts or run `eval`. A
script that runs too long (about 15 seconds, or an endless loop) is stopped with a message.
RouterCraft never runs a plug-in's G-code by itself: generated G-code is shown first, and a
transformed job is loaded as a new job that you start yourself.

## Asking an AI to write a plug-in

Paste this page, then something like:

> Write a RouterCraft plug-in (.rhai) that ... It should be a "transform" / "generate" / "check"
> tool with these inputs: ... Lengths are mm. Follow the plug-in guide exactly: use `value:`
> for starting values, return a map, and use `throw` for errors.

If RouterCraft lists it as "not working", paste the description it shows back to the AI.

## Example 1: Surfacing pattern (generate)

Saved as `crates/gantry-tools/examples/plugins/surfacing-pattern.rhai`.

```rhai
// Surfacing pattern - a "generate" plug-in for RouterCraft.
// Makes G-code that flattens a rectangle starting at X0 Y0 (front-left corner), going
// back and forth along X. RouterCraft shows the G-code and runs it when you confirm.

fn info() {
    #{
        name: "Surfacing pattern",
        summary: "Flattens a rectangle from X0 Y0 with a back-and-forth pattern.",
        kind: "generate",
        inputs: [
            #{ id: "width",    label: "Width (X)",      type: "number", unit: "mm", value: 200.0 },
            #{ id: "length",   label: "Length (Y)",     type: "number", unit: "mm", value: 150.0 },
            #{ id: "bit",      label: "Bit diameter",   type: "number", unit: "mm", value: 25.4 },
            #{ id: "stepover", label: "Stepover (%)",   type: "number", value: 40.0 },
            #{ id: "depth",    label: "Depth",          type: "number", unit: "mm", value: 0.5 },
            #{ id: "feed",     label: "Feed (mm/min)",  type: "number", value: 2500.0 },
            #{ id: "rpm",      label: "Spindle (rpm)",  type: "number", value: 18000.0 },
            #{ id: "safe_z",   label: "Safe Z",         type: "number", unit: "mm", value: 5.0 }
        ]
    }
}

fn run(inputs, ctx) {
    // Check the numbers before making anything.
    if inputs.width <= 0.0 || inputs.length <= 0.0 { throw "Width and length must be more than 0."; }
    if inputs.bit <= 0.0 { throw "Bit diameter must be more than 0."; }
    if inputs.stepover < 5.0 || inputs.stepover > 90.0 { throw "Stepover should be 5 to 90 %."; }
    if inputs.depth <= 0.0 || inputs.depth > 3.0 { throw "Depth should be more than 0 and at most 3 mm."; }

    let step = inputs.bit * inputs.stepover / 100.0;
    let g = [];
    g.push("(Surfacing " + fmt(inputs.width) + " x " + fmt(inputs.length) + " mm, depth " + fmt(inputs.depth) + ")");
    g.push("G21 G90 G17");                       // millimeters, absolute
    g.push("M3 S" + fmt(inputs.rpm, 0));         // spindle on
    g.push("G0 Z" + fmt(inputs.safe_z));
    g.push("G0 X0 Y0");
    g.push("G1 Z" + fmt(-inputs.depth) + " F" + fmt(inputs.feed / 4.0, 0));   // plunge slowly

    let y = 0.0;
    let left_to_right = true;
    g.push("F" + fmt(inputs.feed, 0));
    loop {
        let x = if left_to_right { inputs.width } else { 0.0 };
        g.push("G1 X" + fmt(x) + " Y" + fmt(y));
        if y >= inputs.length { break; }
        y += step;
        if y > inputs.length { y = inputs.length; }   // last row on the far edge
        g.push("G1 X" + fmt(x) + " Y" + fmt(y));
        left_to_right = !left_to_right;
    }
    g.push("G0 Z" + fmt(inputs.safe_z));
    g.push("M5");                                  // spindle off

    #{ gcode: g, message: "Surfacing pattern: " + g.len() + " lines." }
}
```

## Example 2: Feed scaler (transform)

Saved as `crates/gantry-tools/examples/plugins/feed-scaler.rhai`.

```rhai
// Feed scaler - a "transform" plug-in for RouterCraft.
// Makes a copy of the loaded job with every feed (F word) multiplied by a factor.
// 0.8 = 20 % slower, 1.25 = 25 % faster. Rapids (G0) have no F word, so they don't change.

// 1. Describe the tool: its name, what it does, and the boxes the user fills in.
fn info() {
    #{
        name: "Feed scaler",
        summary: "Copies the job with every feed multiplied by a factor.",
        kind: "transform",
        inputs: [
            #{ id: "factor", label: "Multiply feeds by", type: "number", value: 1.0,
               help: "0.8 = 20% slower, 1.25 = 25% faster" },
            #{ id: "max_feed", label: "Never faster than (mm/min)", type: "number", value: 5000.0,
               help: "Safety cap. In inch files this is converted to in/min." }
        ]
    }
}

// 2. Do the work. `inputs` holds what the user typed; `ctx.job` is the loaded file as a list of lines.
fn run(inputs, ctx) {
    if inputs.factor <= 0.0 {
        throw "The factor must be more than 0.";
    }
    let inches = false;          // the file's units decide what F means
    let changed = 0;
    let capped = 0;
    let out = [];
    for line in ctx.job {
        let code = clean_line(line);
        if code.contains("G20") { inches = true; }
        if code.contains("G21") { inches = false; }

        let f = get_word(line, "F");          // () when the line has no F word
        if f != () {
            let limit = if inches { mm_to_in(inputs.max_feed) } else { inputs.max_feed };
            let new_f = f * inputs.factor;
            if new_f > limit { new_f = limit; capped += 1; }
            line = set_word(line, "F", new_f, 1);   // keeps the rest of the line as it was
            changed += 1;
        }
        out.push(line);
    }

    let warnings = [];
    if capped > 0 {
        warnings.push(capped + " feeds were capped at the maximum feed.");
    }
    #{
        job: out,
        message: "Changed " + changed + " feeds (x" + fmt(inputs.factor, 3) + ").",
        warnings: warnings
    }
}
```

## For developers

The plug-in host is `gantry_tools::plugins` (compile, `info()`, sandboxed `run()`), listed
and run through `gantry_tools::tools::{list_tools, run_tool}` with ids `plugin:<file stem>`.
`ToolContext::plugin_dir` must point at the plug-in folder. Plug-ins are re-read on every
`tools_list` and `tool_run`, so edits take effect without restarting RouterCraft.
