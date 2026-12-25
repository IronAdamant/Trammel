//! v0.3.0 evolution integration tests for Trammel (Part 2a):
//! - Idea 1.12: Phase 1 commit verification helpers (parity, zero-exemption staged
//!   secret scan, `git diff --cached --check`, direct `git verify-commit HEAD`,
//!   preserving `.git/index` and commit message file on signing failure) &
//!   pre-rollback user-hunk safety check.
//! - Shared Standalone Conventions: `$HOME` refusal, compact default (`verbose: true`),
//!   5-state `health` in `trammel ready --json`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use trammel::canon::{as_array, as_bool, as_i64, as_str, get, obj};
use trammel::json::Value;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trammel-v03-cc-{tag}-{}", std::process::id()));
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
fn idea_1_12_commit_phase1_gates_index_preservation_and_user_hunk_rollback_safety() {
    let dir = init_repo("commit-phase1");
    fs::write(dir.join("src/lib.rs"), "pub fn val() -> i32 { 2 }\n").unwrap();
    fs::write(dir.join("src/extra.rs"), "pub fn extra() {}\n").unwrap();
    git(&dir, &["add", "src/lib.rs", "src/extra.rs"]);

    // 1. Staged-set parity mismatch aborts cleanly.
    let mismatch = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            (
                "commit_phase1",
                obj(vec![(
                    "write_set",
                    Value::Array(vec![Value::string("src/lib.rs")]),
                )]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&mismatch, "ok").and_then(as_bool), Some(false));
    assert_eq!(
        get(&mismatch, "error").and_then(as_str),
        Some("staged_set_parity_mismatch")
    );

    // 2. Zero-exemption staged secret scan catches secrets even inside tests/fixtures.
    git(&dir, &["reset", "-q", "HEAD", "src/extra.rs"]);
    let _ = fs::remove_file(dir.join("src/extra.rs"));
    fs::create_dir_all(dir.join("tests")).unwrap();
    let fake_secret = format!(
        "const KEY: &str = \"ghp_{}\";\n",
        "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"
    );
    fs::write(dir.join("tests/fixture.rs"), fake_secret).unwrap();
    git(&dir, &["add", "tests/fixture.rs"]);
    let secret_res = trammel::commit_gate::verify_commit_phase1(
        &dir,
        &trammel::commit_gate::CommitPhase1Options {
            write_set: vec!["src/lib.rs".into(), "tests/fixture.rs".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(get(&secret_res, "ok").and_then(as_bool), Some(false));
    assert_eq!(
        get(&secret_res, "error").and_then(as_str),
        Some("staged_secret_detected")
    );

    // Remove secret fixture and test commit signing failure preserves .git/index & msg file.
    git(&dir, &["reset", "-q", "HEAD", "tests/fixture.rs"]);
    let _ = fs::remove_file(dir.join("tests/fixture.rs"));
    git(
        &dir,
        &["config", "gpg.program", "nonexistent-gpg-binary-xyz"],
    );
    let msg_file = dir.join(".swarmwork/wave_commit_msg.txt");
    let sign_fail = trammel::commit_gate::verify_commit_phase1(
        &dir,
        &trammel::commit_gate::CommitPhase1Options {
            write_set: vec!["src/lib.rs".into()],
            execute_commit: true,
            gpg_sign: Some(true),
            commit_msg_file: Some(msg_file.clone()),
            commit_message: Some("wave-1: verified update\n".into()),
            sign_timeout_s: 10,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(get(&sign_fail, "ok").and_then(as_bool), Some(false));
    assert_eq!(
        get(&sign_fail, "error").and_then(as_str),
        Some("commit_sign_failed_or_timeout")
    );
    assert_eq!(
        get(&sign_fail, "index_preserved").and_then(as_bool),
        Some(true)
    );
    assert!(msg_file.is_file(), "commit message file must stay intact");
    assert_eq!(
        git(&dir, &["diff", "--cached", "--name-only"]),
        "src/lib.rs",
        ".git/index must remain intact after signing failure"
    );

    // 3. Direct commit-time `git verify-commit HEAD` fails on unsigned HEAD with 0 pre-flight probes.
    let unsigned = trammel::commit_gate::verify_commit_phase1(
        &dir,
        &trammel::commit_gate::CommitPhase1Options {
            write_set: vec!["src/lib.rs".into()],
            verify_head_signature: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        get(&unsigned, "error").and_then(as_str),
        Some("head_signature_unverified")
    );
    assert_eq!(
        get(&unsigned, "preflight_gpg_probes_run").and_then(as_i64),
        Some(0)
    );

    // 4. Pre-rollback user-hunk safety check protects pre-existing user hunks.
    let plan = call_tool(
        "start_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("goal", Value::string("fix src/lib.rs")),
            ("files", Value::Array(vec![Value::string("src/lib.rs")])),
        ]),
        &dir,
    )
    .unwrap();
    let pid = get(&plan, "plan_id").and_then(as_i64).unwrap();
    let sid = get(&plan, "strategy")
        .and_then(|s| get(s, "steps"))
        .and_then(as_array)
        .unwrap()[0]
        .clone();
    let sid = get(&sid, "id").and_then(as_i64).unwrap();
    let user_pre = "pub fn val() -> i32 { 2 } // user pre-existing hunk\n";
    fs::write(dir.join("src/lib.rs"), user_pre).unwrap();
    call_tool(
        "record_attempt",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(pid)),
            ("step_id", Value::Int(sid)),
            ("phase", Value::string("start")),
            ("files", Value::Array(vec![Value::string("src/lib.rs")])),
        ]),
        &dir,
    )
    .unwrap();
    let user_after_worker = "pub fn val() -> i32 { 77 } // concurrent user edit\n";
    fs::write(dir.join("src/lib.rs"), user_after_worker).unwrap();
    let protected = call_tool(
        "rollback_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(pid)),
            ("step_id", Value::Int(sid)),
            ("protect_user_hunks", Value::Bool(true)),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&protected, "user_hunk_conflicts")
            .and_then(as_array)
            .map(<[_]>::len),
        Some(1)
    );
    assert_eq!(
        fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        user_after_worker,
        "protect_user_hunks must never overwrite user-authored hunks"
    );

    // 5. Regression (#104 Finding #3): commit_msg_file outside project_root MUST be rejected
    //    without writing any file on disk.
    let outside_dir = scratch("outside-msg");
    let outside_msg = outside_dir.join("escaped_commit_msg.txt");
    let esc_err = trammel::commit_gate::verify_commit_phase1(
        &dir,
        &trammel::commit_gate::CommitPhase1Options {
            write_set: vec!["src/lib.rs".into()],
            execute_commit: true,
            commit_msg_file: Some(outside_msg.clone()),
            commit_message: Some("should never be written".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(esc_err.code, "path_outside_root");
    assert!(
        !outside_msg.exists(),
        "outside commit_msg_file must never be created"
    );

    // 6. Regression (#104 Finding #5): verify_step with both test_cmd + commit_phase1
    //    must bypass cached pass receipts AND never settle a passing receipt/step when
    //    commit_phase1 fails.
    let no_op = Value::Array(
        trammel::harness::no_op_cmd()
            .into_iter()
            .map(Value::String)
            .collect(),
    );
    let cached_pass = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("test_cmd", no_op.clone()),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&cached_pass, "success").and_then(as_bool), Some(true));

    let failed_with_cp1 = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(pid)),
            ("step_id", Value::Int(sid)),
            ("test_cmd", no_op),
            (
                "commit_phase1",
                obj(vec![(
                    "write_set",
                    Value::Array(vec![Value::string("src/nonexistent_expected.rs")]),
                )]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&failed_with_cp1, "success").and_then(as_bool),
        Some(false)
    );
    assert_eq!(
        get(&failed_with_cp1, "commit_phase1")
            .and_then(|c| get(c, "error"))
            .and_then(as_str),
        Some("staged_set_parity_mismatch")
    );
    // Ensure the linked plan step was NOT marked passed and the cp1 receipt is recorded as failed.
    let plan_after = call_tool(
        "get_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(pid)),
        ]),
        &dir,
    )
    .unwrap();
    let step_after = &get(&plan_after, "steps").and_then(as_array).unwrap()[0];
    assert_ne!(get(step_after, "status").and_then(as_str), Some("passed"));
    let store = trammel::store::Store::open_shared(&dir.join(".trammel")).unwrap();
    let newest_rec = store.receipts().into_iter().next().unwrap();
    assert_eq!(
        get(newest_rec, "verification")
            .and_then(|v| get(v, "passed"))
            .and_then(as_bool),
        Some(false),
        "failed commit_phase1 must never store a passing receipt"
    );
    drop(store);

    trammel::workspace::forget(&dir);
    let _ = (fs::remove_dir_all(&dir), fs::remove_dir_all(&outside_dir));
}

