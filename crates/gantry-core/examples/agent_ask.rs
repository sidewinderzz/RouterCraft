//! Try the agent from a terminal: `cargo run -p gantry-core --example agent_ask -- "<request>"`.
//! Uses Claude Code if it's installed (or an API key saved in <data>/agent/api-key).
//! GANTRY_DATA_DIR picks the data folder (default: a scratch folder).
use gantry_core::api::{Api, Host};
use gantry_core::Event;
use serde_json::{json, Value};
use std::sync::Arc;

struct NoHost;
impl Host for NoHost {
    fn simulator(&self) -> Box<dyn gantry_core::Transport> {
        unimplemented!()
    }
}

fn main() {
    let text = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    let dir = std::env::var_os("GANTRY_DATA_DIR").map(Into::into).unwrap_or_else(|| std::env::temp_dir().join("gantry-agent-try"));
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    let sink: gantry_core::Sink = Arc::new(move |e: Event| {
        if let Event::Agent { entry } = e {
            let _ = tx.send(entry);
        }
    });
    let api = Api::new(dir, sink, Arc::new(NoHost));
    let st = api.call("agent_status", &json!({})).unwrap();
    eprintln!("claude: {} {}", st["cli"]["path"], st["cli"]["version"]);
    if let Some(imgs) = std::env::var("GANTRY_IMAGES").ok() {
        let ids: Vec<&str> = imgs.split(',').collect();
        println!("{}", api.call("agent_ask", &json!({ "text": text, "images": ids })).unwrap());
    } else {
        println!("{}", api.call("agent_ask", &json!({ "text": text })).unwrap());
    }
    for e in rx {
        println!("[{}] {}", e["kind"].as_str().unwrap_or(""), e["text"].as_str().unwrap_or(""));
        if e["kind"] == "done" {
            break;
        }
    }
    // Keep the MCP bridge up for poking at it by hand (see <data>/agent/work/gantry-mcp.json).
    if let Some(secs) = std::env::var("GANTRY_HOLD").ok().and_then(|s| s.parse::<u64>().ok()) {
        std::thread::sleep(std::time::Duration::from_secs(secs));
    }
}
