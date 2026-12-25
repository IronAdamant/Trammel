//! Runtime, encoding, gate, and protocol regression tests for Pass #2 QA (`T-P2-4`..`T-P2-6`, `T-P2-12`..`T-P2-15`).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use trammel::canon::{as_array, as_bool, as_i64, as_str, canonical, get, obj};
use trammel::json::{self, Value};

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trammel-p2r-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn trammel_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_trammel"))
}

fn trammel_mcp_bin() -> PathBuf {
    let main = trammel_bin();
    let name = if cfg!(windows) {
        "trammel-mcp.exe"
    } else {
        "trammel-mcp"
    };
    main.parent().unwrap().join(name)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "core.autocrlf=false",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo(tag: &str) -> PathBuf {
    let dir = scratch(tag);
    git(&dir, &["init", "-q"]);
    git(&dir, &["config", "user.name", "t"]);
    git(&dir, &["config", "user.email", "t@example.com"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join(".gitignore"), ".trammel/\n.swarmwork/\n").unwrap();
    fs::write(dir.join("src/a.py"), "def val():\n    return 1\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "initial"]);
    dir
}

fn call(
    name: &str,
    args: Value,
    dir: &Path,
    store: Option<&Path>,
) -> Result<Value, trammel::contract::Failure> {
    trammel::tools::call(name, &args, dir, store, false)
}

#[test]
fn t_p2_4_non_bmp_emoji_round_trip_and_surrogate_pair_json() {
    assert_eq!(canonical(&Value::string("🦀")), r#""\ud83e\udd80""#);
    assert_eq!(
        json::parse(r#""Fix crab \ud83e\udd80 and rocket \ud83d\ude80""#).unwrap(),
        Value::string("Fix crab 🦀 and rocket 🚀")
    );
    assert!(json::parse(r#""\ud83e""#).is_err());
    assert!(json::parse(r#""\udd80""#).is_err());
    assert!(json::parse(r#""\ud83e\u0041""#).is_err());

    let dir = init_repo("t4-emoji");
    let store = dir.join(".trammel");
    let msg = "Fix crab 🦀 and rocket 🚀 and 日本語";
    let started = call(
        "start_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("goal", Value::string(msg)),
        ]),
        &dir,
        Some(&store),
    )
    .unwrap();
    let pid = get(&started, "plan_id").and_then(as_i64).unwrap();
    call(
        "add_note",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(pid)),
            ("text", Value::string(msg)),
        ]),
        &dir,
        Some(&store),
    )
    .unwrap();
    let plan = call(
        "get_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(pid)),
        ]),
        &dir,
        Some(&store),
    )
    .unwrap();
    assert_eq!(get(&plan, "goal").and_then(as_str), Some(msg));
    let notes = get(&plan, "notes").and_then(as_array).unwrap();
    assert_eq!(get(&notes[0], "text").and_then(as_str), Some(msg));

    call(
        "export_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(pid)),
            ("path", Value::string("plan_emoji.json")),
        ]),
        &dir,
        Some(&store),
    )
    .unwrap();
    let exported = json::parse(&fs::read_to_string(dir.join("plan_emoji.json")).unwrap()).unwrap();
    assert_eq!(get(&exported, "goal").and_then(as_str), Some(msg));

    let mut child = Command::new(trammel_mcp_bin())
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"add_note","arguments":{{"project_root":{},"plan_id":{pid},"text":"mcp \ud83e\udd80 ok"}}}}}}"#,
            json::to_string(&Value::string(dir.display().to_string()))
        )
        .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("-32700"),
        "surrogate pair rejected: {stdout}"
    );
    assert!(stdout.contains("\"isError\":false"), "{stdout}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t_p2_5_and_6_failed_verify_skips_commit_and_verify_fix_runs_host_oracle_and_spec_lock() {
    let dir = init_repo("t5-t6-repo");
    fs::create_dir_all(dir.join("tests")).unwrap();
    fs::write(
        dir.join("tests/test_a.py"),
        "import unittest\nfrom src.a import val\nclass T(unittest.TestCase):\n    def test_v(self):\n        self.assertEqual(val(), 2)\n",
    )
    .unwrap();
    git(&dir, &["add", "tests/test_a.py"]);
    git(&dir, &["commit", "-q", "-m", "add failing regression test"]);
    let head_before = git(&dir, &["rev-parse", "HEAD"]);

    // T-P2-5: Failing verify_step must NOT execute commit_phase1 git commit.
    fs::write(dir.join("src/a.py"), "def val():\n    return 2\n").unwrap();
    git(&dir, &["add", "src/a.py"]);
    let fail_cmd = if cfg!(windows) {
        vec!["cmd", "/C", "exit 1"]
    } else {
        vec!["sh", "-c", "exit 1"]
    };
    let r5 = call(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("rerun", Value::Bool(true)),
            (
                "test_cmd",
                Value::Array(fail_cmd.into_iter().map(Value::string).collect()),
            ),
            (
                "commit_phase1",
                obj(vec![
                    ("write_set", Value::Array(vec![Value::string("src/a.py")])),
                    ("execute_commit", Value::Bool(true)),
                    ("commit_message", Value::string("SHOULD NOT COMMIT")),
                    ("gpg_sign", Value::Bool(false)),
                ]),
            ),
        ]),
        &dir,
        Some(&dir.join(".trammel")),
    )
    .unwrap();
    assert_eq!(get(&r5, "success").and_then(as_bool), Some(false));
    assert_eq!(
        get(&r5, "commit_phase1")
            .and_then(|c| get(c, "commit_executed"))
            .and_then(as_bool),
        Some(false)
    );
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head_before);

    // T-P2-6: verify_fix must enforce host_oracle AND spec_lock_verify on Phase 2.
    let mut py = trammel::harness::python_cmd();
    py.extend(["-m", "unittest", "discover", "-s", "tests", "-v"].map(String::from));
    let py_val = Value::Array(py.into_iter().map(Value::String).collect());

    let r6_ho = call(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD")),
            (
                "test_files",
                Value::Array(vec![Value::string("tests/test_a.py")]),
            ),
            ("test_cmd", py_val.clone()),
            (
                "host_oracle",
                obj(vec![
                    ("observed_wire_peer", Value::string("127.0.0.1:8080")),
                    (
                        "expected_upstream_addr",
                        Value::string("api.example.com:443"),
                    ),
                    ("expected_target_count", Value::Int(999)),
                ]),
            ),
        ]),
        &dir,
        Some(&dir.join(".trammel")),
    )
    .unwrap();
    assert_eq!(
        get(&r6_ho, "success").and_then(as_bool),
        Some(false),
        "{r6_ho:?}"
    );
    assert_eq!(
        get(&r6_ho, "verify_fix_status").and_then(as_str),
        Some("HOST_ORACLE_FAILED")
    );
    assert_eq!(
        get(&r6_ho, "host_checks")
            .and_then(|h| get(h, "wire_provenance"))
            .and_then(as_str),
        Some("loopback_impostor_detected")
    );

    let r6_sl = call(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD")),
            (
                "test_files",
                Value::Array(vec![Value::string("tests/test_a.py")]),
            ),
            ("test_cmd", py_val),
            ("spec_lock_verify", Value::Bool(true)),
        ]),
        &dir,
        Some(&dir.join(".trammel")),
    )
    .unwrap();
    assert_eq!(
        get(&r6_sl, "success").and_then(as_bool),
        Some(false),
        "{r6_sl:?}"
    );
    assert_eq!(
        get(&r6_sl, "spec_lock_verified").and_then(as_bool),
        Some(false)
    );
    assert_eq!(
        get(&r6_sl, "verify_fix_status").and_then(as_str),
        Some("SPEC_LOCK_FAILED")
    );

    trammel::workspace::forget(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t_p2_12_utf8_char_boundary_go_c_cpp_csharp() {
    type LangCase<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);
    let cases: &[LangCase<'_>] = &[
        (
            "go",
            "t12-go",
            &[
                ("go.mod", "module example.com/t\n"),
                ("a.go", "package main\nvar import🦀 = 1\n"),
                ("b.go", "package main\nfunc main() {}\n"),
            ],
        ),
        ("c", "t12-c", &[("bad.c", "typedef int 🦀foo;\n")]),
        ("cpp", "t12-cpp", &[("bad.cpp", "void\u{3000}foo() {}\n")]),
        (
            "csharp",
            "t12-cs",
            &[("Bad.cs", "class C { int x\u{3000}Bar() { return 2; } }\n")],
        ),
    ];
    for (lang, tag, files) in cases {
        let dir = scratch(tag);
        for (rel, content) in *files {
            fs::write(dir.join(rel), content).unwrap();
        }
        let res = call(
            "decompose",
            obj(vec![
                ("project_root", Value::string(dir.display().to_string())),
                ("language", Value::string(*lang)),
                ("goal", Value::string("update files")),
            ]),
            &dir,
            None,
        );
        assert!(res.is_ok(), "{lang} panicked/failed: {res:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn t_p2_13_schema_corrupt_store_and_corrupt_journal_refusal() {
    let dir = init_repo("t13-store");
    let store_dir = dir.join(".trammel");
    fs::create_dir_all(&store_dir).unwrap();

    let bad_store = r#"{"schema_version": 1, "plans": 123}"#;
    fs::write(store_dir.join("store"), bad_store).unwrap();
    let err = call(
        "start_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("goal", Value::string("x")),
        ]),
        &dir,
        Some(&store_dir),
    )
    .unwrap_err();
    assert_eq!(err.code, "store");
    assert_eq!(
        fs::read_to_string(store_dir.join("store")).unwrap(),
        bad_store
    );
    assert_eq!(
        get(&trammel::ready::report(&dir, &store_dir, None), "ready").and_then(as_bool),
        Some(false)
    );

    fs::remove_file(store_dir.join("store")).unwrap();
    let bad_journal = "{CORRUPT_JOURNAL_LINE\n";
    fs::write(store_dir.join("journal"), bad_journal).unwrap();
    let err2 = call(
        "add_constraint",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("constraint_type", Value::string("rule")),
            ("description", Value::string("d")),
        ]),
        &dir,
        Some(&store_dir),
    )
    .unwrap_err();
    assert_eq!(err2.code, "store");
    assert_eq!(
        fs::read_to_string(store_dir.join("journal")).unwrap(),
        bad_journal
    );
    assert!(!store_dir.join("store").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t_p2_14_and_15_negative_limits_cli_mcp_flags_and_mcp_non_object_json() {
    assert_eq!(
        trammel::compact_io::compact_budget(&obj(vec![("max_bytes", Value::Int(-1))])),
        trammel::compact_io::MIN_COMPACT_MAX_BYTES
    );
    assert_eq!(
        trammel::compact_io::compact_budget(&obj(vec![("max_bytes", Value::Int(i64::MIN))])),
        trammel::compact_io::MIN_COMPACT_MAX_BYTES
    );
    let dir = init_repo("t14-t15-repo");
    let store = dir.join(".trammel");
    call(
        "resolve_failure",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("file_path", Value::string("src/a.py")),
            ("error_type", Value::string("err")),
            ("resolution", Value::string("fix")),
        ]),
        &dir,
        Some(&store),
    )
    .unwrap();
    let fh = call(
        "failure_history",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("limit", Value::Int(-1)),
        ]),
        &dir,
        Some(&store),
    )
    .unwrap();
    assert_eq!(as_array(&fh).unwrap().len(), 0);
    let dec = call(
        "decompose",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("goal", Value::string("edit src/a.py")),
            ("max_steps", Value::Int(-1)),
            ("num_beams", Value::Int(-1)),
        ]),
        &dir,
        Some(&store),
    )
    .unwrap();
    assert_eq!(get(&dec, "steps").and_then(as_array).unwrap().len(), 0);

    // T-P2-15a: `trammel mcp --bogus` exits 2 immediately without hanging on open stdin.
    let mut child = Command::new(trammel_bin())
        .args(["mcp", "--bogus"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _keep_stdin = child.stdin.take();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("trammel mcp --bogus hung on open stdin");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(2));

    // T-P2-15b: MCP returns -32600 on non-object / batch JSON instead of silent drop.
    let mut mcp = Command::new(trammel_mcp_bin())
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = mcp.stdin.as_mut().unwrap();
        for line in [
            "42",
            "\"hello\"",
            "true",
            "null",
            "[1,2,3]",
            r#"[{"jsonrpc":"2.0","id":10,"method":"ping"}]"#,
            r#"{"jsonrpc":"2.0","id":99,"method":"ping"}"#,
        ] {
            writeln!(stdin, "{line}").unwrap();
        }
    }
    let out = mcp.wait_with_output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.matches("-32600").count(), 6, "{stdout}");
    assert!(stdout.contains("\"id\":99"), "{stdout}");
    let _ = fs::remove_dir_all(&dir);
}
