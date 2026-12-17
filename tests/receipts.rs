//! verify_step without a plan, 4.6: every run keeps a receipt keyed by the
//! exact tree, the command and the environment; the same question asked
//! again is answered from it; find_receipt looks one up without running
//! anything; the evidence pointer is one Adsertio already resolves; and
//! behind the harness every hint names tools as the agent sees them.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use trammel::canon::{as_array, as_bool, as_i64, as_str, get, obj, stable};
use trammel::json::Value;

fn trammel_mcp_bin() -> PathBuf {
    let main = PathBuf::from(env!("CARGO_BIN_EXE_trammel"));
    main.parent().unwrap().join(if cfg!(windows) {
        "trammel-mcp.exe"
    } else {
        "trammel-mcp"
    })
}

struct Live {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    lines: std::io::Lines<BufReader<std::process::ChildStdout>>,
    id: usize,
}

impl Live {
    fn start(dir: &Path, envs: &[(&str, &str)]) -> Live {
        let mut cmd = Command::new(trammel_mcp_bin());
        cmd.current_dir(dir);
        for var in [
            "TRAMMEL_TOOLS",
            "TRAMMEL_DISABLE",
            "TRAMMEL_VERIFY_CACHE",
            "TRAMMEL_DB_PATH",
            "MEM_HARNESS",
            "MEM_HARNESS_TOOL_PREFIX",
            "TRAMMEL_MCP_SURFACE",
        ] {
            cmd.env_remove(var);
        }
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
            id: 0,
        }
    }

    fn raw(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let request = obj(vec![
            ("jsonrpc", Value::string("2.0")),
            ("id", Value::Int(self.id as i64)),
            ("method", Value::string(method)),
            ("params", params),
        ]);
        writeln!(self.stdin, "{}", stable(&request)).unwrap();
        self.stdin.flush().unwrap();
        trammel::json::parse(&self.lines.next().unwrap().unwrap()).unwrap()
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        let reply = self.raw(
            "tools/call",
            obj(vec![("name", Value::string(name)), ("arguments", args)]),
        );
        get(&reply, "result")
            .and_then(|r| get(r, "structuredContent"))
            .cloned()
            .unwrap_or_else(|| panic!("{}", stable(&reply)))
    }

    fn finish(mut self) {
        drop(self.stdin);
        let _ = self.child.wait();
    }
}

