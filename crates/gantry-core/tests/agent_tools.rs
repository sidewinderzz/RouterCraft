//! The AI agent's RouterCraft tools, end to end on a scratch data folder: make a job, draw,
//! set toolpaths from the tool library, check it (with the cut picture), trace a sketch.
use gantry_core::api::{Api, Host};
use serde_json::{json, Value};
use std::sync::Arc;

struct NoHost;
impl Host for NoHost {
    fn simulator(&self) -> Box<dyn gantry_core::Transport> {
        unimplemented!()
    }
}

fn api() -> (Arc<Api>, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("gantry-agent-test-{}-{}", std::process::id(), rand()));
    let _ = std::fs::remove_dir_all(&d);
    (Api::new(d.clone(), Arc::new(|_| {}), Arc::new(NoHost)), d)
}
fn rand() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos() as u64
}

fn tool(api: &Api, name: &str, input: Value) -> Value {
    let r = api.call("agent_tool", &json!({ "name": name, "input": input })).unwrap_or_else(|e| panic!("{name}: {e}"));
    let text = r["text"].as_str().unwrap();
    let mut v: Value = serde_json::from_str(text).unwrap_or(json!({ "raw": text }));
    if let Some(p) = r.get("png_b64").filter(|p| !p.is_null()) {
        v["_png"] = p.clone();
    }
    v
}

