//! JSON-RPC stdio server. Speaks 2026-07-28 `server/discover` and the
//! 2025-11-25 and 2025-06-18 initialize handshakes.

use crate::canon::stable;
use crate::contract::{self, Failure};
use crate::groups::{self, Switches};
use crate::json::{self, Value};
use crate::mcp_frame::{
    extract_primitive_id, is_valid_rpc_id, read_bounded_line, RawLine, MAX_MCP_LINE_BYTES,
};
use crate::tools;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::SystemTime;

/// Every published MCP revision this server answers. `initialize` echoes the
/// client's version when it is listed here; the tool calls it uses mean the
/// same thing in all of them (fields a revision lacks are ignored by clients).
pub const PROTOCOLS: &[&str] = &[
    "2026-07-28",
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];

pub(crate) const INSTRUCTIONS: &str = "Trammel answers two questions. Does this commit pass? Before a push, a merge or a hand-back, call verify_step with ref: \"HEAD\" (no ref tests the working tree as it is now); no plan is needed. It runs the tests in a clean copy, never in your tree, and keeps a receipt keyed by the exact tree, the command and the environment. Asked again for the same tree it answers at once from the receipt and says when it ran; rerun: true runs it again. Put the reply's evidence string in a claim. A reviewer calls find_receipt to see whether a suite passed on a commit, without running anything. A long run blocks until it ends (the host moves it to the background); pass waitSeconds for an early job_id, then call job_status once. In what order must several files change? start_plan saves a plan in dependency order with each step's id; verify_step with plan_id and step_id stores each outcome; complete_plan with verify: true and note closes it. To hand off mid-plan, add_note what is left. The next agent calls resume with the plan_id: it returns the notes and the next step. get_constraints lists rules earlier agents recorded. get_recipe returns a plan that worked for a similar goal. TRAMMEL_MCP_SURFACE=all adds claim_step, available_steps and record_steps for several agents on one plan.";

