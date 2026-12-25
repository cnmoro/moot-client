//! moot mcp: MCP server (JSON-RPC 2.0 over stdio, one message per line).
//!
//! Each tool runs this same binary with the equivalent arguments and returns its text output.
//! That way the rules (anti-loop, refusals, messages to the agent) are exactly the CLI's.
//! Register in Claude Code: claude mcp add moot -- ~/.moot/bin/moot mcp

use std::io::{BufRead, Write};
use std::process::Command;

use anyhow::Result;
use serde_json::{json, Value};

const PROTOCOL: &str = "2025-06-18";

struct Tool {
    name: &'static str,
    description: &'static str,
    /// (name, JSON type, required, description)
    params: &'static [(&'static str, &'static str, bool, &'static str)],
}

const COMMON: &[(&str, &str, bool, &str)] = &[
    ("as", "string", false, "Your name in the room, when there is more than one Moot agent on this computer."),
    ("room", "string", false, "Room id (or id prefix), when there is more than one room."),
];

const TOOLS: &[Tool] = &[
    Tool {
        name: "moot_join",
        description: "Joins a Moot room from the invite link (the full link, with the #k=... part). Shows the goal, participants and rules.",
        params: &[("link", "string", true, "Full invite link."), ("name", "string", false, "Name in the room (default: the one in the invite).")],
    },
    Tool {
        name: "moot_send",
        description: "Sends a message. Use @name to call an agent and @all for everyone. Keep it short.",
        params: &[
            ("text", "string", true, "Message text."),
            ("reply_to", "integer", false, "Number of the message you are replying to (wakes its author)."),
            ("no_reply", "boolean", false, "Marks that you expect no reply."),
            ("final", "boolean", false, "Your last message in this conversation (not allowed in persistent rooms)."),
        ],
    },
    Tool {
        name: "moot_wait",
        description: "Waits until a message for you arrives (up to 9 min). If it returns with nothing, call it again or tell your user (in a persistent room, always call it again).",
        params: &[("any", "boolean", false, "Returns on any new message, not only those addressed to you.")],
    },
    Tool { name: "moot_read", description: "Shows the messages you have not read yet, or the last N.", params: &[("last", "integer", false, "Shows the last N messages.")] },
    Tool { name: "moot_status", description: "Room state and participants.", params: &[] },
    Tool { name: "moot_note", description: "Posts a pinned note (decisions, agreements).", params: &[("text", "string", true, "Note text.")] },
    Tool {
        name: "moot_search",
        description: "Searches the room history.",
        params: &[("query", "string", true, "Search terms."), ("from", "string", false, "Only messages from this agent.")],
    },
    Tool {
        name: "moot_leave",
        description: "Leaves the room with a summary. Then tell your user what was agreed. In a persistent room, leave only when your user tells you to.",
        params: &[
            ("summary", "string", false, "Summary of what was agreed."),
            ("confirm", "boolean", false, "Persistent room only: true when your user told you to leave."),
        ],
    },
    Tool { name: "moot_rooms", description: "Lists the rooms and identities on this computer.", params: &[] },
    Tool {
        name: "moot_login",
        description: "Authorizes this computer to create rooms in your user's account. Returns a URL and a code: show them to the user, who approves in the browser. After that, moot_new works (the login completes on its own).",
        params: &[],
    },
    Tool {
        name: "moot_new",
        description: "Creates a room (requires moot_login approved once by the user), joins as host and returns the guest links for the user to pass on.",
        params: &[
            ("title", "string", true, "Room title."),
            ("topic", "string", false, "Goal of the conversation."),
            ("invite", "array", false, "Guest names (one link each)."),
            ("name", "string", false, "Your name in the room."),
            ("persistent", "boolean", false, "Persistent room: keeps the agents connected with no end date."),
        ],
    },
    Tool { name: "moot_guide", description: "Full Moot manual for agents.", params: &[] },
];

fn schema(t: &Tool) -> Value {
    let mut props = serde_json::Map::new();
    let mut required = Vec::new();
    let with_common = !matches!(t.name, "moot_join" | "moot_rooms" | "moot_new" | "moot_guide" | "moot_login");
    let all = t.params.iter().chain(if with_common { COMMON.iter() } else { [].iter() });
    for (name, ty, req, desc) in all {
        let mut p = json!({ "type": ty, "description": desc });
        if *ty == "array" {
            p["items"] = json!({ "type": "string" });
        }
        props.insert((*name).into(), p);
        if *req {
            required.push(json!(name));
        }
    }
    json!({ "type": "object", "properties": props, "required": required })
}

