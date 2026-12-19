//! `trammel mcp` and `trammel-mcp` both answer the stdio handshake.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn handshake(bin: &str, args: &[&str]) {
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"probe","version":"0"}}}}}}"#
    )
    .unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{}}}}"#
    )
    .unwrap();
    drop(stdin);
    let mut lines = BufReader::new(stdout).lines();
    let init = lines.next().unwrap().unwrap();
    let tools = lines.next().unwrap().unwrap();
    assert!(
        init.contains("\"protocolVersion\":\"2025-06-18\""),
        "{init}"
    );
    assert!(init.contains("\"name\":\"trammel\""), "{init}");
    assert!(
        init.contains(&format!("\"version\":\"{}\"", env!("CARGO_PKG_VERSION"))),
        "{init}"
    );
    assert!(tools.contains("\"name\":\"start_plan\""), "{tools}");
    assert!(tools.contains("\"name\":\"decompose\""), "{tools}");
    let status = child.wait().unwrap();
    assert!(status.success(), "{status}");
}

fn trammel_bin() -> String {
    env!("CARGO_BIN_EXE_trammel").to_string()
}

fn trammel_mcp_bin() -> String {
    let main = std::path::PathBuf::from(trammel_bin());
    let name = if cfg!(windows) {
        "trammel-mcp.exe"
    } else {
        "trammel-mcp"
    };
    main.parent()
        .unwrap()
        .join(name)
        .to_string_lossy()
        .into_owned()
}

#[test]
fn trammel_mcp_argument_answers_initialize_and_tools_list() {
    handshake(&trammel_bin(), &["mcp"]);
}

#[test]
fn trammel_mcp_binary_answers_the_same_handshake() {
    handshake(&trammel_mcp_bin(), &[]);
}

/// Sends one request per line and returns the replies in order.
fn session(requests: &[String], cwd: &std::path::Path) -> Vec<trammel::json::Value> {
    let mut child = Command::new(trammel_mcp_bin())
        .current_dir(cwd)
        .env("TRAMMEL_MCP_SURFACE", "all")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for request in requests {
        writeln!(stdin, "{request}").unwrap();
    }
    drop(stdin);
    let replies = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map(|l| trammel::json::parse(&l.unwrap()).unwrap())
        .collect();
    assert!(child.wait().unwrap().success());
    replies
}

fn call(id: usize, name: &str, args: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{name}","arguments":{args}}}}}"#
    )
}

fn at<'a>(value: &'a trammel::json::Value, path: &[&str]) -> &'a trammel::json::Value {
    path.iter().fold(value, |v, key| {
        trammel::canon::get(v, key)
            .unwrap_or_else(|| panic!("no {key} in {}", trammel::canon::stable(v)))
    })
}

