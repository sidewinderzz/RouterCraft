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