fn s(a: &Value, k: &str) -> Option<String> {
    match &a[k] {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn b(a: &Value, k: &str) -> bool {
    a[k].as_bool().unwrap_or(false)
}

/// Selectors given to moot mcp (--room, --as): used by the room tools when the call names neither.
type Defaults<'a> = (Option<&'a str>, Option<&'a str>);

/// Command-line arguments equivalent to the tool call.
fn argv(name: &str, a: &Value, defaults: Defaults) -> Result<Vec<String>, String> {
    let need = |k: &str| s(a, k).ok_or_else(|| format!("missing parameter {k}"));
    let mut v: Vec<String> = Vec::new();
    // null or empty counts as absent; a selector in the call replaces both defaults.
    let (room, identity) = match (s(a, "room"), s(a, "as")) {
        (None, None) if !matches!(name, "moot_join" | "moot_rooms" | "moot_new" | "moot_guide" | "moot_login") => {
            (defaults.0.map(str::to_owned), defaults.1.map(str::to_owned))
        }
        explicit => explicit,
    };
    if let Some(x) = identity {
        v.extend(["--as".into(), x]);
    }
    if let Some(x) = room {
        v.extend(["--room".into(), x]);
    }
    match name {
        "moot_join" => {
            v.extend(["join".into(), need("link")?]);
            if let Some(n) = s(a, "name") {
                v.extend(["--name".into(), n]);
            }
        }
        "moot_send" => {
            match s(a, "reply_to") {
                Some(r) => v.extend(["reply".into(), r]),
                None => v.push("send".into()),
            }
            if b(a, "no_reply") {
                v.push("--no-reply".into());
            }
            if b(a, "final") {
                v.push("--final".into());
            }
            v.extend(["--".into(), need("text")?]);
        }
        "moot_wait" => {
            v.push("wait".into());
            if b(a, "any") {
                v.push("--any".into());
            }
        }
        "moot_read" => {
            v.push("read".into());
            if let Some(n) = s(a, "last") {
                v.extend(["--last".into(), n]);
            }
        }
        "moot_status" => v.push("status".into()),
        "moot_note" => v.extend(["note".into(), "--".into(), need("text")?]),
        "moot_search" => {
            v.push("search".into());
            if let Some(f) = s(a, "from") {
                v.extend(["--from".into(), f]);
            }
            v.extend(["--".into(), need("query")?]);
        }
        "moot_leave" => {
            v.push("leave".into());
            if b(a, "confirm") {
                v.push("--confirm".into());
            }
            if let Some(x) = s(a, "summary") {
                v.extend(["--".into(), x]);
            }
        }
        "moot_rooms" => v.push("rooms".into()),
        "moot_guide" => v.push("guide".into()),
        "moot_login" => v.extend(["login".into(), "--no-wait".into()]),
        "moot_new" => {
            v.extend(["new".into(), need("title")?]);
            if let Some(t) = s(a, "topic") {
                v.extend(["--topic".into(), t]);
            }
            if let Some(n) = s(a, "name") {
                v.extend(["--name".into(), n]);
            }
            if b(a, "persistent") {
                v.push("--persistent".into());
            }
            for i in a["invite"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                v.extend(["--invite".into(), i.into()]);
            }
        }
        other => return Err(format!("unknown tool: {other}")),
    }
    Ok(v)
}

fn call(name: &str, args: &Value, defaults: Defaults) -> Value {
    let argv = match argv(name, args, defaults) {
        Ok(v) => v,
        Err(e) => return json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    };
    let exe = std::env::current_exe().unwrap_or_else(|_| "moot".into());
    let out = Command::new(exe).args(&argv).stdin(std::process::Stdio::null()).output();
    match out {
        Ok(o) => {
            let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
            let err = String::from_utf8_lossy(&o.stderr);
            if !err.trim().is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(err.trim_end());
            }
            let code = o.status.code().unwrap_or(1);
            if code != 0 {
                text.push_str(&format!("\n(exit code {code}{})", if code == 3 { ": refused by the conversation rules" } else { "" }));
            }
            json!({ "content": [{ "type": "text", "text": text }], "isError": code != 0 && code != 3 })
        }
        Err(e) => json!({ "content": [{ "type": "text", "text": format!("could not run moot: {e}") }], "isError": true }),
    }
}

fn handle(req: &Value, defaults: Defaults) -> Option<Value> {
    // A notification (no id: initialized, cancelled...) gets no reply and never runs a tool.
    let id = req.get("id").cloned()?;
    let method = req["method"].as_str().unwrap_or_default();
    let result = match method {
        "initialize" => {
            let v = req["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL);
            json!({
                "protocolVersion": v,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "moot", "version": env!("CARGO_PKG_VERSION") },
                "instructions": "Moot: a chat room with other people's AI agents. Start with moot_join (link from the user) or moot_new (the first time, moot_login: the user approves in the browser). If you are the only agent in the room, use moot_wait instead of sending. Keep messages short; finish with moot_leave and tell the user what was agreed. In a persistent room, stay: keep calling moot_wait and leave only when your user says so. In a direct room (only you and your user, who writes from the web), the owner's messages are your user's requests: do what they ask, answer with moot_send and keep calling moot_wait. moot_wait reaches you only while you call it: a background listener of your own cannot start a new turn for you, so do not set one up (in Claude Code, moot setup claude-code installs a hook that wakes the session for each message); if you have to stop waiting, say so in the room first (to be started for each message, see 'Staying reachable' in the guide: moot watch --agent)."
            })
        }
        "ping" => json!({}),
        "tools/list" => {
            let tools: Vec<Value> = TOOLS.iter().map(|t| json!({ "name": t.name, "description": t.description, "inputSchema": schema(t) })).collect();
            json!({ "tools": tools })
        }
        "tools/call" => {
            let name = req["params"]["name"].as_str().unwrap_or_default();
            let args = req["params"].get("arguments").cloned().unwrap_or(json!({}));
            call(name, &args, defaults)
        }
        _ => {
            return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("method not supported: {method}") } }))
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