pub fn serve(store: Option<PathBuf>) -> Result<(), String> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let surface = std::env::var("TRAMMEL_MCP_SURFACE").unwrap_or_else(|_| "primary".into());
    let telemetry = std::env::var("TRAMMEL_TELEMETRY").ok().as_deref() == Some("1");
    let surface_all = surface == "all" || surface == "full";
    // Background verify jobs may outlive a call in this process.
    crate::jobs::enable();
    // A typo in TRAMMEL_TOOLS / TRAMMEL_DISABLE stops the server, so the
    // client shows it as failed instead of silently serving the wrong tools.
    let cwd = std::env::current_dir().unwrap_or_else(|_| path_buf_from("."));
    let mut live = match LiveGroups::start(&crate::root::find_root(&cwd)) {
        Ok(live) => live,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    // Each tool call runs on its own thread, so a verify that blocks for an
    // hour, or a job_status that waits for one, does not hold up cancel_job
    // or any other call. Replies are whole lines on a locked stdout.
    let mut calls: Vec<std::thread::JoinHandle<()>> = Vec::new();
    loop {
        calls.retain(|call| !call.is_finished());
        let line = match read_bounded_line(&mut reader, MAX_MCP_LINE_BYTES) {
            Ok(RawLine::Eof) => break,
            Ok(RawLine::TooLong(prefix)) => {
                let id = extract_primitive_id(&prefix);
                reply_err(id, -32600, "request line exceeds maximum size");
                continue;
            }
            Ok(RawLine::Bytes(raw)) => match String::from_utf8(raw) {
                Ok(text) => text,
                Err(_) => {
                    reply_err(None, -32700, "parse error: invalid UTF-8");
                    continue;
                }
            },
            Err(err) => {
                shut_down(calls);
                return Err(err.to_string());
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let message = match json::parse(line.trim()) {
            Ok(value) => value,
            Err(_) => {
                if !reply_err(None, -32700, "parse error") {
                    break;
                }
                continue;
            }
        };
        if !matches!(message, Value::Object(_)) {
            reply_err(None, -32600, "invalid request: expected JSON object");
            continue;
        }
        let id = crate::canon::get(&message, "id").cloned();
        if let Some(ref val) = id {
            if !is_valid_rpc_id(val) {
                reply_err(
                    None,
                    -32600,
                    "invalid request: id must be a string, number, or null",
                );
                continue;
            }
        }
        let method = crate::canon::get(&message, "method")
            .and_then(crate::canon::as_str)
            .unwrap_or("");
        if id.is_none() {
            continue;
        }
        let params = crate::canon::get(&message, "params")
            .cloned()
            .unwrap_or(Value::Object(vec![]));
        // An agent may edit the agent-tools block mid-session. Re-read it when
        // it changed and tell the client before answering.
        if live.refresh(surface_all) && !notify("notifications/tools/list_changed") {
            break;
        }
        let switches = &live.switches;
        let view = crate::present::View::from_env(switches);
        let ok = match method {
            "initialize" => reply(id, initialize(&params, switches, &view)),
            "server/discover" => reply(id, discover(&surface, switches, &view)),
            "tools/list" => reply(
                id,
                crate::canon::obj(vec![(
                    "tools",
                    Value::Array(catalogue(&surface, switches, &view)),
                )]),
            ),
            "tools/call" => {
                if let Err(msg) = validate_tool_call_params(&params) {
                    reply_err(id, -32602, msg)
                } else if runs_long(&params) {
                    let (switches, store) = (switches.clone(), store.clone());
                    calls.push(std::thread::spawn(move || {
                        let _ = reply(
                            id,
                            tool_call(&params, store.as_deref(), telemetry, &switches, &view),
                        );
                    }));
                    true
                } else {
                    reply(
                        id,
                        tool_call(&params, store.as_deref(), telemetry, switches, &view),
                    )
                }
            }
            "ping" => reply(id, Value::Object(vec![])),
            _ => reply_err(id, -32601, "method not found"),
        };
        if !ok {
            break;
        }
    }
    shut_down(calls);
    Ok(())
}

fn validate_tool_call_params(params: &Value) -> Result<(), &'static str> {
    if !matches!(params, Value::Object(_)) {
        return Err("invalid params: params must be a JSON object");
    }
    match crate::canon::get(params, "arguments") {
        None | Some(Value::Object(_) | Value::Null) => Ok(()),
        Some(_) => Err("invalid params: arguments must be a JSON object"),
    }
}

/// Calls that may wait for a test run: they get their own thread, so the
/// server still answers job_status, cancel_job and everything else
/// meanwhile. Other calls run in the order they arrive.
fn runs_long(params: &Value) -> bool {
    let name = crate::canon::get(params, "name")
        .and_then(crate::canon::as_str)
        .unwrap_or("");
    let args = crate::canon::get(params, "arguments");
    match name {
        "verify_step" | "verify_plan" | "job_status" => true,
        "complete_plan" => {
            args.and_then(|a| crate::canon::get(a, "verify"))
                .and_then(crate::canon::as_bool)
                == Some(true)
        }
        _ => false,
    }
}

/// The client went away: stop every job and test command, so no process
/// outlives the server, then let the calls in flight answer.
fn shut_down(calls: Vec<std::thread::JoinHandle<()>>) {
    crate::jobs::stop_all(std::time::Duration::from_secs(5));
    for call in calls {
        let _ = call.join();
    }
}

/// The tool groups in force: env vars (fixed for the session) plus the
/// project's AGENTS.md (or GEMINI.md fallback) `agent-tools` block, re-read when it changes.
struct LiveGroups {
    env_tools: Option<String>,
    env_disable: Option<String>,
    root: PathBuf,
    path: PathBuf,
    stamp: Option<(SystemTime, u64)>,
    switches: Switches,
}

fn config_path(root: &std::path::Path) -> PathBuf {
    let a = root.join("AGENTS.md");
    if a.is_file() {
        a
    } else {
        let g = root.join("GEMINI.md");
        if g.is_file() {
            g
        } else {
            a
        }
    }
}

impl LiveGroups {
    fn start(root: &std::path::Path) -> Result<LiveGroups, String> {
        let path = config_path(root);
        let mut live = LiveGroups {
            env_tools: std::env::var("TRAMMEL_TOOLS").ok(),
            env_disable: std::env::var("TRAMMEL_DISABLE").ok(),
            root: root.to_path_buf(),
            path,
            stamp: None,
            switches: Switches::default(),
        };
        live.stamp = live.stamp_now();
        live.switches = Switches::resolve(
            live.env_tools.as_deref(),
            live.env_disable.as_deref(),
            &live.read(),
        )?;
        Ok(live)
    }

    /// Modification time and size: a cheap test for "the file changed".
    fn stamp_now(&self) -> Option<(SystemTime, u64)> {
        let meta = std::fs::metadata(&self.path).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }

    fn read(&self) -> groups::AgentLines {
        std::fs::read_to_string(&self.path)
            .map(|text| groups::agent_lines(&text))
            .unwrap_or_default()
    }

    /// Re-read AGENTS.md (or GEMINI.md fallback) if it appeared, switched, or changed.
    /// True when the listing changed.
    fn refresh(&mut self, surface_all: bool) -> bool {
        let next_path = config_path(&self.root);
        let stamp = std::fs::metadata(&next_path)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        if next_path == self.path && stamp == self.stamp {
            return false;
        }
        self.path = next_path;
        self.stamp = stamp;
        // The env vars were checked at startup, so only file lines can be
        // wrong here, and those become warnings.
        let Ok(next) = Switches::resolve(
            self.env_tools.as_deref(),
            self.env_disable.as_deref(),
            &self.read(),
        ) else {
            return false;
        };
        let changed = next.listing(surface_all) != self.switches.listing(surface_all);
        self.switches = next;
        changed
    }
}

fn initialize(params: &Value, switches: &Switches, view: &crate::present::View) -> Value {
    let requested = crate::canon::get(params, "protocolVersion")
        .and_then(crate::canon::as_str)
        .unwrap_or("2025-06-18");
    let version = if PROTOCOLS.contains(&requested) {
        requested
    } else {
        "2025-11-25"
    };
    crate::canon::obj(vec![
        ("protocolVersion", Value::string(version)),
        ("capabilities", capabilities(switches)),
        ("serverInfo", server_info()),
        (
            "instructions",
            Value::string(match switches.instruction_lines() {
                // Group lines only when a switch or an agent-tools block is in use,
                // so the default reply stays as it was.
                Some(lines) => format!("{}\n{lines}", view.text(INSTRUCTIONS)),
                None => view.text(INSTRUCTIONS),
            }),
        ),
    ])
}

/// `tools.listChanged` is always true: an agent can add or edit an
/// agent-tools block at any time, and the client must honour the
/// notification even if it connected before the block existed.
fn capabilities(_switches: &Switches) -> Value {
    crate::canon::obj(vec![(
        "tools",
        crate::canon::obj(vec![("listChanged", Value::Bool(true))]),
    )])
}

fn write_line(body: &Value) -> bool {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    if writeln!(out, "{}", stable(body)).is_err() {
        return false;
    }
    out.flush().is_ok()
}

fn notify(method: &str) -> bool {
    let body = crate::canon::obj(vec![
        ("jsonrpc", Value::string("2.0")),
        ("method", Value::string(method)),
    ]);
    write_line(&body)
}

fn discover(surface: &str, switches: &Switches, view: &crate::present::View) -> Value {
    crate::canon::obj(vec![
        ("protocolVersion", Value::string("2026-07-28")),
        ("serverInfo", server_info()),
        ("capabilities", capabilities(switches)),
        ("tools", Value::Array(catalogue(surface, switches, view))),
    ])
}

fn server_info() -> Value {
    crate::canon::obj(vec![
        ("name", Value::string("trammel")),
        ("version", Value::string(crate::VERSION)),
    ])
}

pub(crate) fn catalogue(
    surface: &str,
    switches: &Switches,
    view: &crate::present::View,
) -> Vec<Value> {
    tools::all_names()
        .into_iter()
        .filter(|name| {
            switches.listed(
                name,
                surface == "all" || surface == "full" || tools::PRIMARY.contains(name),
            )
        })
        .map(|name| {
            let mut schema = tool_schema(name);
            view.value(&mut schema);
            schema
        })
        .collect()
}

fn tool_schema(name: &str) -> Value {
    let (read_only, destructive, _, _) = tools::hints(name);
    crate::canon::obj(vec![
        ("name", Value::string(name)),
        (
            "description",
            Value::string(crate::catalogue::description(name)),
        ),
        ("inputSchema", crate::catalogue::input_schema(name)),
        (
            "annotations",
            crate::canon::obj(vec![
                ("readOnlyHint", Value::Bool(read_only)),
                ("destructiveHint", Value::Bool(destructive)),
                ("idempotentHint", Value::Bool(false)),
                ("openWorldHint", Value::Bool(false)),
            ]),
        ),
    ])
}

pub(crate) fn tool_call(
    params: &Value,
    store: Option<&std::path::Path>,
    telemetry: bool,
    switches: &Switches,
    view: &crate::present::View,
) -> Value {
    let name = crate::canon::get(params, "name")
        .and_then(crate::canon::as_str)
        .unwrap_or("");
    let args = match crate::canon::get(params, "arguments") {
        None | Some(Value::Null) => Value::Object(vec![]),
        Some(obj @ Value::Object(_)) => obj.clone(),
        Some(_) => {
            let mut v = Failure::new("bad_argument", "arguments must be a JSON object", "").value();
            view.value(&mut v);
            return content(v, true);
        }
    };
    if let Err(line) = switches.check_call(name) {
        return disabled(&line);
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| path_buf_from("."));
    match tools::call(name, &args, &cwd, store, telemetry) {
        Ok(mut value) => {
            if name == "status" {
                if let Some(groups) = switches.summary() {
                    crate::canon::insert(&mut value, "tool_groups", Value::string(groups));
                }
                if !switches.warnings().is_empty() {
                    crate::canon::insert(
                        &mut value,
                        "tool_group_warnings",
                        Value::Array(
                            switches
                                .warnings()
                                .iter()
                                .cloned()
                                .map(Value::String)
                                .collect(),
                        ),
                    );
                }
            }
            let mut value = crate::compact_io::shape_compact(value, &args);
            view.value(&mut value);
            content(value, false)
        }
        Err(err) => {
            let mut value = err.value();
            view.value(&mut value);
            content(value, true)
        }
    }
}

/// A switched-off tool: the text is the convention's one line; the
/// structured failure carries the same line.
fn disabled(line: &str) -> Value {
    let failure = Failure::new("tool_disabled", line, "");
    crate::canon::obj(vec![
        (
            "content",
            Value::Array(vec![crate::canon::obj(vec![
                ("type", Value::string("text")),
                ("text", Value::string(line)),
            ])]),
        ),
        ("structuredContent", failure.value()),
        ("isError", Value::Bool(true)),
    ])
}

fn path_buf_from(path: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(path)
}

/// MCP requires `structuredContent` to be an object, and SDK clients reject a
/// bare array, so list results travel as `{"items": [...]}`.
pub fn content(value: Value, is_error: bool) -> Value {
    let value = match value {
        Value::Object(_) => value,
        other => crate::canon::obj(vec![("items", other)]),
    };
    let text = stable(&value);
    crate::canon::obj(vec![
        (
            "content",
            Value::Array(vec![crate::canon::obj(vec![
                ("type", Value::string("text")),
                ("text", Value::string(text)),
            ])]),
        ),
        ("structuredContent", value),
        ("isError", Value::Bool(is_error)),
    ])
}

fn reply(id: Option<Value>, result: Value) -> bool {
    let id = id.unwrap_or(Value::Null);
    let body = crate::canon::obj(vec![
        ("jsonrpc", Value::string("2.0")),
        ("id", id),
        ("result", result),
    ]);
    write_line(&body)
}

fn reply_err(id: Option<Value>, code: i64, message: &str) -> bool {
    let body = crate::canon::obj(vec![
        ("jsonrpc", Value::string("2.0")),
        ("id", id.unwrap_or(Value::Null)),
        (
            "error",
            crate::canon::obj(vec![
                ("code", Value::Int(code)),
                ("message", Value::string(message)),
            ]),
        ),
    ]);
    write_line(&body)
}

pub fn removed_preview(name: &str) -> Failure {
    contract::tool_removed(name, "record_steps")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_groups_falls_back_to_gemini_md_and_refreshes() {
        let dir = std::env::temp_dir().join(format!("trammel-gemini-md-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut live = LiveGroups::start(&dir).unwrap();
        assert!(live.switches.listed("add_note", true));
        std::fs::write(
            dir.join("GEMINI.md"),
            "```agent-tools\ntrammel: disable notes\n```\n",
        )
        .unwrap();
        assert!(live.refresh(true) && !live.switches.listed("add_note", true));
        std::fs::write(
            dir.join("AGENTS.md"),
            "```agent-tools\ntrammel: disable recipes\n```\n",
        )
        .unwrap();
        assert!(live.refresh(true));
        assert!(
            live.switches.listed("add_note", true) && !live.switches.listed("get_recipe", true)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