fn project(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trammel-rc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn cmd(windows: &str, unix: &str) -> Value {
    let argv: Vec<&str> = if cfg!(windows) {
        vec!["cmd", "/C", windows]
    } else {
        vec!["sh", "-c", unix]
    };
    Value::Array(argv.into_iter().map(Value::string).collect())
}

fn s(value: &Value, key: &str) -> String {
    get(value, key)
        .and_then(as_str)
        .unwrap_or_else(|| panic!("no string {key} in {}", stable(value)))
        .to_string()
}

fn b(value: &Value, key: &str) -> bool {
    get(value, key)
        .and_then(as_bool)
        .unwrap_or_else(|| panic!("no bool {key} in {}", stable(value)))
}

fn repo(tag: &str) -> (PathBuf, String) {
    let dir = project(tag);
    git(&dir, &["init", "-q"]);
    std::fs::write(dir.join(".gitignore"), ".trammel/\n").unwrap();
    std::fs::write(dir.join("lib.txt"), "one\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "first"]);
    let head = git(&dir, &["rev-parse", "HEAD"]);
    (dir, head)
}

/// What Adsertio reads: the receipt as a plan step with `verification`.
fn stored_step(store: &Path, plan: i64, step: i64) -> Value {
    let doc = trammel::json::parse(&std::fs::read_to_string(store.join("store")).unwrap()).unwrap();
    let plans = get(&doc, "plans").and_then(as_array).unwrap();
    let receipts = plans
        .iter()
        .find(|p| get(p, "id").and_then(as_i64) == Some(plan))
        .unwrap();
    assert_eq!(s(receipts, "kind"), "receipts");
    get(&doc, "steps")
        .and_then(as_array)
        .unwrap()
        .iter()
        .find(|st| {
            get(st, "id").and_then(as_i64) == Some(step)
                && get(st, "plan_id").and_then(as_i64) == Some(plan)
        })
        .cloned()
        .unwrap()
}

fn pointer_ids(evidence: &str) -> (i64, i64) {
    let selector = evidence
        .strip_prefix("trammel:.trammel/store#plan-")
        .unwrap_or_else(|| panic!("{evidence}"));
    let (plan, step) = selector.split_once("/step-").unwrap();
    (plan.parse().unwrap(), step.parse().unwrap())
}

#[test]
fn a_commit_verified_without_a_plan_keeps_a_receipt_that_answers_again_and_can_be_looked_up() {
    let (dir, head) = repo("commit");
    let passing = cmd("exit 0", "true");
    let failing = cmd("echo boom 1>&2 & exit 1", "echo boom >&2; exit 1");
    let mut live = Live::start(&dir, &[]);
    let args = |extra: Vec<(&str, Value)>| obj(extra);

    // Gate: does HEAD pass? No plan.
    let first = live.call(
        "verify_step",
        args(vec![
            ("test_cmd", passing.clone()),
            ("ref", Value::string("HEAD")),
        ]),
    );
    assert!(b(&first, "success"), "{}", stable(&first));
    assert_eq!(s(&first, "status"), "completed");
    assert!(
        s(&first, "summary")
            .starts_with(&format!("PASS `cmd /C exit 0` on commit {}", &head[..12]))
            || s(&first, "summary")
                .starts_with(&format!("PASS `sh -c true` on commit {}", &head[..12])),
        "{}",
        s(&first, "summary")
    );
    assert!(get(&first, "stored").is_none());
    let evidence = s(&first, "evidence");
    let (plan, step) = pointer_ids(&evidence);
    let row = stored_step(&dir.join(".trammel"), plan, step);
    let verification = get(&row, "verification").unwrap();
    assert!(b(verification, "passed"));
    assert_eq!(
        s(verification, "commit"),
        head,
        "the receipt names the commit it tested"
    );
    assert_eq!(s(&row, "status"), "passed");

    // Asked again: answered from the receipt, saying so and when it ran.
    let again = live.call(
        "verify_step",
        args(vec![
            ("test_cmd", passing.clone()),
            ("ref", Value::string("HEAD")),
        ]),
    );
    assert!(b(&again, "success"));
    assert!(
        s(&again, "summary").starts_with("Stored answer, not run again (ran "),
        "{}",
        s(&again, "summary")
    );
    assert!(get(&again, "stored")
        .and_then(|st| get(st, "ran"))
        .is_some());
    assert_eq!(s(&again, "evidence"), evidence, "the same receipt");
    assert!(get(&again, "copy").is_none(), "nothing was run");
    // rerun runs it and keeps a new receipt.
    let forced = live.call(
        "verify_step",
        args(vec![
            ("test_cmd", passing.clone()),
            ("ref", Value::string("HEAD")),
            ("rerun", Value::Bool(true)),
        ]),
    );
    assert!(
        get(&forced, "stored").is_none() && get(&forced, "copy").is_some(),
        "{}",
        stable(&forced)
    );
    assert_ne!(s(&forced, "evidence"), evidence);

    // A reviewer: did the suite pass on that commit? Nothing runs.
    let looked = live.call(
        "find_receipt",
        args(vec![
            ("ref", Value::string(&head)),
            ("test_cmd", passing.clone()),
        ]),
    );
    assert_eq!(
        get(&looked, "found").and_then(as_i64),
        Some(2),
        "{}",
        stable(&looked)
    );
    let newest = &get(&looked, "receipts").and_then(as_array).unwrap()[0];
    assert!(b(newest, "passed") && b(newest, "same_environment"));
    assert_eq!(s(newest, "evidence"), s(&forced, "evidence"));
    assert!(
        s(&looked, "summary").starts_with("PASS"),
        "{}",
        stable(&looked)
    );
    let none = live.call(
        "find_receipt",
        args(vec![
            ("ref", Value::string("HEAD")),
            ("test_cmd", Value::string("cargo test --release")),
        ]),
    );
    assert_eq!(get(&none, "found").and_then(as_i64), Some(0));
    assert!(
        s(&none, "summary").starts_with("No receipt for `cargo test --release` on commit "),
        "{}",
        stable(&none)
    );
    assert!(
        s(&none, "next").contains("verify_step with ref: \"HEAD\""),
        "{}",
        stable(&none)
    );
    let by_id = live.call("find_receipt", args(vec![("receipt_id", Value::Int(step))]));
    assert_eq!(get(&by_id, "found").and_then(as_i64), Some(1));

    // A failure is as loud as a pass, keeps a receipt, and is answered again.
    let failed = live.call(
        "verify_step",
        args(vec![
            ("test_cmd", failing.clone()),
            ("ref", Value::string("HEAD")),
        ]),
    );
    assert_eq!(s(&failed, "status"), "failed");
    assert!(
        s(&failed, "summary").starts_with("FAIL"),
        "{}",
        s(&failed, "summary")
    );
    let (fp, fs) = pointer_ids(&s(&failed, "evidence"));
    assert!(!b(
        get(&stored_step(&dir.join(".trammel"), fp, fs), "verification").unwrap(),
        "passed"
    ));
    let failed_again = live.call(
        "verify_step",
        args(vec![("test_cmd", failing), ("ref", Value::string("HEAD"))]),
    );
    assert_eq!(s(&failed_again, "status"), "failed");
    assert!(get(&failed_again, "stored").is_some());

    // The working tree: a change is a different tree, with no commit claimed.
    std::fs::write(dir.join("lib.txt"), "two\n").unwrap();
    let dirty = live.call("verify_step", args(vec![("test_cmd", passing.clone())]));
    assert!(
        get(&dirty, "stored").is_none(),
        "an uncommitted change is a new tree: {}",
        stable(&dirty)
    );
    assert!(
        s(get(&dirty, "receipt").unwrap(), "tree").contains("uncommitted changes"),
        "{}",
        stable(&dirty)
    );
    let (dp, ds) = pointer_ids(&s(&dirty, "evidence"));
    assert!(get(
        get(&stored_step(&dir.join(".trammel"), dp, ds), "verification").unwrap(),
        "commit"
    )
    .is_none());
    let now = live.call("find_receipt", args(vec![]));
    assert_eq!(
        get(&now, "found").and_then(as_i64),
        Some(1),
        "{}",
        stable(&now)
    );
    // Undo the change: the clean working tree is the commit, so the commit's
    // receipt answers.
    std::fs::write(dir.join("lib.txt"), "one\n").unwrap();
    let clean = live.call("verify_step", args(vec![("test_cmd", passing)]));
    assert!(get(&clean, "stored").is_some(), "{}", stable(&clean));
    assert_eq!(s(&clean, "evidence"), s(&forced, "evidence"));
    live.finish();
    trammel::workspace::forget(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_store_moved_by_trammel_db_path_keeps_the_logical_pointer() {
    let (dir, _) = repo("moved");
    let elsewhere = project("moved-store");
    let mut live = Live::start(&dir, &[("TRAMMEL_DB_PATH", elsewhere.to_str().unwrap())]);
    let reply = live.call(
        "verify_step",
        obj(vec![
            ("test_cmd", cmd("exit 0", "true")),
            ("ref", Value::string("HEAD")),
        ]),
    );
    live.finish();
    let (plan, step) = pointer_ids(&s(&reply, "evidence"));
    assert!(b(
        get(&stored_step(&elsewhere, plan, step), "verification").unwrap(),
        "passed"
    ));
    assert!(
        !dir.join(".trammel").exists(),
        "nothing written in the project"
    );
    trammel::workspace::forget(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&elsewhere);
}

#[test]
fn wait_seconds_returns_a_job_and_job_status_waits_for_it_by_default() {
    let (dir, _) = repo("wait");
    let slow = if cfg!(windows) {
        Value::Array(
            [
                "powershell",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 2",
            ]
            .into_iter()
            .map(Value::string)
            .collect(),
        )
    } else {
        cmd("", "sleep 2")
    };
    let mut live = Live::start(&dir, &[]);
    let started = live.call(
        "verify_step",
        obj(vec![("test_cmd", slow), ("waitSeconds", Value::Float(0.2))]),
    );
    assert_eq!(s(&started, "status"), "running", "{}", stable(&started));
    assert!(s(&started, "next").contains("Do not poll"));
    let id = s(&started, "job_id");
    // No waitSeconds: it waits until the job ends.
    let done = live.call("job_status", obj(vec![("job_id", Value::string(&id))]));
    assert_eq!(s(&done, "status"), "completed", "{}", stable(&done));
    assert!(s(&done, "summary").starts_with("PASS"), "{}", stable(&done));
    assert!(get(get(&done, "result").unwrap(), "evidence").is_some());
    // A quick run within waitSeconds comes back whole, with no job to wait on.
    let quick = live.call(
        "verify_step",
        obj(vec![
            ("test_cmd", cmd("exit 0", "true")),
            ("waitSeconds", Value::Int(60)),
        ]),
    );
    assert!(
        get(&quick, "job_id").is_none() && b(&quick, "success"),
        "{}",
        stable(&quick)
    );
    live.finish();
    trammel::workspace::forget(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every string an agent reads, behind the harness with its usual switches.
fn advice(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (k, v) in fields {
                match v {
                    Value::String(text)
                        if [
                            "hint",
                            "next",
                            "summary",
                            "note",
                            "message",
                            "description",
                            "instructions",
                        ]
                        .contains(&k.as_str()) =>
                    {
                        out.push(text.clone())
                    }
                    other => advice(other, out),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                advice(item, out)
            }
        }
        _ => {}
    }
}

#[test]
fn behind_the_harness_no_hint_names_a_disabled_tool_and_names_carry_the_prefix() {
    let (dir, _) = repo("harness");
    let hidden = [
        "claim_step",
        "release_step",
        "available_steps",
        "add_constraint",
        "get_constraints",
        "deactivate_constraint",
    ];
    let mut live = Live::start(
        &dir,
        &[
            ("MEM_HARNESS", "1"),
            ("MEM_HARNESS_TOOL_PREFIX", "trammel_"),
            (
                "TRAMMEL_DISABLE",
                "locks, add_constraint, get_constraints, deactivate_constraint",
            ),
            ("TRAMMEL_MCP_SURFACE", "all"),
        ],
    );
    let mut texts = Vec::new();
    advice(
        &live.raw(
            "initialize",
            obj(vec![("protocolVersion", Value::string("2025-11-25"))]),
        ),
        &mut texts,
    );
    advice(&live.raw("tools/list", obj(vec![])), &mut texts);
    // Every tool, called with nothing and with ids that do not exist: the
    // errors and hints an agent meets first.
    for name in trammel::tools::all_names() {
        for args in [
            obj(vec![]),
            obj(vec![
                ("plan_id", Value::Int(999)),
                ("step_id", Value::Int(999)),
                ("job_id", Value::string("verify-none")),
                ("agent_id", Value::string("a")),
                ("goal", Value::string("change lib.txt")),
                ("test_cmd", cmd("exit 1", "false")),
                ("text", Value::string("x")),
                ("status", Value::string("failed")),
                ("waitSeconds", Value::Int(0)),
            ]),
        ] {
            let reply = live.raw(
                "tools/call",
                obj(vec![("name", Value::string(name)), ("arguments", args)]),
            );
            advice(&reply, &mut texts);
        }
    }
    let plan = live.call(
        "start_plan",
        obj(vec![("goal", Value::string("change lib.txt"))]),
    );
    advice(&plan, &mut texts);
    live.finish();
    assert!(texts.len() > 60, "{}", texts.len());
    for text in &texts {
        for tool in hidden {
            let named = text.match_indices(tool).any(|(at, _)| {
                let before = text[..at].chars().next_back();
                !matches!(before, Some(c) if c.is_ascii_alphanumeric() || c == '_')
            });
            // A switched-off tool's own refusal names it; no other text may.
            assert!(
                !named || text.starts_with(&format!("tool \"{tool}\" is disabled")),
                "names {tool}: {text}"
            );
        }
        for tool in [
            "verify_step",
            "job_status",
            "get_plan",
            "start_plan",
            "find_receipt",
        ] {
            for (at, _) in text.match_indices(tool) {
                let before = &text[..at];
                assert!(
                    before.ends_with("trammel_")
                        || before.ends_with('"') && text.starts_with("tool \""),
                    "unprefixed {tool}: {text}"
                );
            }
        }
        assert!(
            !text.contains("TRAMMEL_MCP_SURFACE"),
            "standalone advice behind the harness: {text}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