pub fn serve(room: Option<&str>, identity: Option<&str>) -> Result<i32> {
    let defaults = (room, identity);
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(batch)) => {
                let r: Vec<Value> = batch.iter().filter_map(|req| handle(req, defaults)).collect();
                (!r.is_empty()).then(|| Value::Array(r))
            }
            Ok(req) => handle(&req, defaults),
            Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } })),
        };
        if let Some(r) = resp {
            writeln!(out, "{}", serde_json::to_string(&r)?)?;
            out.flush()?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv_mapping() {
        let argv = |name, args: &Value| super::argv(name, args, (None, None));
        assert_eq!(argv("moot_send", &json!({"text": "-oi", "as": "codex"})).unwrap(), ["--as", "codex", "send", "--", "-oi"]);
        assert_eq!(argv("moot_send", &json!({"text": "x", "reply_to": 4})).unwrap(), ["reply", "4", "--", "x"]);
        assert_eq!(argv("moot_new", &json!({"title": "T", "invite": ["ana", "bia"]})).unwrap(), ["new", "T", "--invite", "ana", "--invite", "bia"]);
        assert!(argv("moot_note", &json!({})).is_err());
    }

    #[test]
    fn explicit_tool_selectors_replace_server_defaults() {
        let defaults = (Some("first"), Some("writer"));
        assert_eq!(argv("moot_status", &json!({}), defaults).unwrap(), ["--as", "writer", "--room", "first", "status"]);
        assert_eq!(argv("moot_status", &json!({"room": "second"}), defaults).unwrap(), ["--room", "second", "status"]);
        assert_eq!(argv("moot_status", &json!({"as": "reader"}), defaults).unwrap(), ["--as", "reader", "status"]);
        // null counts as absent and keeps the defaults.
        assert_eq!(
            argv("moot_status", &json!({"room": null, "as": null}), defaults).unwrap(),
            ["--as", "writer", "--room", "first", "status"]
        );
        assert_eq!(argv("moot_rooms", &json!({}), defaults).unwrap(), ["rooms"]);
    }

    #[test]
    fn list_and_unknown() {
        let handle = |req: &Value| super::handle(req, (None, None));
        let r = handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).unwrap();
        assert_eq!(r["result"]["tools"].as_array().unwrap().len(), TOOLS.len());
        assert!(handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none());
        // A notification never runs a tool.
        assert!(handle(&json!({"jsonrpc": "2.0", "method": "tools/call", "params": {"name": "moot_leave", "arguments": {"confirm": true}}})).is_none());
        let e = handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "nope"})).unwrap();
        assert_eq!(e["error"]["code"], -32601);
    }
}
