//! Round 6 verification tests covering:
//! - Item 2: skipped tests pass by default (`skipped`, `skipped_tests`, `skipped_more`),
//!   fail under `strict_skips` / `--strict-skips`; non-runner output uses exit code
//!   and reports "no test counts recognised".
//! - Item 3: `verify_fix` reports "the base could not be built" on compile errors,
//!   missing dependencies, or non-zero exits with no failing test.
//! - Item 4: zero-setup `verify_step` on a commit of a linked worktree with no
//!   plan and no store yet returns `receipt_id`, `evidence`, and `verified_line`.
//! - Item 5: stagnation halts the next attempt start until progress checks are true;
//!   plain words across descriptions and errors; no "migrated from 3.x".

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use trammel::canon::{as_array, as_bool, as_i64, as_str, get, obj, stable};
use trammel::json::Value;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trammel-r6-{tag}-{}", std::process::id()));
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
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join(".gitignore"), ".trammel/\n").unwrap();
    fs::write(dir.join("src/a.rs"), "pub fn a() -> i32 { 1 }\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "initial"]);
    dir
}

fn shell_cmd(windows: &str, unix: &str) -> Value {
    let argv: Vec<&str> = if cfg!(windows) {
        vec!["cmd", "/C", windows]
    } else {
        vec!["sh", "-c", unix]
    };
    Value::Array(argv.into_iter().map(Value::string).collect())
}

fn call_tool(name: &str, args: Value, dir: &Path) -> Result<Value, trammel::contract::Failure> {
    trammel::tools::call(name, &args, dir, None, false)
}

