//! v0.3.0 evolution integration tests for Trammel (Part 2b):
//! Pass #1 Adversarial QA regressions (`T1`, `T2`, `T5`, `T6`, `T7`, `T8`, `T9`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use trammel::canon::{as_bool, as_i64, as_str, get, obj};
use trammel::json::Value;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trammel-v03-ccqa-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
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
    git(&dir, &["config", "core.autocrlf", "false"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join(".gitignore"), ".trammel/\n.swarmwork/\n").unwrap();
    fs::write(dir.join("src/lib.rs"), "pub fn val() -> i32 { 1 }\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "initial"]);
    dir
}

fn call_tool(name: &str, args: Value, dir: &Path) -> Result<Value, trammel::contract::Failure> {
    trammel::tools::call(name, &args, dir, Some(&dir.join(".trammel")), false)
}

#[test]
fn pass1_qa_regressions_t1_t2_t5_t6_t7_t8_t9() {
    let dir = init_repo("qa-t1256789");
    let outside = scratch("qa-outside");
    let bin = env!("CARGO_BIN_EXE_trammel");
    let mcp_bin = PathBuf::from(bin).parent().unwrap().join(if cfg!(windows) {
        "trammel-mcp.exe"
    } else {
        "trammel-mcp"
    });

    // T1: Windows trailing-dot / trailing-space / ADS bypass into `.git/*` must be rejected.
    fs::write(dir.join("a.txt"), "hello\n").unwrap();
    git(&dir, &["add", "a.txt"]);
    for bad_msg in [".git./pwned_dot_msg", ".git /pwned_space", ".git:ads/msg"] {
        let res = trammel::commit_gate::verify_commit_phase1(
            &dir,
            &trammel::commit_gate::CommitPhase1Options {
                write_set: vec!["a.txt".into()],
                execute_commit: true,
                gpg_sign: Some(false),
                commit_msg_file: Some(PathBuf::from(bad_msg)),
                commit_message: Some("PWNED_BY_QA".into()),
                ..Default::default()
            },
        );
        assert!(res.is_err(), "T1: {bad_msg:?} must be rejected");
    }
    assert!(
        !dir.join(".git/pwned_dot_msg").exists(),
        "T1: .git/pwned_dot_msg must never be created"
    );

    // T2: export_plan(path=...) must confine inside project_root and outside .git / .trammel.
    let plan = call_tool(
        "start_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("goal", Value::string("edit src/lib.rs")),
            ("files", Value::Array(vec![Value::string("src/lib.rs")])),
        ]),
        &dir,
    )
    .unwrap();
    let pid = get(&plan, "plan_id").and_then(as_i64).unwrap();
    let out_export = outside.join("pwned_export_outside.json");
    for bad_path in [
        out_export.display().to_string(),
        dir.join(".git/pwned_export.json").display().to_string(),
        ".git./pwned_dot_export.json".to_string(),
        ".trammel/pwned_store_export.json".to_string(),
    ] {
        let err = call_tool(
            "export_plan",
            obj(vec![
                ("project_root", Value::string(dir.display().to_string())),
                ("plan_id", Value::Int(pid)),
                ("path", Value::string(bad_path.clone())),
            ]),
            &dir,
        )
        .unwrap_err();
        assert_eq!(err.code, "path_outside_root", "T2: {bad_path:?}");
    }
    assert!(!out_export.exists());
    assert!(!dir.join(".git/pwned_export.json").exists());
    // Valid repo-relative export inside project_root succeeds.
    assert!(call_tool(
        "export_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(pid)),
            ("path", Value::string("exported_plan.json")),
        ]),
        &dir,
    )
    .is_ok());
    assert!(dir.join("exported_plan.json").is_file());
    let _ = fs::remove_file(dir.join("exported_plan.json"));

    // T5: commit_phase1 failure must reset score=0.0, rewrite summary to FAIL, and fail verify_fix_status.
    let fake_secret = format!(
        "const K: &str = \"ghp_{}\";\n",
        "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"
    );
    fs::write(dir.join("secret.txt"), fake_secret).unwrap();
    git(&dir, &["reset", "-q", "HEAD", "a.txt"]);
    let _ = fs::remove_file(dir.join("a.txt"));
    git(&dir, &["add", "secret.txt"]);
    let no_op = Value::Array(
        trammel::harness::no_op_cmd()
            .into_iter()
            .map(Value::String)
            .collect(),
    );
    let cp1_fail = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("test_cmd", no_op),
            (
                "commit_phase1",
                obj(vec![(
                    "write_set",
                    Value::Array(vec![Value::string("secret.txt")]),
                )]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&cp1_fail, "success").and_then(as_bool), Some(false));
    assert_eq!(
        get(&cp1_fail, "score").and_then(trammel::canon::as_f64),
        Some(0.0),
        "T5: failed commit_phase1 must reset score to 0.0"
    );
    let cp1_sum = get(&cp1_fail, "summary").and_then(as_str).unwrap_or("");
    assert!(
        cp1_sum.starts_with("FAIL"),
        "T5: failed commit_phase1 summary must start with FAIL, got {cp1_sum:?}"
    );
    // Also verify verify_fix + failing commit_phase1 clears CAUSAL_VERIFIED & PASS summary on reply and receipt!
    let vf_cmd: Value = if cfg!(windows) {
        Value::Array(vec![
            Value::string("cmd"),
            Value::string("/C"),
            Value::string("if exist fix.ok (exit 0) else (exit 1)"),
        ])
    } else {
        Value::Array(vec![
            Value::string("sh"),
            Value::string("-c"),
            Value::string("test -f fix.ok"),
        ])
    };
    let vf_fail = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("verify_fix", Value::Bool(true)),
            ("test_cmd", vf_cmd),
            (
                "edits",
                Value::Array(vec![obj(vec![
                    ("path", Value::string("fix.ok")),
                    ("content", Value::string("1")),
                ])]),
            ),
            (
                "commit_phase1",
                obj(vec![(
                    "write_set",
                    Value::Array(vec![Value::string("secret.txt")]),
                )]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&vf_fail, "success").and_then(as_bool), Some(false));
    assert_eq!(
        get(&vf_fail, "score").and_then(trammel::canon::as_f64),
        Some(0.0)
    );
    assert_ne!(
        get(&vf_fail, "verify_fix_status").and_then(as_str),
        Some("CAUSAL_VERIFIED")
    );
    let vf_sum = get(&vf_fail, "summary").and_then(as_str).unwrap_or("");
    assert!(
        vf_sum.starts_with("FAIL"),
        "T5: verify_fix + commit_phase1 failure must rewrite summary to FAIL, got {vf_sum:?}"
    );
    let st_check = trammel::store::Store::open_shared(&dir.join(".trammel")).unwrap();
    let newest = st_check.receipts().into_iter().next().unwrap();
    let rec_sum = get(newest, "receipt")
        .and_then(|r| get(r, "summary"))
        .and_then(as_str)
        .unwrap_or("");
    assert!(
        rec_sum.starts_with("FAIL"),
        "T5: settled receipt summary must also be FAIL, got {rec_sum:?}"
    );
    drop(st_check);

    // T6 & T9: trammel-mcp must survive invalid UTF-8 stdin (-32700) and reject non-object arguments (-32602).
    let mut child = Command::new(&mcp_bin)
        .current_dir(&dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        let stdin = child.stdin.as_mut().unwrap();
        stdin.write_all(b"\xff\xfe\xfd\n").unwrap();
        stdin
            .write_all(
                br#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"status","arguments":"not_obj"}}"#,
            )
            .unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin
            .write_all(br#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#)
            .unwrap();
        stdin.write_all(b"\n").unwrap();
    }
    let mcp_out = child.wait_with_output().unwrap();
    assert!(
        mcp_out.status.success(),
        "T6: trammel-mcp must not crash on invalid UTF-8: stderr={}",
        String::from_utf8_lossy(&mcp_out.stderr)
    );
    let mcp_stdout = String::from_utf8_lossy(&mcp_out.stdout);
    assert!(
        mcp_stdout.contains("-32700"),
        "T6: expected -32700 on invalid UTF-8: {mcp_stdout}"
    );
    assert!(
        mcp_stdout.contains("-32602"),
        "T9: expected -32602 on non-object arguments: {mcp_stdout}"
    );
    assert!(
        mcp_stdout.contains(r#""id":3"#),
        "T6: expected server to keep serving ping id=3: {mcp_stdout}"
    );

    // T7: Damaged .trammel/store must NOT be silently wiped by next write!
    let corrupt_repo = init_repo("qa-t7-corrupt");
    fs::create_dir_all(corrupt_repo.join(".trammel")).unwrap();
    fs::write(corrupt_repo.join(".trammel/store"), "{truncated_corrupt").unwrap();
    let write_corrupt = call_tool(
        "add_constraint",
        obj(vec![
            (
                "project_root",
                Value::string(corrupt_repo.display().to_string()),
            ),
            ("text", Value::string("never wipe corrupt store")),
        ]),
        &corrupt_repo,
    );
    assert!(
        write_corrupt.is_err(),
        "T7: write on damaged .trammel/store must fail loudly instead of silently wiping it"
    );
    assert_eq!(
        fs::read_to_string(corrupt_repo.join(".trammel/store")).unwrap(),
        "{truncated_corrupt",
        "T7: damaged .trammel/store must remain untouched on refused write"
    );

    // T8: CLI argument parsing refuses --project-root=C:\, pre-subcommand --project-root $HOME ready, and run without --dry-run.
    let fs_root = if cfg!(windows) { r"C:\" } else { "/" };
    let eq_ready = Command::new(bin)
        .args(["ready", "--json", &format!("--project-root={fs_root}")])
        .output()
        .unwrap();
    assert!(
        !eq_ready.status.success(),
        "T8a: ready --project-root=fs_root must refuse: {}",
        String::from_utf8_lossy(&eq_ready.stdout)
    );
    let pre_flag = Command::new(bin)
        .args(["--project-root", fs_root, "ready", "--json"])
        .output()
        .unwrap();
    assert!(
        !pre_flag.status.success(),
        "T8b: pre-subcommand --project-root fs_root ready must refuse: {}",
        String::from_utf8_lossy(&pre_flag.stdout)
    );
    let run_bad = Command::new(bin)
        .args(["run", "do something", "--project-root", fs_root])
        .output()
        .unwrap();
    assert!(
        !run_bad.status.success(),
        "T8c: run without --dry-run must refuse fs_root: {}",
        String::from_utf8_lossy(&run_bad.stdout)
    );

    trammel::workspace::forget(&dir);
    let _ = (
        fs::remove_dir_all(&dir),
        fs::remove_dir_all(&outside),
        fs::remove_dir_all(&corrupt_repo),
    );
}
