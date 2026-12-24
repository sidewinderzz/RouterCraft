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