#[test]
fn skipped_tests_pass_by_default_cap_at_ten_names_and_fail_under_strict_skips() {
    let dir = init_repo("skips");
    let win_lines = (1..=12)
        .map(|i| format!("echo test skip_{i:02} ... ignored"))
        .collect::<Vec<_>>()
        .join("& ");
    let unix_lines = (1..=12)
        .map(|i| format!("echo 'test skip_{i:02} ... ignored'"))
        .collect::<Vec<_>>()
        .join("; ");
    let cmd = shell_cmd(
        &format!("echo running 14 tests& echo test ok_1 ... ok& echo test ok_2 ... ok& {win_lines}& echo test result: ok. 2 passed; 0 failed; 12 ignored; 0 measured& exit /b 0"),
        &format!("echo 'running 14 tests'; echo 'test ok_1 ... ok'; echo 'test ok_2 ... ok'; {unix_lines}; echo 'test result: ok. 2 passed; 0 failed; 12 ignored; 0 measured'; exit 0"),
    );

    let pass = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("ref", Value::string("HEAD")),
            ("test_cmd", cmd.clone()),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&pass, "success").and_then(as_bool),
        Some(true),
        "{}",
        stable(&pass)
    );
    assert_eq!(get(&pass, "skipped").and_then(as_i64), Some(12));
    assert_eq!(get(&pass, "skipped_more").and_then(as_i64), Some(2));
    let names = get(&pass, "skipped_tests").and_then(as_array).unwrap();
    assert_eq!(names.len(), 10);
    assert_eq!(as_str(&names[0]), Some("skip_01"));
    assert_eq!(as_str(&names[9]), Some("skip_10"));
    assert_eq!(
        get(&pass, "test_counts")
            .and_then(|c| get(c, "skipped"))
            .and_then(as_i64),
        Some(12)
    );
    assert!(
        get(&pass, "verified_line")
            .and_then(as_str)
            .unwrap()
            .starts_with("verified: "),
        "{}",
        stable(&pass)
    );

    // Calling again replays from stored receipt with skipped metadata intact.
    let cached = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("ref", Value::string("HEAD")),
            ("test_cmd", cmd.clone()),
        ]),
        &dir,
    )
    .unwrap();
    assert!(get(&cached, "stored").is_some());
    assert_eq!(get(&cached, "success").and_then(as_bool), Some(true));
    assert_eq!(get(&cached, "skipped").and_then(as_i64), Some(12));
    assert_eq!(get(&cached, "skipped_more").and_then(as_i64), Some(2));
    assert_eq!(
        get(&cached, "skipped_tests")
            .and_then(as_array)
            .unwrap()
            .len(),
        10
    );

    // strict_skips: true must NOT reuse the cached pass and must fail.
    let strict = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("ref", Value::string("HEAD")),
            ("test_cmd", cmd),
            ("strict_skips", Value::Bool(true)),
        ]),
        &dir,
    )
    .unwrap();
    assert!(get(&strict, "stored").is_none());
    assert_eq!(get(&strict, "success").and_then(as_bool), Some(false));
    assert_eq!(get(&strict, "skipped").and_then(as_i64), Some(12));
    assert!(
        get(&strict, "verified_line").is_none(),
        "failed run must not emit verified_line"
    );
    let err_msg = get(&strict, "test_count_error").and_then(as_str).unwrap();
    assert!(
        err_msg.contains("strict_skips") && !err_msg.contains("denominator"),
        "{err_msg}"
    );

    // CLI --strict-skips works end-to-end.
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_trammel"));
    let cli_cmd = if cfg!(windows) {
        r#"["cmd","/C","echo running 2 tests& echo test a ... ok& echo test b ... ignored& echo test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured& exit /b 0"]"#
    } else {
        r#"["sh","-c","echo 'running 2 tests'; echo 'test a ... ok'; echo 'test b ... ignored'; echo 'test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured'; exit 0"]"#
    };
    let out = Command::new(bin)
        .current_dir(&dir)
        .args([
            "verify_step",
            "--project-root",
            dir.to_str().unwrap(),
            "--ref",
            "HEAD",
            "--test-cmd",
            cli_cmd,
            "--strict-skips",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed = trammel::json::parse(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let res = get(&parsed, "result").unwrap();
    assert_eq!(
        get(res, "success").and_then(as_bool),
        Some(false),
        "{}",
        stable(res)
    );
    assert_eq!(get(res, "skipped").and_then(as_i64), Some(1));

    trammel::workspace::forget(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn non_runner_output_is_not_misread_and_exit_code_decides() {
    let dir = init_repo("non-runner");
    let ok_cmd = shell_cmd(
        "echo checked: 0 errors in 12 files& exit /b 0",
        "echo 'checked: 0 errors in 12 files'; exit 0",
    );
    let pass = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("ref", Value::string("HEAD")),
            ("test_cmd", ok_cmd),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&pass, "success").and_then(as_bool),
        Some(true),
        "{}",
        stable(&pass)
    );
    assert!(get(&pass, "test_counts").is_none());
    assert_eq!(
        get(&pass, "test_counts_note").and_then(as_str),
        Some("no test counts recognised")
    );
    assert!(
        get(&pass, "summary")
            .and_then(as_str)
            .unwrap()
            .contains("no test counts recognised"),
        "{}",
        stable(&pass)
    );

    let fail_cmd = shell_cmd(
        "echo checked: 2 errors in 12 files& exit /b 1",
        "echo 'checked: 2 errors in 12 files'; exit 1",
    );
    let fail = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("ref", Value::string("HEAD")),
            ("test_cmd", fail_cmd),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&fail, "success").and_then(as_bool), Some(false));
    assert!(get(&fail, "test_counts").is_none());
    assert_eq!(
        get(&fail, "test_counts_note").and_then(as_str),
        Some("no test counts recognised")
    );
    assert!(get(&fail, "verified_line").is_none());

    trammel::workspace::forget(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn verify_fix_reports_base_could_not_be_built_for_compile_or_missing_dep_errors() {
    let dir = init_repo("vf-build-err");
    fs::write(dir.join("src/a.rs"), "pub fn a() -> i32 { 2 } // fixed\n").unwrap();

    // Case 1: Rust compile error on base, green on patched working tree -> NOT CAUSAL_VERIFIED.
    let compile_cmd = shell_cmd(
        "findstr /C:fixed src\\a.rs >nul && (echo running 1 test& echo test ok ... ok& echo test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured& exit /b 0) || (echo error[E0425]: cannot find function `new_fn` in this scope 1>&2& echo error: could not compile `demo` 1>&2& exit /b 101)",
        "if grep -q fixed src/a.rs; then echo 'running 1 test'; echo 'test ok ... ok'; echo 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured'; exit 0; else echo 'error[E0425]: cannot find function `new_fn` in this scope' >&2; echo 'error: could not compile `demo`' >&2; exit 101; fi",
    );
    let r1 = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD")),
            ("test_cmd", compile_cmd),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&r1, "success").and_then(as_bool),
        Some(false),
        "{}",
        stable(&r1)
    );
    assert_eq!(
        get(&r1, "verify_fix_status").and_then(as_str),
        Some("BASE_BUILD_FAILED")
    );
    assert!(
        get(&r1, "trace")
            .and_then(as_str)
            .unwrap()
            .contains("the base could not be built"),
        "{}",
        stable(&r1)
    );

    // Case 2: Missing Python dependency / pytest collection error on base -> NOT CAUSAL_VERIFIED.
    let dep_cmd = shell_cmd(
        "findstr /C:fixed src\\a.rs >nul && (echo === 1 passed in 0.05s ===& exit /b 0) || (echo ERROR collecting test_mod.py& echo ModuleNotFoundError: No module named 'missing_dep'& echo === 1 error in 0.02s ===& exit /b 2)",
        "if grep -q fixed src/a.rs; then echo '=== 1 passed in 0.05s ==='; exit 0; else echo 'ERROR collecting test_mod.py'; echo \"ModuleNotFoundError: No module named 'missing_dep'\"; echo '=== 1 error in 0.02s ==='; exit 2; fi",
    );
    let r2 = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD")),
            ("test_cmd", dep_cmd),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&r2, "success").and_then(as_bool),
        Some(false),
        "{}",
        stable(&r2)
    );
    assert_eq!(
        get(&r2, "verify_fix_status").and_then(as_str),
        Some("BASE_BUILD_FAILED")
    );
    assert!(
        get(&r2, "trace")
            .and_then(as_str)
            .unwrap()
            .contains("the base could not be built"),
        "{}",
        stable(&r2)
    );

    // Case 3: Unrecognised non-zero exit with no failing test -> NOT CAUSAL_VERIFIED.
    let mystery_cmd = shell_cmd(
        "findstr /C:fixed src\\a.rs >nul && (echo running 1 test& echo test ok ... ok& echo test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured& exit /b 0) || (echo environment broken 1>&2& exit /b 1)",
        "if grep -q fixed src/a.rs; then echo 'running 1 test'; echo 'test ok ... ok'; echo 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured'; exit 0; else echo 'environment broken' >&2; exit 1; fi",
    );
    let r3 = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD")),
            ("test_cmd", mystery_cmd),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&r3, "success").and_then(as_bool),
        Some(false),
        "{}",
        stable(&r3)
    );
    assert_eq!(
        get(&r3, "verify_fix_status").and_then(as_str),
        Some("BASE_BUILD_FAILED")
    );
    assert!(
        get(&r3, "trace")
            .and_then(as_str)
            .unwrap()
            .contains("the base could not be built"),
        "{}",
        stable(&r3)
    );

    trammel::workspace::forget(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn zero_setup_verify_step_on_linked_worktree_creates_store_receipt_and_verified_line() {
    let base = scratch("linked-wt");
    let main_repo = base.join("main");
    let wt_dir = base.join("wt-feature");
    fs::create_dir_all(main_repo.join("src")).unwrap();
    git(&main_repo, &["init", "-q"]);
    git(&main_repo, &["config", "core.autocrlf", "false"]);
    fs::write(main_repo.join(".gitignore"), ".trammel/\n").unwrap();
    fs::write(main_repo.join("src/lib.rs"), "pub fn v() -> i32 { 1 }\n").unwrap();
    git(&main_repo, &["add", "."]);
    git(&main_repo, &["commit", "-q", "-m", "main"]);

    git(
        &main_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            wt_dir.to_str().unwrap(),
        ],
    );
    fs::write(wt_dir.join("src/lib.rs"), "pub fn v() -> i32 { 2 }\n").unwrap();
    git(&wt_dir, &["add", "src/lib.rs"]);
    git(&wt_dir, &["commit", "-q", "-m", "feature commit"]);
    let wt_head = git(&wt_dir, &["rev-parse", "HEAD"]);

    // Confirm neither main repo nor linked worktree has a store yet.
    assert!(!main_repo.join(".trammel").exists());
    assert!(!wt_dir.join(".trammel").exists());

    let cmd = shell_cmd(
        "findstr /C:2 src\\lib.rs >nul && (echo running 2 tests& echo test t1 ... ok& echo test t2 ... ok& echo test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured& exit /b 0) || exit /b 1",
        "grep -q '2' src/lib.rs && echo 'running 2 tests' && echo 'test t1 ... ok' && echo 'test t2 ... ok' && echo 'test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured'",
    );

    // Call verify_step with worktree_root (no plan, no store created beforehand), running from main_repo cwd.
    let reply = call_tool(
        "verify_step",
        obj(vec![
            ("worktree_root", Value::string(wt_dir.display().to_string())),
            ("ref", Value::string("HEAD")),
            ("test_cmd", cmd.clone()),
        ]),
        &main_repo,
    )
    .unwrap();
    assert_eq!(
        get(&reply, "success").and_then(as_bool),
        Some(true),
        "{}",
        stable(&reply)
    );
    assert_eq!(
        get(&reply, "commit").and_then(as_str),
        Some(wt_head.as_str())
    );
    let receipt_id = get(&reply, "receipt_id").and_then(as_i64).unwrap();
    assert_eq!(
        get(&reply, "receipt")
            .and_then(|r| get(r, "id"))
            .and_then(as_i64),
        Some(receipt_id)
    );
    let evidence = get(&reply, "evidence").and_then(as_str).unwrap();
    assert!(
        evidence.starts_with("trammel:.trammel/store#plan-"),
        "{evidence}"
    );
    let vline = get(&reply, "verified_line").and_then(as_str).unwrap();
    assert!(vline.starts_with("verified: "), "{vline}");
    assert!(
        vline.contains(&format!("| evidence: {evidence}")),
        "{vline}"
    );
    assert!(
        vline.contains("2 executed, 2 passed, 0 failed, 0 skipped"),
        "{vline}"
    );

    // Store was created in the linked worktree; main repo remains untouched.
    assert!(wt_dir.join(".trammel").join("store").is_file());
    assert!(!main_repo.join(".trammel").exists());

    // Stored row preserves praxis-trust fields: receipt.tree, receipt.command, receipt.test_counts, verification.passed.
    let store_doc =
        trammel::json::parse(&fs::read_to_string(wt_dir.join(".trammel/store")).unwrap()).unwrap();
    let step_row = get(&store_doc, "steps")
        .and_then(as_array)
        .unwrap()
        .iter()
        .find(|r| get(r, "id").and_then(as_i64) == Some(receipt_id))
        .unwrap();
    assert_eq!(get(step_row, "role").and_then(as_str), Some("receipt"));
    assert_eq!(
        get(step_row, "receipt")
            .and_then(|r| get(r, "tree"))
            .and_then(as_str),
        Some(format!("commit:{wt_head}").as_str())
    );
    assert!(get(step_row, "receipt")
        .and_then(|r| get(r, "command"))
        .and_then(as_str)
        .is_some());
    assert_eq!(
        get(step_row, "receipt")
            .and_then(|r| get(r, "test_counts"))
            .and_then(|c| get(c, "executed"))
            .and_then(as_i64),
        Some(2)
    );
    assert_eq!(
        get(step_row, "verification")
            .and_then(|v| get(v, "passed"))
            .and_then(as_bool),
        Some(true)
    );

    // find_receipt looks it up and includes verified_line; missing lookup has why_empty.
    let found = call_tool(
        "find_receipt",
        obj(vec![
            ("worktree_root", Value::string(wt_dir.display().to_string())),
            ("receipt_id", Value::Int(receipt_id)),
        ]),
        &main_repo,
    )
    .unwrap();
    assert_eq!(get(&found, "found").and_then(as_i64), Some(1));
    let first = &get(&found, "receipts").and_then(as_array).unwrap()[0];
    assert_eq!(get(first, "verified_line").and_then(as_str), Some(vline));

    let empty = call_tool(
        "find_receipt",
        obj(vec![
            ("worktree_root", Value::string(wt_dir.display().to_string())),
            ("ref", Value::string("HEAD")),
            ("test_cmd", Value::string("cargo test --no-such")),
        ]),
        &main_repo,
    )
    .unwrap();
    assert_eq!(get(&empty, "found").and_then(as_i64), Some(0));
    assert!(
        get(&empty, "why_empty")
            .and_then(as_str)
            .unwrap()
            .contains("verify_step"),
        "{}",
        stable(&empty)
    );

    trammel::workspace::forget(&wt_dir);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn stagnation_halts_next_start_until_progress_checks_are_true_and_descriptions_use_plain_words() {
    let dir = init_repo("stagnation-plain");
    let plan = call_tool(
        "start_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("goal", Value::string("fix src/a.rs")),
            ("files", Value::Array(vec![Value::string("src/a.rs")])),
        ]),
        &dir,
    )
    .unwrap();
    let plan_id = get(&plan, "plan_id").and_then(as_i64).unwrap();
    let step_id = get(
        &get(&plan, "strategy")
            .and_then(|s| get(s, "steps"))
            .and_then(as_array)
            .unwrap()[0],
        "id",
    )
    .and_then(as_i64)
    .unwrap();

    let cap = |attempt: &str| {
        obj(vec![
            ("attempt", Value::string(attempt)),
            ("failure_class", Value::string("deterministic_regression")),
            ("next_role", Value::string("builder")),
            ("brief_attribution_checked", Value::Bool(true)),
            ("failing_command", Value::string("cargo test")),
            ("error_signature", Value::string("assert eq failed")),
            ("causal_fact", Value::string("wrong offset")),
            ("forbidden_dead_end", Value::string("do not clamp")),
            ("guardrail", Value::string("keep offset exact")),
        ])
    };

    // Gen 1 fail -> no halt yet.
    call_tool(
        "record_attempt",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            ("phase", Value::string("fail")),
            ("capsule", cap("gen-1")),
        ]),
        &dir,
    )
    .unwrap();

    // Gen 2 fail with no stagnation answers -> trips stagnation.
    let g2 = call_tool(
        "record_attempt",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            ("phase", Value::string("fail")),
            ("capsule", cap("gen-2")),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&g2, "stagnation_tripped").and_then(as_bool), Some(true));

    // Blind next attempt start is stopped by the stagnation halt.
    let blocked = call_tool(
        "record_attempt",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            ("phase", Value::string("start")),
            ("files", Value::Array(vec![Value::string("src/a.rs")])),
        ]),
        &dir,
    )
    .unwrap_err();
    assert_eq!(blocked.code, "stagnation_halted");
    assert!(blocked.message.contains("halted"), "{}", blocked.message);

    // Passing all three progress checks clears the halt and starts the new attempt.
    let resumed = call_tool(
        "record_attempt",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            ("phase", Value::string("start")),
            ("files", Value::Array(vec![Value::string("src/a.rs")])),
            ("state_advanced", Value::Bool(true)),
            ("hypothesis_falsified", Value::Bool(true)),
            ("structurally_different", Value::Bool(true)),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&resumed, "phase").and_then(as_str), Some("start"));

    // Plain words across tool descriptions: no private labels or "migrated from 3.x".
    let specs: Vec<Value> = trammel::tools::all_names()
        .into_iter()
        .map(|name| {
            obj(vec![
                ("name", Value::string(name)),
                (
                    "description",
                    Value::string(trammel::catalogue::description(name)),
                ),
                ("inputSchema", trammel::catalogue::input_schema(name)),
            ])
        })
        .collect();
    let dumped = stable(&Value::Array(specs));
    for banned in [
        "PA-06",
        "PA-04",
        "IDEA-",
        "denominator honesty",
        "migrated from 3.x",
    ] {
        assert!(
            !dumped.contains(banned),
            "tools/list contains banned phrase {banned:?}"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pytest_collection_nameerror_and_bare_zero_errors_and_skipped_more_math_and_clean_worktree() {
    // 1. pytest -q collection NameError on base must report BASE_BUILD_FAILED, never CAUSAL_VERIFIED.
    let dir = init_repo("p1-pytest-coll");
    fs::write(dir.join("src/a.rs"), "pub fn a() -> i32 { 2 } // fixed\n").unwrap();
    let py_coll = shell_cmd(
        "findstr /C:fixed src\\a.rs >nul && (echo 1 passed in 0.05s& exit /b 0) || (echo ERROR test_mod.py - NameError: name 'foo' is not defined& echo 1 error in 0.02s& exit /b 2)",
        "if grep -q fixed src/a.rs; then echo '1 passed in 0.05s'; exit 0; else echo \"ERROR test_mod.py - NameError: name 'foo' is not defined\"; echo '1 error in 0.02s'; exit 2; fi",
    );
    let vf = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD")),
            ("test_cmd", py_coll),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&vf, "success").and_then(as_bool),
        Some(false),
        "{}",
        stable(&vf)
    );
    assert_eq!(
        get(&vf, "verify_fix_status").and_then(as_str),
        Some("BASE_BUILD_FAILED"),
        "{}",
        stable(&vf)
    );
    assert!(
        get(&vf, "trace")
            .and_then(as_str)
            .unwrap()
            .contains("the base could not be built"),
        "{}",
        stable(&vf)
    );

    // 2. Generic "0 errors in 1.2s" (exit 0) is NOT misread as pytest.
    let bare_zero = shell_cmd(
        "echo 0 errors in 1.2s& exit /b 0",
        "echo '0 errors in 1.2s'; exit 0",
    );
    let ok = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("ref", Value::string("HEAD")),
            ("test_cmd", bare_zero),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&ok, "success").and_then(as_bool),
        Some(true),
        "{}",
        stable(&ok)
    );
    assert!(get(&ok, "test_counts").is_none(), "{}", stable(&ok));
    assert_eq!(
        get(&ok, "test_counts_note").and_then(as_str),
        Some("no test counts recognised")
    );

    // 3. skipped_more: 15 skipped with 0 names omits skipped_tests & skipped_more;
    //    15 skipped with 3 names emits skipped_more: 12.
    let no_names = shell_cmd(
        "echo === 2 passed, 15 skipped in 0.10s ===& exit /b 0",
        "echo '=== 2 passed, 15 skipped in 0.10s ==='; exit 0",
    );
    let r_no = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("ref", Value::string("HEAD")),
            ("test_cmd", no_names),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&r_no, "success").and_then(as_bool),
        Some(true),
        "{}",
        stable(&r_no)
    );
    assert_eq!(get(&r_no, "skipped").and_then(as_i64), Some(15));
    assert!(get(&r_no, "skipped_tests").is_none(), "{}", stable(&r_no));
    assert!(get(&r_no, "skipped_more").is_none(), "{}", stable(&r_no));

    let three_names = shell_cmd(
        "echo tests/a.py::t1 SKIPPED& echo tests/a.py::t2 SKIPPED& echo tests/a.py::t3 SKIPPED& echo === 2 passed, 15 skipped in 0.10s ===& exit /b 0",
        "echo 'tests/a.py::t1 SKIPPED'; echo 'tests/a.py::t2 SKIPPED'; echo 'tests/a.py::t3 SKIPPED'; echo '=== 2 passed, 15 skipped in 0.10s ==='; exit 0",
    );
    let r_three = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("ref", Value::string("HEAD")),
            ("test_cmd", three_names),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&r_three, "skipped").and_then(as_i64), Some(15));
    assert_eq!(
        get(&r_three, "skipped_tests")
            .and_then(as_array)
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        get(&r_three, "skipped_more").and_then(as_i64),
        Some(12),
        "{}",
        stable(&r_three)
    );

    trammel::workspace::forget(&dir);
    let _ = fs::remove_dir_all(&dir);

    // 4. Cold linked worktree WITHOUT .trammel/ in .gitignore stays clean in git status!
    let base = scratch("p1-clean-wt");
    let main_repo = base.join("main");
    let wt_dir = base.join("wt");
    fs::create_dir_all(main_repo.join("src")).unwrap();
    git(&main_repo, &["init", "-q"]);
    git(&main_repo, &["config", "core.autocrlf", "false"]);
    fs::write(main_repo.join("src/lib.rs"), "pub fn v() -> i32 { 1 }\n").unwrap();
    git(&main_repo, &["add", "."]);
    git(&main_repo, &["commit", "-q", "-m", "main"]);
    git(
        &main_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat",
            wt_dir.to_str().unwrap(),
        ],
    );
    assert!(!wt_dir.join(".gitignore").exists());

    let pass_cmd = shell_cmd(
        "echo running 1 test& echo test ok ... ok& echo test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured& exit /b 0",
        "echo 'running 1 test'; echo 'test ok ... ok'; echo 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured'; exit 0",
    );
    let res = call_tool(
        "verify_step",
        obj(vec![
            ("worktree_root", Value::string(wt_dir.display().to_string())),
            ("ref", Value::string("HEAD")),
            ("test_cmd", pass_cmd),
        ]),
        &main_repo,
    )
    .unwrap();
    assert_eq!(
        get(&res, "success").and_then(as_bool),
        Some(true),
        "{}",
        stable(&res)
    );
    assert!(wt_dir.join(".trammel/store").is_file());
    assert_eq!(
        git(&wt_dir, &["status", "--porcelain=v1"]),
        "",
        "zero-setup verify_step must leave git status clean via info/exclude"
    );
    assert_eq!(git(&main_repo, &["status", "--porcelain=v1"]), "");

    trammel::workspace::forget(&wt_dir);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn verify_fix_pytest_tb_no_app_error_log_and_error_only_summary() {
    let dir = init_repo("p2-vf-pytest");
    fs::write(dir.join("src/a.rs"), "pub fn a() -> i32 { 2 } // fixed\n").unwrap();

    // 1. Genuine failing pytest -q --tb=no test whose SUT logs `ERROR app.db connection refused`
    //    must return CAUSAL_VERIFIED, never BASE_BUILD_FAILED.
    let tb_no_cmd = shell_cmd(
        "findstr /C:fixed src\\a.rs >nul && (echo 1 passed in 0.05s& exit /b 0) || (echo ERROR app.db connection refused& echo FAILED tests/test_a.py::test_bug - assert 1 == 2& echo 1 failed in 0.05s& exit /b 1)",
        "if grep -q fixed src/a.rs; then echo '1 passed in 0.05s'; exit 0; else echo 'ERROR app.db connection refused'; echo 'FAILED tests/test_a.py::test_bug - assert 1 == 2'; echo '1 failed in 0.05s'; exit 1; fi",
    );
    let r1 = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD")),
            ("test_cmd", tb_no_cmd),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&r1, "success").and_then(as_bool),
        Some(true),
        "{}",
        stable(&r1)
    );
    assert_eq!(
        get(&r1, "verify_fix_status").and_then(as_str),
        Some("CAUSAL_VERIFIED"),
        "{}",
        stable(&r1)
    );
    let pre_failed = get(&r1, "pre_fix_phase")
        .and_then(|p| get(p, "failed_tests"))
        .and_then(as_array)
        .unwrap();
    assert_eq!(
        get(&pre_failed[0], "name").and_then(as_str),
        Some("tests/test_a.py::test_bug"),
        "{}",
        stable(&r1)
    );

    // 2. Genuine failing test with p1_failed_count > 0 even when SUT prints "build failed"
    //    and no individual failed_tests entry is parsed -> still CAUSAL_VERIFIED.
    let count_only_cmd = shell_cmd(
        "findstr /C:fixed src\\a.rs >nul && (echo 1 passed in 0.05s& exit /b 0) || (echo simulated build failed message& echo 1 failed in 0.05s& exit /b 1)",
        "if grep -q fixed src/a.rs; then echo '1 passed in 0.05s'; exit 0; else echo 'simulated build failed message'; echo '1 failed in 0.05s'; exit 1; fi",
    );
    let r2 = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD")),
            ("test_cmd", count_only_cmd),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&r2, "success").and_then(as_bool),
        Some(true),
        "{}",
        stable(&r2)
    );
    assert_eq!(
        get(&r2, "verify_fix_status").and_then(as_str),
        Some("CAUSAL_VERIFIED"),
        "{}",
        stable(&r2)
    );

    // 3. Pytest error-only summary (`=== 1 error in 0.02s ===`, exit 2, no `ERROR ` line)
    //    must return BASE_BUILD_FAILED, not NON_CAUSAL_TEST_FAIL.
    let err_summary_cmd = shell_cmd(
        "findstr /C:fixed src\\a.rs >nul && (echo === 1 passed in 0.05s ===& exit /b 0) || (echo === 1 error in 0.02s ===& exit /b 2)",
        "if grep -q fixed src/a.rs; then echo '=== 1 passed in 0.05s ==='; exit 0; else echo '=== 1 error in 0.02s ==='; exit 2; fi",
    );
    let r3 = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD")),
            ("test_cmd", err_summary_cmd),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&r3, "success").and_then(as_bool),
        Some(false),
        "{}",
        stable(&r3)
    );
    assert_eq!(
        get(&r3, "verify_fix_status").and_then(as_str),
        Some("BASE_BUILD_FAILED"),
        "{}",
        stable(&r3)
    );
    assert!(
        get(&r3, "trace")
            .and_then(as_str)
            .unwrap()
            .contains("the base could not be built"),
        "{}",
        stable(&r3)
    );

    trammel::workspace::forget(&dir);
    let _ = fs::remove_dir_all(&dir);
}