#[test]
fn an_agent_can_fill_arguments_from_tools_list_and_act_on_errors() {
    let dir = std::env::temp_dir().join(format!("trammel-mcp-agent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("pkg")).unwrap();
    std::fs::write(dir.join("pkg/models.py"), "class Item:\n    pass\n").unwrap();
    std::fs::write(
        dir.join("pkg/store.py"),
        "from pkg.models import Item\n\nclass Store:\n    pass\n",
    )
    .unwrap();
    let replies = session(
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#.to_string(),
            call(
                2,
                "start_plan",
                r#"{"goal":"add a quantity field to Item in the store"}"#,
            ),
            call(3, "get_constraints", "{}"),
            call(
                4,
                "claim_step",
                r#"{"plan_id":1,"step_id":0,"agent_id":"agent-b"}"#,
            ),
            call(
                5,
                "record_steps",
                r#"{"steps":[{"step_id":0,"status":"passed"}]}"#,
            ),
            call(6, "decompose", "{}"),
            call(
                7,
                "claim_step",
                r#"{"plan_id":1,"step_id":1,"agent_id":"agent-a"}"#,
            ),
            call(
                8,
                "claim_step",
                r#"{"plan_id":1,"step_id":1,"agent_id":"agent-b"}"#,
            ),
            call(
                9,
                "claim_step",
                r#"{"plan_id":1,"step_id":2,"agent_id":"agent-b"}"#,
            ),
        ],
        &dir,
    );
    let tools = match at(&replies[0], &["result", "tools"]) {
        trammel::json::Value::Array(items) => items.clone(),
        _ => panic!(),
    };
    assert_eq!(tools.len(), 39);
    for tool in &tools {
        let name = trammel::canon::stable(at(tool, &["name"]));
        let description = trammel::canon::as_str(at(tool, &["description"])).unwrap();
        assert!(
            description.len() > 20 && !description.contains('_') || description.contains(' '),
            "{name}: {description}"
        );
        assert!(
            trammel::canon::get(tool, "outputSchema").is_none(),
            "{name}"
        );
        let schema = at(tool, &["inputSchema"]);
        assert!(
            matches!(at(schema, &["properties"]), trammel::json::Value::Object(p) if !p.is_empty()),
            "{name}"
        );
    }
    let start = tools
        .iter()
        .find(|t| {
            trammel::canon::get(t, "name").and_then(trammel::canon::as_str) == Some("start_plan")
        })
        .unwrap();
    assert_eq!(
        trammel::canon::stable(at(start, &["inputSchema", "required"])),
        r#"["goal"]"#
    );
    // Every structuredContent is an object; lists arrive as {"items": [...]}.
    for reply in &replies[1..] {
        assert!(
            matches!(
                at(reply, &["result", "structuredContent"]),
                trammel::json::Value::Object(_)
            ),
            "{}",
            trammel::canon::stable(reply)
        );
    }
    assert!(matches!(
        at(&replies[2], &["result", "structuredContent", "items"]),
        trammel::json::Value::Array(_)
    ));
    // A step_index where a step id belongs says so.
    assert_eq!(
        trammel::canon::as_str(at(&replies[3], &["result", "structuredContent", "code"])),
        Some("step_not_found")
    );
    assert!(
        trammel::canon::as_str(at(&replies[3], &["result", "structuredContent", "hint"]))
            .unwrap()
            .contains("not step_index")
    );
    assert_eq!(
        trammel::canon::stable(at(
            &replies[4],
            &["result", "structuredContent", "not_found"]
        )),
        "[0]"
    );
    let hint =
        trammel::canon::as_str(at(&replies[5], &["result", "structuredContent", "hint"])).unwrap();
    assert!(hint.contains("goal"), "{hint}");
    // Agent A holds step 1, so agent B is told to pick another one.
    assert_eq!(
        trammel::canon::as_bool(at(&replies[6], &["result", "structuredContent", "claimed"])),
        Some(true)
    );
    assert_eq!(
        trammel::canon::as_str(at(&replies[7], &["result", "structuredContent", "code"])),
        Some("claim_held")
    );
    // store.py (step 2) depends on models.py (step 1), which is claimed but not done.
    assert_eq!(
        trammel::canon::as_str(at(&replies[8], &["result", "structuredContent", "code"])),
        Some("step_blocked")
    );
    let blocked =
        trammel::canon::as_str(at(&replies[8], &["result", "structuredContent", "hint"])).unwrap();
    assert!(
        blocked.contains("[1]") && blocked.contains("available_steps"),
        "{blocked}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn initialize_echoes_every_published_protocol_it_supports() {
    let dir = std::env::temp_dir();
    for version in ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"] {
        let request = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"{version}","capabilities":{{}},"clientInfo":{{"name":"old","version":"0"}}}}}}"#
        );
        let replies = session(&[request], &dir);
        assert_eq!(
            trammel::canon::as_str(at(&replies[0], &["result", "protocolVersion"])),
            Some(version)
        );
    }
    let unknown = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01","capabilities":{},"clientInfo":{"name":"x","version":"0"}}}"#.to_string();
    assert_eq!(
        trammel::canon::as_str(at(
            &session(&[unknown], &dir)[0],
            &["result", "protocolVersion"]
        )),
        Some("2025-11-25")
    );
}