#[test]
fn draw_toolpath_and_check() {
    let (api, dir) = api();
    let ctx = tool(&api, "shop_context", json!({}));
    let lib = ctx["tool_library"].as_array().unwrap();
    assert!(lib.iter().any(|b| b["number"] == 201), "seeded library has #201");
    assert!(ctx["shop_rules"].as_str().unwrap().starts_with("# Shop rules"));
    // The assistant hears about a touch plate only when there is one, with the heights it has.
    let plate = |prefs: Value| {
        api.call("prefs_set", &json!({ "prefs": prefs })).unwrap();
        tool(&api, "shop_context", json!({}))["machine_setup"].clone()
    };
    assert_eq!((&ctx["machine_setup"]["touch_plate_mm"], &ctx["machine_setup"]["machine"]), (&Value::Null, &json!("GRBL router")));
    assert_eq!(plate(json!({ "touchPlate": "flat", "plateFlatMm": 19.0, "machineName": " " }))["touch_plate_mm"], json!({ "flat_on_top": 19.0 }));
    let m = plate(json!({ "touchPlate": "bitzero", "machineName": "Shop router" }));
    assert_eq!((&m["touch_plate_mm"], &m["machine"]), (&json!({ "flat_on_top": 15.5, "hooked_on_the_corner": 13.0 }), &json!("Shop router")));

    let f = tool(&api, "new_job", json!({ "name": "Sign", "width": 200.0, "height": 100.0, "thickness": 19.05, "material": "Softwood" }))["file"].as_str().unwrap().to_string();
    let added = tool(&api, "add_shapes", json!({ "file": f, "shapes": [
        { "kind": "rect", "x": 10.0, "y": 10.0, "w": 180.0, "h": 80.0, "r": 6.0, "name": "Outline" },
        { "kind": "circle", "cx": 30.0, "cy": 50.0, "d": 6.35 },
        { "kind": "rect", "x": 60.0, "y": 30.0, "w": 40.0, "h": 40.0 },
    ]}));
    let ids: Vec<String> = added["added"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap().to_string()).collect();
    let tp = tool(&api, "set_toolpaths", json!({ "file": f, "toolpaths": [
        { "type": "pocket", "shapes": [ids[2]], "bit": 201, "end_depth": 3.0 },
        { "type": "drill", "shapes": [ids[1]], "bit": 201, "end_depth": 5.0 },
        { "type": "contour", "shapes": [ids[0]], "bit": 201, "through": true, "side": "outside" },
    ]}));
    assert_eq!(tp["toolpaths_total"], 3);
    let chk = tool(&api, "check_job", json!({ "file": f }));
    println!("{}", serde_json::to_string_pretty(&chk).unwrap().chars().take(2500).collect::<String>());
    assert_eq!(chk["ok"], true, "{chk}");
    assert!((chk["deepest_mm"].as_f64().unwrap() - (19.05 + 0.254)).abs() < 0.05);
    let png = chk["_png"].as_str().expect("depth picture");
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(png).unwrap();
    assert_eq!(&bytes[1..4], b"PNG");
    std::fs::write(std::env::temp_dir().join("agent-check.png"), &bytes).unwrap();

    // Cut-out first is flagged.
    let sum = tool(&api, "job_summary", json!({ "file": f }));
    let ops: Vec<String> = sum["toolpaths"].as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap().to_string()).collect();
    tool(&api, "job_update", json!({ "file": f, "delete_toolpaths": [ops[0], ops[1]] }));
    tool(&api, "set_toolpaths", json!({ "file": f, "toolpaths": [{ "type": "pocket", "shapes": [ids[2]], "bit": 201, "end_depth": 3.0 }] }));
    let bad = tool(&api, "check_job", json!({ "file": f }));
    assert_eq!(bad["ok"], false);
    assert!(bad["problems"].to_string().contains("cut-out runs before"), "{bad}");

    // Too deep without through is refused at set-up.
    let e = api.call("agent_tool", &json!({ "name": "set_toolpaths", "input": { "file": f, "toolpaths": [{ "type": "pocket", "shapes": [ids[2]], "bit": 201, "end_depth": 25.0 }] } }));
    assert!(e.unwrap_err().contains("deeper than"));

    // Turn + mirror keep the shape count; a V-carve needs a V-bit.
    tool(&api, "transform_shapes", json!({ "file": f, "ids": [ids[2]], "rotate_deg": 90.0 }));
    let e = api.call("agent_tool", &json!({ "name": "set_toolpaths", "input": { "file": f, "toolpaths": [{ "type": "vcarve", "shapes": [ids[2]], "bit": 201 }] } }));
    assert!(e.unwrap_err().contains("V-bit"));

    // Text, if this machine has a font.
    if !gantry_cam::text::fonts().is_empty() {
        let t = tool(&api, "add_shapes", json!({ "file": f, "shapes": [{ "kind": "text", "text": "GO", "x": 120.0, "y": 40.0, "height": 20.0 }] }));
        assert!(t["added"][0]["box"][2].as_f64().unwrap() > 125.0);
    }

    // Export one file per bit.
    let ex = tool(&api, "export_gcode", json!({ "file": f, "split_by_bit": true }));
    assert!(!ex["files"].as_array().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn trace_a_sketch() {
    use base64::Engine;
    let (api, dir) = api();
    // 100x50 picture: a dark ring (letter O) on white.
    let (w, h) = (100usize, 50usize);
    let mut gray = vec![250u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let r = (((x as f64 - 50.0).powi(2) + (y as f64 - 25.0).powi(2)) as f64).sqrt();
            if (12.0..20.0).contains(&r) {
                gray[y * w + x] = 10;
            }
        }
    }
    let png = gantry_core::agent::tools::list(); // just to touch the module
    assert!(!png.is_empty());
    let b = base64::engine::general_purpose::STANDARD;
    let id = api.call("agent_image_save", &json!({ "w": w, "h": h, "gray_b64": b.encode(&gray), "png_b64": b.encode(b"\x89PNG fake") })).unwrap()["id"].as_str().unwrap().to_string();
    let f = tool(&api, "new_job", json!({ "name": "Trace", "width": 120.0, "height": 70.0, "thickness": 12.0 }))["file"].as_str().unwrap().to_string();
    let r = tool(&api, "trace_picture", json!({ "file": f, "image": id, "width_mm": 100.0, "x": 10.0, "y": 10.0 }));
    assert_eq!(r["shapes_added"], 1, "{r}");
    assert_eq!(r["holes"], 1, "{r}");
    let sum = tool(&api, "job_summary", json!({ "file": f }));
    let bx = sum["shapes"][0]["box"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect::<Vec<_>>();
    // Ring outer diameter ~40 px = 40 mm, centred at (60, 35).
    assert!((bx[2] - bx[0] - 40.0).abs() < 3.0 && ((bx[0] + bx[2]) / 2.0 - 60.0).abs() < 2.0, "{bx:?}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn help_bits_gcode_and_macros() {
    let (api, dir) = api();
    let help = api.call("agent_tool", &json!({ "name": "gantry_help", "input": {} })).unwrap();
    assert!(help["text"].as_str().unwrap().contains("touch plate"));

    // Tool library: add, update, refuse a duplicate, remove.
    let r = tool(&api, "tool_library", json!({ "action": "add", "bit": { "number": 46171, "name": "Amana 46171 1/4 in downcut", "kind": "downcut", "diameter_mm": 6.35, "rpm": 18000, "feed_mm_min": 2540, "plunge_mm_min": 508, "doc_mm": 3.175 } }));
    assert_eq!(r["bit"]["kind"], "flat");
    let lib = tool(&api, "tool_library", json!({ "action": "list" }));
    assert!(lib.as_array().unwrap().iter().any(|b| b["number"] == 46171 && b["id"] == "46171"));
    assert!(api.call("agent_tool", &json!({ "name": "tool_library", "input": { "action": "add", "bit": { "number": 46171, "name": "again", "diameter_mm": 6.35 } } })).is_err());
    assert!(api.call("agent_tool", &json!({ "name": "tool_library", "input": { "action": "update", "number": 46171, "bit": { "feed_mm_min": 60000 } } })).is_err(), "ipm typed as mm/min is refused");
    let r = tool(&api, "tool_library", json!({ "action": "update", "number": 46171, "bit": { "feed_mm_min": 3000 } }));
    assert_eq!(r["bit"]["feed_mm_min"], 3000);
    assert_eq!(r["bit"]["name"], "Amana 46171 1/4 in downcut");
    let v = api.call("agent_tool", &json!({ "name": "tool_library", "input": { "action": "add", "bit": { "number": 999, "name": "V no angle", "kind": "v", "diameter_mm": 12.7 } } }));
    assert!(v.is_err());
    // Numbers sent as text are stored as numbers; words are refused.
    let r = tool(&api, "tool_library", json!({ "action": "update", "number": 46171, "bit": { "feed_mm_min": "2800", "feeds": { "MDF": { "rpm": "16000" } } } }));
    assert_eq!((r["bit"]["feed_mm_min"].as_f64(), r["bit"]["feeds"]["MDF"]["rpm"].as_f64()), (Some(2800.0), Some(16000.0)), "{r}");
    assert!(api.call("agent_tool", &json!({ "name": "tool_library", "input": { "action": "update", "number": 46171, "bit": { "plunge_mm_min": "slow" } } })).is_err());
    tool(&api, "tool_library", json!({ "action": "remove", "number": 46171 }));
    let lib = tool(&api, "tool_library", json!({ "action": "list" }));
    assert!(!lib.as_array().unwrap().iter().any(|b| b["number"] == 46171));

    // Custom G-code: zero changes, $ commands and probing are refused.
    for bad in ["G21 G90\n$H\n", "G10 L20 P1 X0 Y0\n", "G21\nG38.2 Z-20 F100\n", "G92 X0\n", "$J=G91 X10 F500\n"] {
        let e = api.call("agent_tool", &json!({ "name": "write_gcode", "input": { "name": "bad", "gcode": bad } }));
        assert!(e.is_err(), "should refuse {bad:?}");
    }
    let prog = "G21 G90\nG0 Z5\nM3 S18000\nG0 X0 Y0\nG1 Z-0.5 F300\nG1 X100 F2000\nG1 Y20\nG1 X0\nG0 Z5\nM5\n";
    let r = tool(&api, "write_gcode", json!({ "name": "Surface test", "gcode": prog }));
    assert!(std::path::Path::new(r["file"].as_str().unwrap()).is_file());
    assert_eq!(r["cut_box_mm"]["max"][0], 100.0);
    assert!(r["warnings"].as_array().unwrap().is_empty(), "{r}");
    let r = tool(&api, "write_gcode", json!({ "name": "Cold", "gcode": "G21 G90\nG1 Z-1 F200\nG1 X10\n" }));
    let w = r["warnings"].to_string();
    assert!(w.contains("router") && w.contains("M3"), "{w}");

    // Macros: save, refuse a duplicate name, list.
    tool(&api, "macros", json!({ "action": "save", "name": "Lift 1 in", "description": "Lift the bit 1 in", "gcode": "G21 G91\nG0 Z25.4\nG90" }));
    assert!(api.call("agent_tool", &json!({ "name": "macros", "input": { "action": "save", "name": "Lift 1 in", "gcode": "G0 Z1" } })).is_err());
    assert!(api.call("agent_tool", &json!({ "name": "macros", "input": { "action": "save", "name": "Zero", "gcode": "G10 L20 P1 Z0" } })).is_err());
    let m = tool(&api, "macros", json!({ "action": "list" }));
    assert!(m.as_array().unwrap().iter().any(|x| x["name"] == "Lift 1 in"));
    let _ = std::fs::remove_dir_all(dir);
}

/// A stand-in Codex / Gemini: checks it was given RouterCraft's bridge, calls one RouterCraft tool
/// through it with the token, and answers in that program's JSON lines.
#[cfg(unix)]
#[test]
fn codex_and_gemini_reach_gantry_tools() {
    use std::os::unix::fs::PermissionsExt;
    for id in ["codex", "gemini"] {
        let (api, dir) = api();
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = if id == "codex" {
            r#"#!/bin/sh
cat > /dev/null
for a in "$@"; do case "$a" in mcp_servers.gantry.url=*) URL=$(echo "$a" | sed 's/^[^"]*"//; s/"$//');; esac; done
R=$(curl -s -X POST "$URL" -H "Authorization: Bearer $GANTRY_MCP_TOKEN" -H 'Content-Type: application/json' -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"gantry_help","arguments":{}}}')
case "$R" in *"touch plate"*) OK=yes;; *) OK=no;; esac
echo '{"type":"thread.started","thread_id":"t1"}'
echo "{\"type\":\"item.completed\",\"item\":{\"id\":\"i1\",\"type\":\"agent_message\",\"text\":\"help-read-$OK\"}}"
echo '{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}'
"#
        } else {
            r#"#!/bin/sh
cat > /dev/null
URL=$(sed -n 's/.*"httpUrl": "\([^"]*\)".*/\1/p' .gemini/settings.json)
AUTH=$(sed -n 's/.*"Authorization": "\([^"]*\)".*/\1/p' .gemini/settings.json)
R=$(curl -s -X POST "$URL" -H "Authorization: $AUTH" -H 'Content-Type: application/json' -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"gantry_help","arguments":{}}}')
case "$R" in *"touch plate"*) OK=yes;; *) OK=no;; esac
echo '{"type":"init","session_id":"s1","model":"gemini-x"}'
echo '{"type":"tool_use","tool_name":"gantry_help","tool_id":"a","parameters":{}}'
echo "{\"type\":\"message\",\"role\":\"assistant\",\"content\":\"help-\",\"delta\":true}"
echo "{\"type\":\"message\",\"role\":\"assistant\",\"content\":\"read-$OK\",\"delta\":true}"
echo '{"type":"result","status":"success","stats":{}}'
"#
        };
        let exe = bin.join(id);
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let pref = if id == "codex" { "agentCodexPath" } else { "agentGeminiPath" };
        std::fs::write(dir.join("prefs.json"), json!({ "agentBackend": id, pref: exe.to_string_lossy() }).to_string()).unwrap();
        let st = api.call("agent_status", &json!({})).unwrap();
        assert!(st["clis"].as_array().unwrap().iter().any(|c| c["id"] == id && !c["path"].is_null()), "{st}");
        let r = api.call("agent_ask", &json!({ "text": "how do I probe?" })).unwrap();
        assert_eq!(r["backend"], id);
        let mut text = String::new();
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let st = api.call("agent_status", &json!({})).unwrap();
            if !st["running"].as_bool().unwrap() {
                text = st["log"].to_string();
                break;
            }
        }
        assert!(text.contains("help-read-yes"), "{id}: {text}");
        assert!(text.contains("Reading RouterCraft's help"), "{id}: bridge call shows in the chat: {text}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Wait for the agent to finish; returns its chat.
fn finished(api: &Api, within: std::time::Duration) -> Value {
    let end = std::time::Instant::now() + within;
    loop {
        let st = api.call("agent_status", &json!({})).unwrap();
        if !st["running"].as_bool().unwrap() {
            return st["log"].clone();
        }
        assert!(std::time::Instant::now() < end, "still running: {st}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// With an API key RouterCraft runs the tool calls itself. A reply that was cut off or declined must
/// not run anything, and must not leave the conversation in a state the API refuses.
#[test]
fn a_cut_off_or_declined_reply_runs_nothing() {
    use std::sync::Mutex;
    use std::time::Duration;
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    std::env::set_var("GANTRY_ANTHROPIC_URL", format!("http://{}/v1/messages", server.server_addr()));
    let asked: Arc<Mutex<Vec<Value>>> = Default::default();
    let seen = asked.clone();
    std::thread::spawn(move || {
        let make = |id: &str, name: &str| json!({ "type": "tool_use", "id": id, "name": "new_job", "input": { "name": name, "width": 100, "height": 100, "thickness": 10 } });
        let mut replies = vec![
            json!({ "stop_reason": "max_tokens", "content": [{ "type": "text", "text": "Making it" }, make("t1", "Half")] }),
            json!({ "stop_reason": "refusal", "content": [] }),
            json!({ "stop_reason": "tool_use", "content": [make("t2", "Whole")] }),
            json!({ "stop_reason": "end_turn", "content": [{ "type": "text", "text": "Made it" }] }),
        ]
        .into_iter();
        for mut req in server.incoming_requests() {
            let mut b = String::new();
            req.as_reader().read_to_string(&mut b).unwrap();
            seen.lock().unwrap().push(serde_json::from_str(&b).unwrap());
            match replies.next() {
                Some(r) => req.respond(tiny_http::Response::from_string(r.to_string())).unwrap(),
                None => std::thread::sleep(Duration::from_secs(60)), // an answer that never comes
            }
        }
    });
    let (api, dir) = api();
    std::fs::create_dir_all(dir.join("agent")).unwrap();
    std::fs::write(dir.join("prefs.json"), json!({ "agentBackend": "api" }).to_string()).unwrap();
    std::fs::write(dir.join("agent/req-1.hdr"), "x-api-key: left behind by a crash").unwrap();
    api.call("agent_key_set", &json!({ "key": "sk-ant-test" })).unwrap();
    let ask = |t: &str| api.call("agent_ask", &json!({ "text": t })).unwrap();
    let within = Duration::from_secs(20);

    assert_eq!(ask("first")["backend"], "api");
    let log = finished(&api, within).to_string();
    assert!(log.contains("cut off"), "{log}");
    assert!(!dir.join("cam-jobs/Half.gcam").exists(), "a cut-off tool call ran");
    ask("second");
    assert!(finished(&api, within).to_string().contains("declined"));
    ask("third");
    assert!(finished(&api, within).to_string().contains("Made it"));
    assert!(dir.join("cam-jobs/Whole.gcam").exists());
    {
        let a = asked.lock().unwrap();
        let last = a.last().unwrap()["messages"].to_string();
        assert!(last.contains("first") && last.contains("third"));
        assert!(!last.contains("second"), "a declined question would be declined again: {last}");
        assert!(!last.contains("\"t1\""), "a tool call without a result is refused by the API: {last}");
        assert!(last.contains("tool_result") && !last.contains("\"content\":[]"), "{last}");
    }
    // Stop works while an answer is awaited, and leaves nothing behind.
    ask("fourth");
    while asked.lock().unwrap().len() < 5 {
        std::thread::sleep(Duration::from_millis(20));
    }
    let t = std::time::Instant::now();
    api.call("agent_stop", &json!({})).unwrap();
    finished(&api, within);
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    let left: Vec<_> = std::fs::read_dir(dir.join("agent")).unwrap().flatten().map(|e| e.file_name()).filter(|n| n.to_string_lossy().starts_with("req-")).collect();
    assert!(left.is_empty(), "{left:?}");
    let _ = std::fs::remove_dir_all(dir);
}

/// The programs npm installs are a script around the real one. Stop has to end both, and the
/// bridge does nothing more for one that is no longer wanted.
#[cfg(unix)]
#[test]
fn stop_ends_the_program_behind_the_script() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    let (api, dir) = api();
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("codex");
    let script = r#"#!/bin/sh
[ "$1" = "--version" ] && { echo "codex 1"; exit 0; }
cat > /dev/null
for a in "$@"; do case "$a" in mcp_servers.gantry.url=*) URL=$(echo "$a" | sed 's/^[^"]*"//; s/"$//');; esac; done
echo "$URL $GANTRY_MCP_TOKEN" > OUT.tmp && mv OUT.tmp OUT
sh -c 'sleep 30; echo done' &
wait
"#
    .replace("OUT", &dir.join("bridge").to_string_lossy());
    std::fs::write(&exe, script).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.join("prefs.json"), json!({ "agentBackend": "codex", "agentCodexPath": exe.to_string_lossy() }).to_string()).unwrap();
    api.call("agent_ask", &json!({ "text": "go" })).unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while !dir.join("bridge").exists() {
        assert!(std::time::Instant::now() < end, "the program never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    let bridge = std::fs::read_to_string(dir.join("bridge")).unwrap();
    let (url, token) = bridge.trim().split_once(' ').unwrap();
    let late = || {
        let out = std::process::Command::new("curl")
            .args(["-s", "-X", "POST", url, "-H", &format!("Authorization: Bearer {token}"), "-d"])
            .arg(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "gantry_help", "arguments": {} } }).to_string())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    assert!(late().contains("touch plate"), "the bridge works while the agent does");
    let t = std::time::Instant::now();
    api.call("agent_stop", &json!({})).unwrap();
    let log = finished(&api, Duration::from_secs(10)).to_string();
    assert!(t.elapsed() < Duration::from_secs(5), "Stop left the program running: {:?} {log}", t.elapsed());
    let r = late();
    assert!(r.contains("Do nothing more") && !r.contains("touch plate"), "{r}");
    let _ = std::fs::remove_dir_all(dir);
}
