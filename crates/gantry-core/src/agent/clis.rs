//! Agent programs installed on this PC that RouterCraft can drive headless, each signed in with
//! the user's own account: Claude Code, OpenAI Codex CLI and Google Gemini CLI. Every one of
//! them reaches RouterCraft's tools through the same local MCP bridge (mcp.rs), so they all get the
//! same abilities and the same "never move the machine" limit.
//!
//! Claude Code keeps its own runner in mod.rs (it was first, and resumes sessions). Codex and
//! Gemini run here: prompt on stdin, JSON lines on stdout, the last few chat turns given as
//! a recap so a follow-up ("make it deeper") still knows what "it" is.

use super::{hide_window, own_group, push, Agent};
use crate::api::Api;
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

pub struct Kind {
    pub id: &'static str,
    pub label: &'static str,
    /// Settings key for a path typed by hand.
    pub pref: &'static str,
    /// Environment variable that overrides the path (tests).
    pub env: &'static str,
    /// Program names on Windows and elsewhere.
    pub win: &'static [&'static str],
    pub unix: &'static [&'static str],
    /// How to install and sign in, for the panel.
    pub install: &'static str,
}

/// In the order "auto" tries them.
pub const KINDS: &[Kind] = &[
    Kind {
        id: "claude",
        label: "Claude Code",
        pref: "agentClaudePath",
        env: "GANTRY_CLAUDE",
        win: &["claude.exe", "claude.cmd"],
        unix: &["claude"],
        install: "Install Claude Code, then run `claude` once in a terminal to sign in.",
    },
    Kind {
        id: "codex",
        label: "Codex CLI",
        pref: "agentCodexPath",
        env: "GANTRY_CODEX",
        win: &["codex.exe", "codex.cmd"],
        unix: &["codex"],
        install: "Install OpenAI's Codex CLI (npm i -g @openai/codex), then run `codex` once to sign in.",
    },
    Kind {
        id: "gemini",
        label: "Gemini CLI",
        pref: "agentGeminiPath",
        env: "GANTRY_GEMINI",
        win: &["gemini.exe", "gemini.cmd"],
        unix: &["gemini"],
        install: "Install Google's Gemini CLI (npm i -g @google/gemini-cli), then run `gemini` once to sign in.",
    },
];

/// The settings that say which program to start.
pub fn program_prefs() -> impl Iterator<Item = &'static str> {
    KINDS.iter().map(|k| k.pref)
}

pub fn kind(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.id == id)
}

/// Where a program is: Settings, the env override, the usual install places, then PATH.
pub fn find(api: &Api, k: &Kind) -> Option<PathBuf> {
    if let Some(p) = api.prefs().get(k.pref).and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
        return Some(PathBuf::from(p.trim()));
    }
    if let Some(p) = std::env::var_os(k.env) {
        return Some(PathBuf::from(p));
    }
    let names = if cfg!(windows) { k.win } else { k.unix };
    let mut cands: Vec<PathBuf> = vec![];
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from);
    if let Some(h) = &home {
        for n in names {
            cands.push(h.join(".local").join("bin").join(n));
            if k.id == "claude" {
                cands.push(h.join(".claude").join("local").join(n));
            }
        }
    }
    if let Some(a) = std::env::var_os("APPDATA") {
        for n in names {
            cands.push(PathBuf::from(&a).join("npm").join(n));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for d in std::env::split_paths(&path) {
            for n in names {
                cands.push(d.join(n));
            }
        }
    }
    cands.into_iter().find(|p| p.is_file())
}