/// Run the server with exactly these switch variables (inherited ones removed).
fn switched(
    envs: &[(&str, &str)],
    requests: &[String],
) -> (Option<i32>, Vec<trammel::json::Value>, String) {
    let mut cmd = Command::new(trammel_mcp_bin());
    cmd.current_dir(std::env::temp_dir())
        .env_remove("TRAMMEL_TOOLS")
        .env_remove("TRAMMEL_DISABLE")
        .env_remove("MEM_HARNESS")
        .env_remove("MEM_HARNESS_TOOL_PREFIX")
        .env_remove("TRAMMEL_DB_PATH")
        .env_remove("TRAMMEL_MCP_SURFACE");
    for (key, value) in envs {
        cmd.env(key, value);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for request in requests {
        let _ = writeln!(stdin, "{request}");
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let replies = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| trammel::json::parse(l).unwrap())
        .collect();
    (
        out.status.code(),
        replies,
        String::from_utf8_lossy(&out.stderr).trim().to_string(),
    )
}

fn listed(envs: &[(&str, &str)]) -> Vec<String> {
    let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#.to_string();
    let (_, replies, stderr) = switched(envs, &[list]);
    assert!(!replies.is_empty(), "no reply; stderr: {stderr}");
    let trammel::json::Value::Array(tools) = at(&replies[0], &["result", "tools"]).clone() else {
        panic!()
    };
    tools
        .iter()
        .map(|t| {
            trammel::canon::as_str(at(t, &["name"]))
                .unwrap()
                .to_string()
        })
        .collect()
}

fn names(list: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = list.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

const CORE: &[&str] = &[
    "complete_plan",
    "decompose",
    "get_plan",
    "resume",
    "start_plan",
    "status",
];

#[test]
fn without_switches_the_listing_and_instructions_are_unchanged() {
    assert_eq!(listed(&[]), names(trammel::tools::PRIMARY));
    assert_eq!(listed(&[("TRAMMEL_MCP_SURFACE", "all")]).len(), 39);
    // Empty values count as unset.
    assert_eq!(
        listed(&[("TRAMMEL_TOOLS", ""), ("TRAMMEL_DISABLE", " ")]),
        names(trammel::tools::PRIMARY)
    );
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"x","version":"0"}}}"#.to_string();
    let (_, replies, _) = switched(&[], std::slice::from_ref(&init));
    assert!(
        !trammel::canon::as_str(at(&replies[0], &["result", "instructions"]))
            .unwrap()
            .contains("Tool groups")
    );
    let (_, replies, _) = switched(&[("TRAMMEL_DISABLE", "locks,notes")], &[init]);
    let instructions = trammel::canon::as_str(at(&replies[0], &["result", "instructions"]))
        .unwrap()
        .to_string();
    assert_eq!(instructions.lines().last(), Some("Tool groups on: core, plan, verify, recipes, constraints, maintenance; off: locks, notes. Change them in AGENTS.md with an agent-tools line such as \"trammel: disable locks, notes\"."));
    assert_eq!(instructions.lines().count(), 2);
}

#[test]
fn tools_and_disable_filter_by_group_and_by_tool() {
    let mut want: Vec<&str> = CORE.to_vec();
    want.extend([
        "available_steps",
        "claim_step",
        "release_step",
        "verify_step",
    ]);
    assert_eq!(
        listed(&[("TRAMMEL_TOOLS", "LOCKS, verify_step")]),
        names(&want)
    );
    assert_eq!(listed(&[("TRAMMEL_TOOLS", "all")]).len(), 39);
    // TRAMMEL_TOOLS replaces the surface default, then TRAMMEL_DISABLE applies.
    assert_eq!(
        listed(&[
            ("TRAMMEL_TOOLS", "locks"),
            ("TRAMMEL_DISABLE", "release_step")
        ])
        .len(),
        CORE.len() + 2
    );
    let all_but = listed(&[
        ("TRAMMEL_MCP_SURFACE", "all"),
        ("TRAMMEL_DISABLE", "locks,notes"),
    ]);
    assert_eq!(all_but.len(), 35);
    assert!(!all_but.iter().any(
        |n| ["claim_step", "release_step", "available_steps", "add_note"].contains(&n.as_str())
    ));
    let primary_but = listed(&[("TRAMMEL_DISABLE", "get_recipe, notes")]);
    assert_eq!(primary_but.len(), trammel::tools::PRIMARY.len() - 2);
}

