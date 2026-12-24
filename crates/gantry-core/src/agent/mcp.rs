//! The bridge a local agent program (Claude Code, Codex, Gemini) uses to reach RouterCraft's tools: a tiny MCP server
//! ("Streamable HTTP", plain JSON replies) on 127.0.0.1 only, with a random token that only
//! the agent runs RouterCraft starts are given. It serves the same tools as the API backend.

use super::tools;
use crate::api::Api;
use base64::Engine;
use serde_json::{json, Value};
use std::io::Read;
use std::sync::{Arc, Weak};

pub struct Bridge {
    pub port: u16,
    pub token: String,
}

fn token() -> String {
    let mut b = [0u8; 24];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Start the bridge (once). Runs for the life of the app.
pub fn start(api: Weak<Api>) -> Result<Bridge, String> {
    let server = tiny_http::Server::http("127.0.0.1:0").map_err(|e| format!("Couldn't start the agent bridge: {e}"))?;
    let port = server.server_addr().to_ip().map(|a| a.port()).ok_or("agent bridge has no port")?;
    let tok = token();
    let want = format!("Bearer {tok}");
    let server = Arc::new(server);
    std::thread::Builder::new()
        .name("agent-mcp".into())
        .spawn(move || {
            for mut req in server.incoming_requests() {
                let auth_ok = req.headers().iter().any(|h| h.field.equiv("Authorization") && h.value.as_str() == want);
                // A web page can't reach this: no token, and a browser always sends Origin.
                let from_page = req.headers().iter().any(|h| h.field.equiv("Origin"));
                if !auth_ok || from_page {
                    let _ = req.respond(tiny_http::Response::from_string("forbidden").with_status_code(403));
                    continue;
                }
                if *req.method() != tiny_http::Method::Post {
                    let _ = req.respond(tiny_http::Response::from_string("").with_status_code(405));
                    continue;
                }
                let mut body = String::new();
                if req.as_reader().take(8 * 1024 * 1024).read_to_string(&mut body).is_err() {
                    let _ = req.respond(tiny_http::Response::from_string("bad body").with_status_code(400));
                    continue;
                }
                let Some(api) = api.upgrade() else { break };
                // Tool calls can take a while (CAM, simulation): answer on a worker thread.
                std::thread::spawn(move || {
                    let reply = handle(&api, &body);
                    let resp = match reply {
                        Some(v) => tiny_http::Response::from_string(v.to_string())
                            .with_header("Content-Type: application/json".parse::<tiny_http::Header>().unwrap()),
                        None => tiny_http::Response::from_string("").with_status_code(202),
                    };
                    let _ = req.respond(resp);
                });
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(Bridge { port, token: tok })
}

fn handle(api: &Api, body: &str) -> Option<Value> {
    let msg: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(e) => return Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } })),
    };
    if let Value::Array(batch) = &msg {
        let out: Vec<Value> = batch.iter().filter_map(|m| one(api, m)).collect();
        return (!out.is_empty()).then_some(Value::Array(out));
    }
    one(api, &msg)
}

fn one(api: &Api, m: &Value) -> Option<Value> {
    let id = m.get("id").cloned()?; // notifications get no reply
    let method = m.get("method").and_then(Value::as_str).unwrap_or("");
    let params = m.get("params").cloned().unwrap_or(json!({}));
    let ok = |result: Value| Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    match method {
        "initialize" => {
            let pv = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18").to_string();
            ok(json!({
                "protocolVersion": pv,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "gantry", "version": env!("CARGO_PKG_VERSION") },
                "instructions": "RouterCraft's CAM, tool library, height map and checks for this shop's CNC router. Start with shop_context.",
            }))
        }
        "ping" => ok(json!({})),
        "tools/list" => {
            let list: Vec<Value> = tools::list()
                .into_iter()
                .map(|t| json!({ "name": t["name"], "description": t["description"], "inputSchema": t["input_schema"] }))
                .collect();
            ok(json!({ "tools": list }))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            // A program that is still closing after Stop gets nothing more done.
            if !api.agent().is_some_and(|a| a.may_work()) {
                return ok(json!({ "content": [{ "type": "text", "text": "The user stopped this. Do nothing more." }], "isError": true }));
            }
            super::note_tool(api, &name, &args);
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tools::run(api, &name, &args))).unwrap_or_else(|_| Err(format!("{name} crashed inside RouterCraft.")));
            ok(match r {
                Ok(out) => {
                    let mut content = vec![json!({ "type": "text", "text": out.text })];
                    if let Some(png) = out.png {
                        content.push(json!({ "type": "image", "mimeType": "image/png", "data": base64::engine::general_purpose::STANDARD.encode(png) }));
                    }
                    json!({ "content": content, "isError": false })
                }
                Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
            })
        }
        _ => Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("unknown method {method}") } })),
    }
}