pub fn version(exe: &Path) -> String {
    let mut cmd = Command::new(exe);
    cmd.arg("--version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    hide_window(&mut cmd);
    cmd.output().map(|o| String::from_utf8_lossy(&o.stdout).trim().lines().next().unwrap_or("").to_string()).unwrap_or_default()
}

/// The last few turns of the chat, so a CLI that starts fresh each time keeps the thread.
fn recap(ag: &Agent) -> String {
    let st = ag.st.lock().unwrap();
    let mut lines: Vec<String> = st
        .log
        .iter()
        .rev()
        .filter_map(|e| {
            let t = e.get("text").and_then(Value::as_str)?.trim();
            match e.get("kind").and_then(Value::as_str)? {
                "user" if !t.is_empty() => Some(format!("User: {t}")),
                "text" if !t.is_empty() => Some(format!("You: {}", t.chars().take(1500).collect::<String>())),
                _ => None,
            }
        })
        .skip(1) // the message being sent now
        .take(10)
        .collect();
    lines.reverse();
    if lines.is_empty() {
        String::new()
    } else {
        format!("Earlier in this chat:\n{}\n\nNow:\n", lines.join("\n"))
    }
}

/// Run Codex or Gemini once with the prompt. Their tool calls into RouterCraft show in the chat
/// from the bridge itself, like Claude Code's.
pub fn run(api: &Api, ag: &Agent, id: &str, exe: &Path, prompt: &str, brief: &str) -> Result<(), String> {
    let (port, token) = ag.bridge(api)?;
    let url = format!("http://127.0.0.1:{port}/mcp");
    let work = super::dir(api).join("work");
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.current_dir(&work);
    match id {
        "codex" => {
            // Codex reads AGENTS.md from where it runs. The token goes in an environment
            // variable so it isn't on the command line.
            fs::write(work.join("AGENTS.md"), brief).map_err(|e| e.to_string())?;
            cmd.env("GANTRY_MCP_TOKEN", &token)
                .args(["exec", "--json", "--skip-git-repo-check", "--sandbox", "read-only"])
                .args(["-c", "approval_policy=\"never\""])
                .arg("-c")
                .arg(format!("mcp_servers.gantry.url=\"{url}\""))
                .args(["-c", "mcp_servers.gantry.bearer_token_env_var=\"GANTRY_MCP_TOKEN\""]);
            if let Some(m) = model(api, id) {
                cmd.args(["-m", &m]);
            }
            cmd.arg("-"); // prompt from stdin
        }
        "gemini" => {
            // Gemini reads GEMINI.md and the folder's .gemini/settings.json. Only RouterCraft's
            // server is trusted (no confirmations); its shell and file-writing tools are left out,
            // and so is fetching web pages: next to reading files, that could send one out.
            fs::write(work.join("GEMINI.md"), brief).map_err(|e| e.to_string())?;
            let gd = work.join(".gemini");
            fs::create_dir_all(&gd).map_err(|e| e.to_string())?;
            let settings = json!({
                "mcpServers": { "gantry": { "httpUrl": url, "headers": { "Authorization": format!("Bearer {token}") }, "trust": true, "timeout": 600000 } },
                "tools": { "core": ["read_file", "read_many_files", "glob", "search_file_content", "list_directory", "google_web_search"] },
            });
            crate::files::save_private(&gd.join("settings.json"), serde_json::to_string_pretty(&settings).unwrap()).map_err(|e| e.to_string())?;
            cmd.args(["--output-format", "stream-json", "--allowed-mcp-server-names", "gantry"]);
            if let Some(m) = model(api, id) {
                cmd.args(["-m", &m]);
            }
        }
        _ => return Err(format!("RouterCraft doesn't know how to run {id}.")),
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    own_group(&mut cmd);
    let label = kind(id).map(|k| k.label).unwrap_or(id);
    let mut child = cmd.spawn().map_err(|e| format!("Couldn't start {label} ({}): {e}", exe.display()))?;
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(format!("{}{prompt}", recap(ag)).as_bytes());
        // dropped here: end of input
    }
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    ag.watch(child);
    let err_text = Arc::new(Mutex::new(String::new()));
    let et = err_text.clone();
    std::thread::spawn(move || {
        for l in BufReader::new(err).lines().map_while(Result::ok) {
            let mut e = et.lock().unwrap();
            if e.len() < 4000 {
                e.push_str(&l);
                e.push('\n');
            }
        }
    });
    let mut said = false;
    let mut failed: Option<String> = None;
    // Gemini streams the answer in pieces; gather them and show whole paragraphs.
    let mut pending = String::new();
    let flush = |pending: &mut String, said: &mut bool| {
        let t = pending.trim().to_string();
        if !t.is_empty() {
            push(api, ag, json!({ "kind": "text", "text": t }));
            *said = true;
        }
        pending.clear();
    };
    for line in BufReader::new(out).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        match (id, ty) {
            ("codex", "item.completed") => {
                let item = v.get("item").cloned().unwrap_or(Value::Null);
                match item.get("type").and_then(Value::as_str).or_else(|| item.get("item_type").and_then(Value::as_str)) {
                    Some("agent_message") | Some("assistant_message") => {
                        pending = item.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                        flush(&mut pending, &mut said);
                    }
                    Some("command_execution") => {
                        push(api, ag, json!({ "kind": "tool", "text": "Ran a command" }));
                    }
                    Some("web_search") => push(api, ag, json!({ "kind": "tool", "text": "Searching the web" })),
                    _ => {}
                }
            }
            ("codex", "turn.failed") | ("codex", "error") => {
                let m = v.pointer("/error/message").or_else(|| v.get("message")).and_then(Value::as_str).unwrap_or("Codex stopped with an error.");
                failed = Some(m.to_string());
            }
            ("gemini", "message") => {
                let role = v.get("role").and_then(Value::as_str).unwrap_or("assistant");
                if role == "assistant" || role == "model" {
                    let c = v.get("content").and_then(Value::as_str).unwrap_or("");
                    if v.get("delta").and_then(Value::as_bool) == Some(true) {
                        pending.push_str(c);
                    } else {
                        pending.push_str(c);
                        flush(&mut pending, &mut said);
                    }
                }
            }
            ("gemini", "tool_use") => {
                flush(&mut pending, &mut said);
                let name = v.get("tool_name").and_then(Value::as_str).unwrap_or("");
                // RouterCraft's own tools are shown by the bridge as they run.
                if !name.contains("gantry") && !super::tools::list().iter().any(|t| t["name"] == name) {
                    push(api, ag, json!({ "kind": "tool", "text": super::label(name) }));
                }
            }
            ("gemini", "error") => {
                failed = Some(v.get("message").and_then(Value::as_str).unwrap_or("Gemini stopped with an error.").to_string());
            }
            ("gemini", "result") => {
                flush(&mut pending, &mut said);
                if v.get("status").and_then(Value::as_str) == Some("error") {
                    failed = Some(v.pointer("/error/message").and_then(Value::as_str).unwrap_or("Gemini stopped with an error.").to_string());
                }
            }
            _ => {}
        }
    }
    flush(&mut pending, &mut said);
    let status = ag.child.lock().unwrap().take().and_then(|mut c| c.wait().ok());
    if ag.st.lock().unwrap().stop {
        return Ok(());
    }
    let ok_exit = status.map(|s| s.success()).unwrap_or(false);
    if let Some(f) = failed.filter(|_| !ok_exit || !said) {
        return Err(format!("{label}: {f}{}", sign_in_hint(id, &f)));
    }
    if !ok_exit && !said {
        let e = err_text.lock().unwrap().trim().to_string();
        return Err(format!(
            "{label} stopped{}. {}{}",
            status.and_then(|s| s.code()).map(|c| format!(" (code {c})")).unwrap_or_default(),
            if e.is_empty() { "No message." } else { &e },
            sign_in_hint(id, &e)
        ));
    }
    push(api, ag, json!({ "kind": "done" }));
    Ok(())
}

fn model(api: &Api, id: &str) -> Option<String> {
    // The model box is shared; a Claude model name means nothing to the others.
    let m = api.prefs().get("agentModel").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())?.to_string();
    let fits = match id {
        "codex" => !m.starts_with("claude") && !m.starts_with("gemini"),
        "gemini" => m.starts_with("gemini"),
        _ => true,
    };
    fits.then_some(m)
}

fn sign_in_hint(id: &str, e: &str) -> String {
    let l = e.to_lowercase();
    if l.contains("login") || l.contains("auth") || l.contains("sign in") || l.contains("api key") || l.contains("credential") {
        format!(" Open a terminal and run `{id}` once to sign in.")
    } else {
        String::new()
    }
}