#[test]
fn a_disabled_tool_says_how_to_enable_it() {
    let call = |name: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{name}","arguments":{{}}}}}}"#
        )
    };
    let (_, replies, _) = switched(&[("TRAMMEL_DISABLE", "locks")], &[call("claim_step")]);
    assert_eq!(
        trammel::canon::as_bool(at(&replies[0], &["result", "isError"])),
        Some(true)
    );
    let trammel::json::Value::Array(content) = at(&replies[0], &["result", "content"]).clone()
    else {
        panic!()
    };
    let line = trammel::canon::as_str(at(&content[0], &["text"]))
        .unwrap()
        .to_string();
    assert_eq!(
        line,
        r#"tool "claim_step" is disabled (group "locks") by TRAMMEL_DISABLE; remove "locks" from it to enable"#
    );
    assert_eq!(
        trammel::canon::as_str(at(&replies[0], &["result", "structuredContent", "code"])),
        Some("tool_disabled")
    );
    let (_, replies, _) = switched(&[("TRAMMEL_TOOLS", "verify")], &[call("add_note")]);
    let trammel::json::Value::Array(content) = at(&replies[0], &["result", "content"]).clone()
    else {
        panic!()
    };
    assert_eq!(
        trammel::canon::as_str(at(&content[0], &["text"])),
        Some(
            r#"tool "add_note" is disabled (group "notes") by TRAMMEL_TOOLS; add "notes" to it to enable"#
        )
    );
    // status reports the active groups.
    let (_, replies, _) = switched(&[("TRAMMEL_DISABLE", "notes")], &[call("status")]);
    assert!(trammel::canon::as_str(at(
        &replies[0],
        &["result", "structuredContent", "tool_groups"]
    ))
    .unwrap()
    .contains("off: notes"));
}

#[test]
fn unknown_names_and_core_stop_the_server_with_exit_2() {
    let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#.to_string();
    let (code, replies, stderr) =
        switched(&[("TRAMMEL_DISABLE", "lokcs")], std::slice::from_ref(&list));
    assert_eq!(code, Some(2));
    assert!(replies.is_empty());
    assert!(stderr.starts_with(r#"TRAMMEL_DISABLE: unknown group "lokcs"; groups: core, plan, verify, recipes, constraints, locks, notes, maintenance; tools: "#), "{stderr}");
    assert_eq!(stderr.lines().count(), 1);
    let (code, _, stderr) = switched(
        &[("TRAMMEL_TOOLS", "verify,nope")],
        std::slice::from_ref(&list),
    );
    assert_eq!(code, Some(2));
    assert!(
        stderr.starts_with(r#"TRAMMEL_TOOLS: unknown group "nope""#),
        "{stderr}"
    );
    for core in ["core", "get_plan"] {
        let (code, _, stderr) = switched(&[("TRAMMEL_DISABLE", core)], std::slice::from_ref(&list));
        assert_eq!(code, Some(2), "{core}");
        assert!(stderr.contains("always on"), "{stderr}");
    }
}

/// `initialize` and `tools/list` with no group switches, byte for byte as
/// recorded in `tests/goldens/mcp_default_*.jsonl` (server version masked).
/// First recorded from a 4.1.0 build; changed on purpose since then:
/// 4.2.0 `capabilities.tools.listChanged` true, 4.3.0 the `full` argument
/// on start_plan, decompose, get_plan, resume and get_recipe; 4.4.0 the
/// job_status and cancel_job tools, the files, timeout_s and background
/// arguments, and descriptions that say when a plan helps; 4.5.0 the ref,
/// plan_id and step_id arguments of verify_step and the descriptions and
/// instructions for them (left_behind, copy depth, next_step); after 4.5.1
/// complete_plan's verify, note, test_cmd and ref, verify_step's rerun, and
/// the descriptions and instructions for create steps, step ids from
/// start_plan, passing steps marked passed and cached passes; 4.6.0 the
/// find_receipt tool, waitSeconds on verify_step and job_status, the
/// six-hour limit, and descriptions and instructions that lead with "does
/// this commit pass?" and receipts; 4.7.0 the record_attempt, rollback_step
/// and emit_seam_defect tools, start_plan seam_contracts, and verify_step
/// verify_fix / base_ref / test_edits / test_files / preflight_uncommitted
/// plus tool_ledger and denominator honesty. Any other
/// difference fails, so the default surface only changes deliberately.
#[test]
fn default_output_matches_the_recorded_golden() {
    let requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"golden","version":"0"}}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
    ];
    let current = format!(
        "\"name\":\"trammel\",\"version\":\"{}\"",
        env!("CARGO_PKG_VERSION")
    );
    let bare = project("golden-bare", None);
    let documented = project(
        "golden-doc",
        Some("# Notes\n\n```sh\ntrammel: disable locks\n```\n"),
    );
    for (surface, dir) in [
        ("primary", &bare),
        ("all", &bare),
        ("primary", &documented),
        ("all", &documented),
    ] {
        let mut child = Command::new(trammel_mcp_bin())
            .current_dir(dir)
            .env_remove("TRAMMEL_TOOLS")
            .env_remove("TRAMMEL_DISABLE")
            .env_remove("MEM_HARNESS")
            .env_remove("MEM_HARNESS_TOOL_PREFIX")
            .env("TRAMMEL_MCP_SURFACE", surface)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        for request in requests {
            writeln!(stdin, "{request}").unwrap();
        }
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        let got = String::from_utf8(out.stdout)
            .unwrap()
            .replace(&current, "\"name\":\"trammel\",\"version\":\"<VERSION>\"");
        let golden_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("tests/goldens/mcp_default_{surface}.jsonl"));
        // TRAMMEL_UPDATE_GOLDEN=1 rewrites the goldens after a deliberate change.
        if std::env::var_os("TRAMMEL_UPDATE_GOLDEN").is_some() && dir == &bare {
            std::fs::write(&golden_path, &got).unwrap();
        }
        let want = std::fs::read_to_string(&golden_path)
            .unwrap()
            .replace("\r\n", "\n");
        assert!(
            got == want,
            "{surface}: default MCP output differs from {}",
            golden_path.display()
        );
    }
}