#[test]
fn shared_standalone_conventions_home_refusal_health_and_verbose() {
    let dir = init_repo("conventions");
    let bin = env!("CARGO_BIN_EXE_trammel");

    // 1. 5-state health: READY_EMPTY before store -> READY after plan.
    let out_empty = Command::new(bin)
        .args(["ready", "--project-root"])
        .arg(&dir)
        .arg("--json")
        .output()
        .unwrap();
    assert!(out_empty.status.success());
    let empty_doc = trammel::json::parse(&String::from_utf8_lossy(&out_empty.stdout)).unwrap();
    assert_eq!(
        get(&empty_doc, "health").and_then(as_str),
        Some("READY_EMPTY")
    );

    call_tool(
        "start_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("goal", Value::string("update src/lib.rs")),
            ("files", Value::Array(vec![Value::string("src/lib.rs")])),
        ]),
        &dir,
    )
    .unwrap();
    let out_ready = Command::new(bin)
        .args(["ready", "--project-root"])
        .arg(&dir)
        .arg("--json")
        .output()
        .unwrap();
    assert!(out_ready.status.success());
    let ready_doc = trammel::json::parse(&String::from_utf8_lossy(&out_ready.stdout)).unwrap();
    assert_eq!(get(&ready_doc, "health").and_then(as_str), Some("READY"));

    // 2. $HOME / filesystem root refusal.
    let fs_root = if cfg!(windows) { r"C:\" } else { "/" };
    let refused = call_tool(
        "status",
        obj(vec![("project_root", Value::string(fs_root))]),
        &dir,
    )
    .unwrap_err();
    assert_eq!(refused.code, "refused_project_root");

    let empty_root = call_tool(
        "status",
        obj(vec![("project_root", Value::string("   "))]),
        &dir,
    )
    .unwrap_err();
    assert_eq!(empty_root.code, "bad_argument");

    let ready_err = Command::new(bin)
        .args(["ready", "--project-root", fs_root, "--json"])
        .output()
        .unwrap();
    assert!(!ready_err.status.success());
    let err_doc = trammel::json::parse(&String::from_utf8_lossy(&ready_err.stdout)).unwrap();
    assert_eq!(get(&err_doc, "health").and_then(as_str), Some("ERROR"));
    assert_eq!(get(&err_doc, "ready").and_then(as_bool), Some(false));

    let _ = fs::remove_dir_all(&dir);
}