/// A fresh project directory, optionally with an AGENTS.md.
fn project(tag: &str, agents: Option<&str>) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("trammel-groups-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    if let Some(text) = agents {
        std::fs::write(dir.join("AGENTS.md"), text).unwrap();
    }
    dir
}

/// A running server in `dir` for line-by-line exchanges.
struct Live {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    lines: std::io::Lines<BufReader<std::process::ChildStdout>>,
}

impl Live {
    fn start(dir: &std::path::Path, envs: &[(&str, &str)]) -> Live {
        let mut cmd = Command::new(trammel_mcp_bin());
        cmd.current_dir(dir)
            .env_remove("TRAMMEL_TOOLS")
            .env_remove("TRAMMEL_DISABLE")
            .env_remove("MEM_HARNESS")
            .env_remove("MEM_HARNESS_TOOL_PREFIX")
            .env_remove("TRAMMEL_DB_PATH")
            .env("TRAMMEL_MCP_SURFACE", "all");
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        Live {
            child,
            stdin,
            lines,
        }
    }

    fn send(&mut self, request: &str) {
        writeln!(self.stdin, "{request}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn next(&mut self) -> trammel::json::Value {
        trammel::json::parse(&self.lines.next().unwrap().unwrap()).unwrap()
    }

    fn finish(mut self) {
        drop(self.stdin);
        let _ = self.child.wait();
    }
}

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"x","version":"0"}}}"#;
const LIST: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#;

fn tool_names(reply: &trammel::json::Value) -> Vec<String> {
    let trammel::json::Value::Array(tools) = at(reply, &["result", "tools"]).clone() else {
        panic!("{}", trammel::canon::stable(reply))
    };
    tools
        .iter()
        .map(|t| {
            trammel::canon::as_str(at(t, &["name"]))
                .unwrap()
                .to_string()
        })
        .collect()
}

#[test]
fn an_agent_tools_block_in_agents_md_chooses_the_groups() {
    let dir = project("block", Some("# Project\n\n```agent-tools\n# one agent works here\ntrammel: disable locks, notes\ntrammel: disable lokcs\nchisel: disable locks, history\n```\n"));
    let mut live = Live::start(&dir, &[]);
    live.send(INIT);
    let init = live.next();
    assert_eq!(
        trammel::canon::as_bool(at(
            &init,
            &["result", "capabilities", "tools", "listChanged"]
        )),
        Some(true)
    );
    let instructions = trammel::canon::as_str(at(&init, &["result", "instructions"]))
        .unwrap()
        .to_string();
    let tail: Vec<&str> = instructions.lines().rev().take(2).collect();
    assert_eq!(
        tail[0],
        r#"AGENTS.md agent-tools: unknown group "lokcs" for trammel; groups: core, plan, verify, recipes, constraints, locks, notes, maintenance"#
    );
    assert!(tail[1].starts_with("Tool groups on: core, plan, verify, recipes, constraints, maintenance; off: locks, notes. Change them in AGENTS.md"), "{}", tail[1]);
    live.send(LIST);
    let names = tool_names(&live.next());
    assert_eq!(names.len(), 35);
    assert!(!names.iter().any(
        |n| ["claim_step", "release_step", "available_steps", "add_note"].contains(&n.as_str())
    ));
    live.send(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"add_note","arguments":{}}}"#);
    let reply = live.next();
    assert_eq!(
        trammel::canon::as_str(at(&reply, &["result", "structuredContent", "message"])),
        Some(
            r#"tool "add_note" is disabled (group "notes") by AGENTS.md agent-tools; remove "notes" from the "trammel: disable" line to enable"#
        )
    );
    live.send(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"status","arguments":{}}}"#);
    let status = live.next();
    assert!(trammel::canon::stable(at(
        &status,
        &["result", "structuredContent", "tool_group_warnings"]
    ))
    .contains("lokcs"));
    live.finish();
    // The operator's variable wins over the file's line for the same key.
    let mut live = Live::start(&dir, &[("TRAMMEL_DISABLE", "notes")]);
    live.send(LIST);
    let names = tool_names(&live.next());
    assert!(names.contains(&"claim_step".to_string()) && !names.contains(&"add_note".to_string()));
    live.finish();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn editing_the_block_mid_session_updates_the_list_and_notifies() {
    let dir = project("live", None);
    let mut live = Live::start(&dir, &[]);
    live.send(LIST);
    assert_eq!(tool_names(&live.next()).len(), 39);
    std::fs::write(
        dir.join("AGENTS.md"),
        "```agent-tools\ntrammel: disable locks\n```\n",
    )
    .unwrap();
    live.send(LIST);
    let first = live.next();
    assert_eq!(
        trammel::canon::as_str(at(&first, &["method"])),
        Some("notifications/tools/list_changed"),
        "{}",
        trammel::canon::stable(&first)
    );
    assert_eq!(tool_names(&live.next()).len(), 36);
    // A change that leaves the list as it is sends no notification.
    std::fs::write(
        dir.join("AGENTS.md"),
        "```agent-tools\n# still one agent\ntrammel: disable locks\n```\n",
    )
    .unwrap();
    live.send(LIST);
    let reply = live.next();
    assert!(trammel::canon::get(&reply, "method").is_none());
    assert_eq!(tool_names(&reply).len(), 36);
    // Removing the file restores the defaults, with a notification.
    std::fs::remove_file(dir.join("AGENTS.md")).unwrap();
    live.send(LIST);
    assert_eq!(
        trammel::canon::as_str(at(&live.next(), &["method"])),
        Some("notifications/tools/list_changed")
    );
    assert_eq!(tool_names(&live.next()).len(), 39);
    live.finish();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A long verify over MCP: the call answers at once with a job id, and the
/// server keeps answering while the job runs.
#[test]
fn a_background_verify_answers_at_once_and_job_status_returns_the_result() {
    let dir = project("job", None);
    let slow = if cfg!(windows) {
        r#"["powershell","-NoProfile","-NonInteractive","-Command","Start-Sleep -Seconds 2"]"#
    } else {
        r#"["sh","-c","sleep 2"]"#
    };
    let mut live = Live::start(&dir, &[]);
    let started = std::time::Instant::now();
    live.send(&format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"verify_step","arguments":{{"test_cmd":{slow},"background":true,"timeout_s":60}}}}}}"#));
    let reply = live.next();
    assert!(
        started.elapsed() < std::time::Duration::from_millis(1500),
        "verify_step waited for the job"
    );
    let id = trammel::canon::as_str(at(&reply, &["result", "structuredContent", "job_id"]))
        .expect("a job_id")
        .to_string();
    live.send(r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#);
    assert!(
        trammel::canon::get(&live.next(), "result").is_some(),
        "the server answers while the job runs"
    );
    live.send(&format!(r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"job_status","arguments":{{"job_id":"{id}","wait_s":60}}}}}}"#));
    let done = live.next();
    assert_eq!(
        trammel::canon::as_str(at(&done, &["result", "structuredContent", "status"])),
        Some("completed"),
        "{}",
        trammel::canon::stable(&done)
    );
    assert_eq!(
        trammel::canon::as_bool(at(
            &done,
            &["result", "structuredContent", "result", "success"]
        )),
        Some(true)
    );
    live.finish();
    trammel::workspace::forget(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn broken_stdout_pipe_exits_cleanly_without_panic() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_trammel-mcp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn trammel-mcp");
    // Close the read end of stdout before sending a request so writing the
    // response hits BrokenPipe.
    drop(child.stdout.take());
    {
        let mut stdin = child.stdin.take().unwrap();
        let _ = writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}"#);
        let _ = stdin.flush();
    }
    let output = child.wait_with_output().expect("wait trammel-mcp");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "expected exit 0 on broken stdout pipe, got {:?}, stderr: {stderr}",
        output.status
    );
    assert!(
        !stderr.contains("panicked"),
        "unexpected panic on broken stdout pipe: {stderr}"
    );
}
