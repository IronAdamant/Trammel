//! Section 2 evolution end-to-end verification tests for Trammel v4.7.0:
//! - 2.7.1: FailureCapsule, safe path-scoped rollback_step/record_attempt, Stagnation Breaker
//! - 2.7.2: Frozen seam refs + emit_seam_defect (reopen_count <= 1), dual-phase verify_fix,
//!   PA-06 detached-worktree preflight guard, denominator honesty, 5-state tool_ledger
//! - 2.7.3: Stored trajectories win rates, #153 read-side non-creation, --no-optional-locks,
//!   #190 doc parity & schema/group invariants.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use trammel::canon::{as_array, as_bool, as_i64, as_str, get, obj, stable};
use trammel::json::Value;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trammel-s2-{tag}-{}", std::process::id()));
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
    fs::write(
        dir.join("src/b.rs"),
        "pub fn b() -> i32 { crate::a::a() + 1 }\n",
    )
    .unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "initial"]);
    dir
}

fn call_tool(name: &str, args: Value, dir: &Path) -> Result<Value, trammel::contract::Failure> {
    trammel::tools::call(name, &args, dir, Some(&dir.join(".trammel")), false)
}

fn sample_capsule(
    attempt: &str,
    failure_class: &str,
    next_role: &str,
    brief_checked: bool,
) -> Value {
    obj(vec![
        ("attempt", Value::string(attempt)),
        ("failure_class", Value::string(failure_class)),
        ("next_role", Value::string(next_role)),
        ("brief_attribution_checked", Value::Bool(brief_checked)),
        ("failing_command", Value::string("cargo test --lib parser")),
        (
            "error_signature",
            Value::string("panic: index out of bounds at src/a.rs:12"),
        ),
        (
            "causal_fact",
            Value::string("Header length included checksum twice"),
        ),
        (
            "forbidden_dead_end",
            Value::string("Do not clamp payload_len; fix header offset"),
        ),
        (
            "guardrail",
            Value::string("Preserve payload_len <= buf.len() - HEADER_LEN"),
        ),
        (
            "target_scope",
            Value::Array(vec![Value::string("src/a.rs")]),
        ),
    ])
}

fn shell_cmd(windows: &str, unix: &str) -> Value {
    let argv: Vec<&str> = if cfg!(windows) {
        vec!["cmd", "/C", windows]
    } else {
        vec!["sh", "-c", unix]
    };
    Value::Array(argv.into_iter().map(Value::string).collect())
}

#[test]
fn failure_capsule_validation_and_stagnation_breaker() {
    let dir = init_repo("capsule");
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
    let step_id = get(&plan, "strategy")
        .and_then(|s| get(s, "steps"))
        .and_then(as_array)
        .unwrap()[0]
        .clone();
    let step_id = get(&step_id, "id").and_then(as_i64).unwrap();

    // PA-04 #15: brief_attribution_checked: false MUST fail closed.
    let bad_brief = call_tool(
        "record_attempt",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            ("phase", Value::string("fail")),
            (
                "capsule",
                sample_capsule("gen-1", "deterministic_regression", "builder", false),
            ),
        ]),
        &dir,
    );
    assert_eq!(bad_brief.unwrap_err().code, "invalid_capsule");

    // Invalid failure_class MUST fail closed.
    let bad_class = call_tool(
        "record_attempt",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            (
                "capsule",
                sample_capsule("gen-1", "unknown_class", "builder", true),
            ),
        ]),
        &dir,
    );
    assert_eq!(bad_class.unwrap_err().code, "invalid_capsule");

    // Valid Gen 1 capsule renders <= 12 lines and does not trip stagnation yet.
    let g1 = call_tool(
        "record_attempt",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            (
                "capsule",
                sample_capsule("gen-1", "deterministic_regression", "builder", true),
            ),
        ]),
        &dir,
    )
    .unwrap();
    let yaml = get(&g1, "capsule_yaml").and_then(as_str).unwrap();
    assert!(
        yaml.lines().count() <= 12,
        "capsule exceeded 12 lines:\n{yaml}"
    );
    assert_eq!(
        get(&g1, "stagnation_tripped").and_then(as_bool),
        Some(false)
    );
    assert_eq!(get(&g1, "action").and_then(as_str), Some("CONTINUE"));

    // Gen 2 failure with missing stagnation answers trips HALT_ESCALATE.
    let g2_halt = call_tool(
        "record_attempt",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            (
                "capsule",
                sample_capsule("gen-2", "deterministic_regression", "builder", true),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&g2_halt, "stagnation_tripped").and_then(as_bool),
        Some(true)
    );
    assert_eq!(
        get(&g2_halt, "action").and_then(as_str),
        Some("HALT_ESCALATE")
    );
    assert_eq!(
        get(&g2_halt, "recommended_next_role").and_then(as_str),
        Some("debugger")
    );

    // Gen 2 failure with one false answer still trips HALT_ESCALATE.
    let g2_partial = call_tool(
        "record_attempt",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            (
                "capsule",
                sample_capsule("gen-2", "harness_or_fixture_defect", "coordinator", true),
            ),
            (
                "stagnation",
                obj(vec![
                    ("state_advanced", Value::Bool(true)),
                    ("hypothesis_falsified", Value::Bool(true)),
                    ("structurally_different", Value::Bool(false)),
                ]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&g2_partial, "stagnation_tripped").and_then(as_bool),
        Some(true)
    );
    assert_eq!(
        get(&g2_partial, "action").and_then(as_str),
        Some("HALT_ESCALATE")
    );
    assert_eq!(
        get(&g2_partial, "recommended_next_role").and_then(as_str),
        Some("coordinator")
    );

    // Gen 2 failure with all 3 answers true allows next gen.
    let g2_allow = call_tool(
        "record_attempt",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            (
                "capsule",
                sample_capsule("gen-2", "deterministic_regression", "debugger", true),
            ),
            (
                "stagnation",
                obj(vec![
                    ("state_advanced", Value::Bool(true)),
                    ("hypothesis_falsified", Value::Bool(true)),
                    ("structurally_different", Value::Bool(true)),
                ]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&g2_allow, "stagnation_tripped").and_then(as_bool),
        Some(false)
    );
    assert_eq!(
        get(&g2_allow, "action").and_then(as_str),
        Some("ALLOW_NEXT_GEN")
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rollback_step_restores_scoped_tracked_and_removes_only_worker_created_files() {
    let dir = init_repo("rollback");
    // Unrelated dirty tracked file and unrelated untracked file outside step scope.
    fs::write(dir.join("src/b.rs"), "// unrelated dirty edit\n").unwrap();
    fs::write(dir.join("outside.txt"), "keep outside\n").unwrap();
    // Pre-existing untracked file inside step scope BEFORE attempt starts.
    fs::write(dir.join("src/pre_existing.txt"), "existed before worker\n").unwrap();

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
    let step_id = get(&plan, "strategy")
        .and_then(|s| get(s, "steps"))
        .and_then(as_array)
        .unwrap()[0]
        .clone();
    let step_id = get(&step_id, "id").and_then(as_i64).unwrap();

    let declared = Value::Array(vec![
        Value::string("src/a.rs"),
        Value::string("src/pre_existing.txt"),
        Value::string("src/worker_new.rs"),
        Value::string("src/worker_staged.rs"),
    ]);

    // Snapshot before worker runs.
    let started = call_tool(
        "record_attempt",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            ("phase", Value::string("start")),
            ("files", declared.clone()),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&started, "attempt").and_then(as_str), Some("gen-1"));

    // Worker modifies + stages src/a.rs, creates src/worker_new.rs, creates + stages src/worker_staged.rs.
    fs::write(dir.join("src/a.rs"), "pub fn a() -> i32 { 999 }\n").unwrap();
    git(&dir, &["add", "src/a.rs"]);
    fs::write(dir.join("src/worker_new.rs"), "pub fn tmp() {}\n").unwrap();
    fs::write(dir.join("src/worker_staged.rs"), "pub fn staged() {}\n").unwrap();
    git(&dir, &["add", "src/worker_staged.rs"]);

    // Safe path-scoped rollback with FailureCapsule.
    let rb = call_tool(
        "rollback_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            (
                "capsule",
                sample_capsule("gen-1", "deterministic_regression", "builder", true),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&rb, "rolled_back").and_then(as_bool),
        Some(true),
        "{}",
        stable(&rb)
    );
    assert_eq!(
        stable(get(&rb, "restored_tracked").unwrap()),
        r#"["src/a.rs"]"#
    );
    assert_eq!(
        stable(get(&rb, "removed_created").unwrap()),
        r#"["src/worker_new.rs","src/worker_staged.rs"]"#
    );
    assert_eq!(
        stable(get(&rb, "preserved_pre_existing").unwrap()),
        r#"["src/pre_existing.txt"]"#
    );

    // Verify filesystem state byte-for-byte.
    assert_eq!(
        fs::read_to_string(dir.join("src/a.rs")).unwrap(),
        "pub fn a() -> i32 { 1 }\n"
    );
    assert!(!dir.join("src/worker_new.rs").exists());
    assert!(!dir.join("src/worker_staged.rs").exists());
    assert_eq!(
        fs::read_to_string(dir.join("src/pre_existing.txt")).unwrap(),
        "existed before worker\n"
    );
    assert_eq!(
        fs::read_to_string(dir.join("src/b.rs")).unwrap(),
        "// unrelated dirty edit\n"
    );
    assert_eq!(
        fs::read_to_string(dir.join("outside.txt")).unwrap(),
        "keep outside\n"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn seam_contracts_and_emit_seam_defect_enforce_reopen_cap_one() {
    let dir = init_repo("seam");
    let seam_contracts = Value::Array(vec![obj(vec![
        ("seam_id", Value::string("memory-arena-lease-v1")),
        (
            "contract_ref",
            Value::string("arena-spec#lease-contract@sha256-c1:deadbeef"),
        ),
        ("wave", Value::string("wave-1")),
        ("files", Value::Array(vec![Value::string("src/a.rs")])),
    ])]);
    let plan = call_tool(
        "start_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("goal", Value::string("update src/a.rs and src/b.rs")),
            (
                "files",
                Value::Array(vec![Value::string("src/a.rs"), Value::string("src/b.rs")]),
            ),
            ("seam_contracts", seam_contracts),
        ]),
        &dir,
    )
    .unwrap();
    let plan_id = get(&plan, "plan_id").and_then(as_i64).unwrap();
    let got = call_tool(
        "get_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
        ]),
        &dir,
    )
    .unwrap();
    let steps = get(&got, "steps").and_then(as_array).unwrap();
    let step_a = steps
        .iter()
        .find(|s| get(s, "file").and_then(as_str) == Some("src/a.rs"))
        .unwrap();
    let step_a_id = get(step_a, "id").and_then(as_i64).unwrap();
    assert!(
        get(step_a, "seam_refs").is_some(),
        "frozen seam ref must be attached: {}",
        stable(step_a)
    );

    // Mark step_a passed via verify_step.
    let pass_cmd = Value::Array(
        trammel::harness::no_op_cmd()
            .into_iter()
            .map(Value::String)
            .collect(),
    );
    let ver = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_a_id)),
            ("test_cmd", pass_cmd.clone()),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&ver, "success").and_then(as_bool), Some(true));

    // First SEAM_DEFECT_SIGNAL reopens upstream step_a (reopen_count == 1).
    let defect_args = |clause: &str| {
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
            ("seam_id", Value::string("memory-arena-lease-v1")),
            ("reporter_agent", Value::string("builder-wave-2")),
            ("reporter_wave", Value::string("wave-2")),
            ("conflicting_clause", Value::string(clause)),
            (
                "empirical_evidence",
                Value::string("src/b.rs:1 holds mutex during teardown"),
            ),
            (
                "proposed_contract_delta",
                Value::string("Add lock-independent deferred path"),
            ),
            (
                "affected_paths",
                Value::Array(vec![Value::string("src/a.rs")]),
            ),
        ])
    };
    let d1 = call_tool(
        "emit_seam_defect",
        defect_args("preconditions[1]: caller does not hold mu"),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&d1, "signal").and_then(as_str),
        Some("SEAM_DEFECT_SIGNAL")
    );
    assert_eq!(get(&d1, "reopen_count").and_then(as_i64), Some(1));
    assert_eq!(get(&d1, "reopened").and_then(as_bool), Some(true));
    assert_eq!(get(&d1, "action").and_then(as_str), Some("REOPEN_UPSTREAM"));
    assert_eq!(get(&d1, "halt_escalate").and_then(as_bool), Some(false));
    assert_eq!(
        stable(get(&d1, "reopened_steps").unwrap()),
        format!("[{step_a_id}]")
    );

    // resume now points back at reopened step_a!
    let resumed = call_tool(
        "resume",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&resumed, "next_step")
            .and_then(|s| get(s, "id"))
            .and_then(as_i64),
        Some(step_a_id),
        "{}",
        stable(&resumed)
    );

    // Re-pass step_a, then emit 2nd SEAM_DEFECT_SIGNAL on the same seam_id -> HALT_ESCALATE!
    call_tool(
        "record_steps",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            (
                "steps",
                Value::Array(vec![obj(vec![
                    ("step_id", Value::Int(step_a_id)),
                    ("status", Value::string("passed")),
                ])]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    let d2 = call_tool(
        "emit_seam_defect",
        defect_args("preconditions[2]: second seam conflict"),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&d2, "reopen_count").and_then(as_i64), Some(2));
    assert_eq!(get(&d2, "reopened").and_then(as_bool), Some(false));
    assert_eq!(stable(get(&d2, "reopened_steps").unwrap()), "[]");
    assert_eq!(get(&d2, "action").and_then(as_str), Some("HALT_ESCALATE"));
    assert_eq!(get(&d2, "halt_escalate").and_then(as_bool), Some(true));
    assert_eq!(
        get(&d2, "recommended_next_role").and_then(as_str),
        Some("human")
    );

    // Step A MUST remain passed (not reopened on reopen_count > 1).
    let after = call_tool(
        "get_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("plan_id", Value::Int(plan_id)),
        ]),
        &dir,
    )
    .unwrap();
    let steps = get(&after, "steps").and_then(as_array).unwrap();
    let step_a = steps
        .iter()
        .find(|s| get(s, "id").and_then(as_i64) == Some(step_a_id))
        .unwrap();
    assert_eq!(get(step_a, "status").and_then(as_str), Some("passed"));

    trammel::workspace::forget(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn verify_fix_proves_causal_red_to_green_and_rejects_tautological_tests() {
    let dir = init_repo("verify-fix");
    fs::write(dir.join("bug.txt"), "broken\n").unwrap();
    git(&dir, &["add", "bug.txt"]);
    git(&dir, &["commit", "-q", "-m", "add buggy file"]);

    // Apply fix in working tree (uncommitted).
    fs::write(dir.join("bug.txt"), "fixed\n").unwrap();

    // Causal test: fails on clean HEAD ("broken"), passes on patched working tree ("fixed").
    let causal_cmd = shell_cmd(
        "findstr /C:fixed bug.txt >nul && (echo running 1 test& echo test bug_fix ... ok& echo test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured& exit /b 0) || (echo running 1 test& echo test bug_fix ... FAILED& echo test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured& exit /b 1)",
        "if grep -q fixed bug.txt; then echo 'running 1 test'; echo 'test bug_fix ... ok'; echo 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured'; exit 0; else echo 'running 1 test'; echo 'test bug_fix ... FAILED'; echo 'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured'; exit 1; fi",
    );

    let ok = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD")),
            ("test_cmd", causal_cmd),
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
    assert_eq!(
        get(&ok, "verify_fix_status").and_then(as_str),
        Some("CAUSAL_VERIFIED")
    );
    assert_eq!(
        get(&ok, "pre_fix_phase")
            .and_then(|p| get(p, "status"))
            .and_then(as_str),
        Some("PRE_FIX_RED")
    );
    assert_eq!(
        get(&ok, "post_fix_phase")
            .and_then(|p| get(p, "status"))
            .and_then(as_str),
        Some("POST_FIX_GREEN")
    );
    assert!(
        get(&ok, "evidence").and_then(as_str).is_some(),
        "must emit causal receipt evidence"
    );
    let ledger = get(&ok, "tool_ledger").unwrap();
    trammel::ledger::validate(ledger).unwrap();

    // Tautological test: passes on clean HEAD before fix -> NON_CAUSAL_TEST_FAIL.
    let tautological_cmd = shell_cmd(
        "echo running 1 test& echo test always_ok ... ok& echo test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured& exit /b 0",
        "echo 'running 1 test'; echo 'test always_ok ... ok'; echo 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured'; exit 0",
    );
    let bad = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD")),
            ("test_cmd", tautological_cmd),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&bad, "success").and_then(as_bool),
        Some(false),
        "{}",
        stable(&bad)
    );
    assert_eq!(
        get(&bad, "code").and_then(as_str),
        Some("NON_CAUSAL_TEST_FAIL")
    );
    assert_eq!(
        get(&bad, "verify_fix_status").and_then(as_str),
        Some("NON_CAUSAL_TEST_FAIL")
    );
    let bad_ledger = get(&bad, "tool_ledger").unwrap();
    trammel::ledger::validate(bad_ledger).unwrap();
    let entries = as_array(bad_ledger).unwrap();
    assert_eq!(get(&entries[0], "status").and_then(as_str), Some("FAIL"));
    assert_eq!(get(&entries[1], "status").and_then(as_str), Some("NOT_RUN"));

    trammel::workspace::forget(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn denominator_honesty_tool_ledger_and_pa06_detached_worktree_guard() {
    let dir = init_repo("denom-pa06");

    // 1. Zero executed tests MUST fail closed despite exit 0.
    let zero_cmd = shell_cmd(
        "echo running 0 tests& echo test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured& exit /b 0",
        "echo 'running 0 tests'; echo 'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured'; exit 0",
    );
    let zero_res = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("test_cmd", zero_cmd),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&zero_res, "success").and_then(as_bool),
        Some(false),
        "{}",
        stable(&zero_res)
    );
    assert!(get(&zero_res, "test_count_error")
        .and_then(as_str)
        .unwrap()
        .contains("0 tests executed"));
    let zl = get(&zero_res, "tool_ledger").unwrap();
    trammel::ledger::validate(zl).unwrap();
    assert_eq!(
        get(&as_array(zl).unwrap()[0], "status").and_then(as_str),
        Some("FAIL")
    );

    // 2. Skipped tests pass by default (reporting skipped + skipped_tests) and fail under strict_skips.
    let skip_cmd = shell_cmd(
        "echo running 3 tests& echo test a ... ok& echo test b ... ok& echo test slow ... ignored& echo test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured& exit /b 0",
        "echo 'running 3 tests'; echo 'test a ... ok'; echo 'test b ... ok'; echo 'test slow ... ignored'; echo 'test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured'; exit 0",
    );
    let skip_pass = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("test_cmd", skip_cmd.clone()),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&skip_pass, "success").and_then(as_bool), Some(true));
    assert_eq!(get(&skip_pass, "skipped").and_then(as_i64), Some(1));
    assert_eq!(
        stable(get(&skip_pass, "skipped_tests").unwrap()),
        r#"["slow"]"#
    );
    let skip_res = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("test_cmd", skip_cmd),
            ("strict_skips", Value::Bool(true)),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&skip_res, "success").and_then(as_bool), Some(false));
    assert!(get(&skip_res, "test_count_error")
        .and_then(as_str)
        .unwrap()
        .contains("strict_skips"));
    assert_eq!(
        get(&skip_res, "test_counts")
            .and_then(|c| get(c, "skipped"))
            .and_then(as_i64),
        Some(1)
    );

    // 3. Missing binary reports NOT_INSTALLED in tool_ledger.
    let missing_res = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            (
                "test_cmd",
                Value::Array(vec![Value::string("trammel_nonexistent_bin_470")]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&missing_res, "success").and_then(as_bool), Some(false));
    let ml = get(&missing_res, "tool_ledger").unwrap();
    trammel::ledger::validate(ml).unwrap();
    assert_eq!(
        get(&as_array(ml).unwrap()[0], "status").and_then(as_str),
        Some("NOT_INSTALLED")
    );

    // 4. PA-06: dirty working tree + ref warns; preflight_uncommitted on detached HEAD refuses!
    fs::write(dir.join("src/a.rs"), "pub fn a() -> i32 { 2 }\n").unwrap();
    let pass_cmd = Value::Array(
        trammel::harness::no_op_cmd()
            .into_iter()
            .map(Value::String)
            .collect(),
    );
    let warned = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("ref", Value::string("HEAD")),
            ("test_cmd", pass_cmd.clone()),
        ]),
        &dir,
    )
    .unwrap();
    let warn_text = get(&warned, "worktree_warning").and_then(as_str).unwrap();
    assert!(warn_text.contains("committed snapshot"), "{warn_text}");
    assert!(
        !warn_text.contains("PA-06"),
        "plain words only: {warn_text}"
    );

    // Detach HEAD and invoke preflight_uncommitted: true -> refused fail-closed.
    git(&dir, &["checkout", "-q", "--detach", "HEAD"]);
    let refused = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("preflight_uncommitted", Value::Bool(true)),
            ("test_cmd", pass_cmd),
        ]),
        &dir,
    )
    .unwrap_err();
    assert_eq!(refused.code, "detached_worktree_preflight");

    trammel::workspace::forget(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stored_trajectories_feed_list_strategies_and_explore() {
    let dir = init_repo("trajectories");
    let store_path = dir.join(".trammel");
    {
        let mut store = trammel::store::Store::open(&store_path).unwrap();
        let pid = store.create_plan("test", &obj(vec![]));
        for _ in 0..5 {
            store.log_trajectory(pid, 0, "leaf_first", 2, true, None);
        }
        for _ in 0..3 {
            store.log_trajectory(pid, 1, "bottom_up", 0, false, Some("boom"));
        }
        store.save().unwrap();
    }

    let strategies = call_tool(
        "list_strategies",
        obj(vec![(
            "project_root",
            Value::string(dir.display().to_string()),
        )]),
        &dir,
    )
    .unwrap();
    let list = as_array(&strategies).unwrap();
    let leaf = list
        .iter()
        .find(|s| get(s, "name").and_then(as_str) == Some("leaf_first"))
        .unwrap();
    let bottom = list
        .iter()
        .find(|s| get(s, "name").and_then(as_str) == Some("bottom_up"))
        .unwrap();
    assert_eq!(get(leaf, "successes").and_then(as_i64), Some(5));
    assert_eq!(get(leaf, "failures").and_then(as_i64), Some(0));
    assert_eq!(get(bottom, "successes").and_then(as_i64), Some(0));
    assert_eq!(get(bottom, "failures").and_then(as_i64), Some(3));

    let explored = call_tool(
        "explore",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("goal", Value::string("update src/a.rs and src/b.rs")),
            ("num_beams", Value::Int(3)),
        ]),
        &dir,
    )
    .unwrap();
    let beams = get(&explored, "beams").and_then(as_array).unwrap();
    assert_eq!(
        get(&beams[0], "variant").and_then(as_str),
        Some("leaf_first"),
        "highest win-rate trajectory strategy must rank first: {}",
        stable(&explored)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn issue_153_read_only_tools_create_zero_trammel_files_on_untouched_repo() {
    let dir = init_repo("ro-153");
    let trammel_dir = dir.join(".trammel");
    assert!(!trammel_dir.exists());

    let root_arg = ("project_root", Value::string(dir.display().to_string()));
    let calls: Vec<(&str, Value)> = vec![
        ("status", obj(vec![root_arg.clone()])),
        ("list_plans", obj(vec![root_arg.clone()])),
        ("get_constraints", obj(vec![root_arg.clone()])),
        ("list_recipes", obj(vec![root_arg.clone()])),
        (
            "get_recipe",
            obj(vec![root_arg.clone(), ("goal", Value::string("fix a"))]),
        ),
        ("failure_history", obj(vec![root_arg.clone()])),
        ("usage_stats", obj(vec![root_arg.clone()])),
        (
            "available_steps",
            obj(vec![
                root_arg.clone(),
                ("plan_id", Value::Int(1)),
                ("agent_id", Value::string("a")),
            ]),
        ),
        ("list_strategies", obj(vec![root_arg.clone()])),
        ("find_receipt", obj(vec![root_arg.clone()])),
        ("estimate", obj(vec![root_arg.clone()])),
        (
            "decompose",
            obj(vec![
                root_arg.clone(),
                ("goal", Value::string("update src/a.rs")),
            ]),
        ),
        (
            "explore",
            obj(vec![
                root_arg.clone(),
                ("goal", Value::string("update src/a.rs")),
            ]),
        ),
        (
            "start_plan",
            obj(vec![
                root_arg.clone(),
                ("goal", Value::string("update src/a.rs")),
                ("persist", Value::Bool(false)),
            ]),
        ),
    ];
    for (tool, args) in calls {
        let res = call_tool(tool, args, &dir);
        assert!(
            res.is_ok(),
            "{tool} failed on untouched repo: {:?}",
            res.err()
        );
        assert!(
            !trammel_dir.exists(),
            "{tool} created .trammel/ on read (#153)!"
        );
    }

    // Missing-plan read calls return plan_not_found WITHOUT creating .trammel/.
    for tool in [
        "get_plan",
        "resume",
        "history",
        "export_plan",
        "verify_plan",
    ] {
        let err = call_tool(
            tool,
            obj(vec![root_arg.clone(), ("plan_id", Value::Int(1))]),
            &dir,
        )
        .unwrap_err();
        assert_eq!(err.code, "plan_not_found", "{tool}");
        assert!(
            !trammel_dir.exists(),
            "{tool} created .trammel/ on missing-plan read (#153)!"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn git_spawns_use_no_optional_locks_and_never_reset_hard() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if p.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = fs::read_to_string(&p).unwrap();
            let non_test = text.split("#[cfg(test)]").next().unwrap_or(&text);
            // Only src/gitref.rs constructs git commands directly, and it sets --no-optional-locks & GIT_OPTIONAL_LOCKS=0.
            let is_gitref = p.file_name().and_then(|n| n.to_str()) == Some("gitref.rs");
            if is_gitref {
                assert!(
                    non_test.contains("--no-optional-locks"),
                    "gitref.rs missing --no-optional-locks"
                );
                assert!(
                    non_test.contains("GIT_OPTIONAL_LOCKS"),
                    "gitref.rs missing GIT_OPTIONAL_LOCKS=0"
                );
            } else {
                assert!(
                    !non_test.contains("Command::new(\"git\")") && !non_test.contains("program(\"git\")"),
                    "{} must spawn git through gitref::git_cmd so --no-optional-locks is always set",
                    p.display()
                );
            }
            assert!(
                !non_test.contains("reset\", \"--hard") && !non_test.contains("clean\", \"-fd"),
                "{} must never run git reset --hard or git clean -fd",
                p.display()
            );
        }
    }
}

#[test]
fn doc_parity_matches_live_tool_surface_and_schemas() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let total = trammel::tools::all_names().len();
    let primary = trammel::tools::PRIMARY.len();
    assert_eq!(total, 39);
    assert_eq!(primary, 16);

    // Every tool has a schema file and appears in README.md's tool-groups table.
    let readme = fs::read_to_string(root.join("README.md")).unwrap();
    for tool in trammel::tools::all_names() {
        assert!(
            root.join("schemas")
                .join(format!("{tool}.schema.json"))
                .is_file(),
            "missing schemas/{tool}.schema.json"
        );
        assert!(
            readme.contains(&format!("`{tool}`")),
            "README.md missing tool `{tool}`"
        );
    }

    // Docs must match live counts and contain zero stale 13/33 counts.
    for (rel, must_contain) in [
        (
            "README.md",
            vec![format!("{primary} primary"), format!("all {total}")],
        ),
        (
            "AGENTS.md",
            vec![
                format!("**{total} tools**"),
                format!("primary surface is {primary}"),
            ],
        ),
        (
            "CLAUDE.md",
            vec![
                format!("**{total} tools**"),
                format!("Primary surface is {primary}"),
            ],
        ),
        (
            "COMPLETE_PROJECT_DOCUMENTATION.md",
            vec![format!("{total} MCP tools, {primary} primary")],
        ),
        ("docs/LLM_CONTRACT.md", vec![format!("{total} tools")]),
        (
            "wiki-local/glossary.md",
            vec![format!("The {primary} tools"), format!("all {total}")],
        ),
        (
            "wiki-local/spec-project.md",
            vec![format!("{total} tools"), format!("{primary} primary")],
        ),
    ] {
        let text = fs::read_to_string(root.join(rel)).unwrap();
        for needle in must_contain {
            assert!(
                text.contains(&needle),
                "{rel} missing expected count phrase {needle:?}"
            );
        }
        assert!(
            !text.contains("13 primary"),
            "{rel} still has stale '13 primary'"
        );
        assert!(!text.contains("all 33"), "{rel} still has stale 'all 33'");
        assert!(
            !text.contains("33 MCP tools"),
            "{rel} still has stale '33 MCP tools'"
        );
    }

    // Preserve Mem-Harness disabled Trammel group/tool names (ignored_disable == 0).
    let switches = trammel::groups::Switches::parse(
        None,
        Some("locks, add_constraint, get_constraints, deactivate_constraint"),
    );
    assert!(
        switches.is_ok(),
        "Mem-Harness Trammel disable switches broke: {:?}",
        switches.err()
    );
}

#[test]
fn edits_and_test_edits_reject_non_array_values_while_allowing_missing_null_and_arrays() {
    let dir = init_repo("edits-validation");
    let root_arg = ("project_root", Value::string(dir.display().to_string()));
    let pass_cmd = Value::Array(
        trammel::harness::no_op_cmd()
            .into_iter()
            .map(Value::String)
            .collect(),
    );

    let single_obj = obj(vec![
        ("path", Value::string("src/a.rs")),
        ("content", Value::string("pub fn a() -> i32 { 2 }\n")),
    ]);
    let bad_values = vec![
        ("object", single_obj.clone()),
        ("string", Value::string("src/a.rs")),
        ("int", Value::Int(1)),
        ("float", Value::Float(1.5)),
        ("bool", Value::Bool(true)),
    ];

    for (label, bad) in &bad_values {
        let err = call_tool(
            "verify_step",
            obj(vec![
                root_arg.clone(),
                ("test_cmd", pass_cmd.clone()),
                ("edits", bad.clone()),
            ]),
            &dir,
        )
        .unwrap_err();
        assert_eq!(err.code, "bad_edit", "edits={label}");
        assert!(
            err.message.contains("edits") && err.message.contains("array"),
            "edits={label}: {}",
            err.message
        );

        let err = call_tool(
            "verify_step",
            obj(vec![
                root_arg.clone(),
                ("verify_fix", Value::Bool(true)),
                ("base_ref", Value::string("HEAD")),
                ("test_cmd", pass_cmd.clone()),
                ("test_edits", bad.clone()),
            ]),
            &dir,
        )
        .unwrap_err();
        assert_eq!(err.code, "bad_edit", "verify_fix test_edits={label}");
        assert!(
            err.message.contains("test_edits") && err.message.contains("array"),
            "verify_fix test_edits={label}: {}",
            err.message
        );
    }

    // Omitted edits/test_edits works cleanly.
    let omitted = call_tool(
        "verify_step",
        obj(vec![root_arg.clone(), ("test_cmd", pass_cmd.clone())]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&omitted, "success").and_then(as_bool), Some(true));

    // Explicit null for edits and test_edits works cleanly.
    let nulled = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("test_cmd", pass_cmd.clone()),
            ("edits", Value::Null),
            ("test_edits", Value::Null),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&nulled, "success").and_then(as_bool), Some(true));

    // Valid array for edits works cleanly.
    let valid_edits = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("test_cmd", pass_cmd),
            ("edits", Value::Array(vec![single_obj])),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&valid_edits, "success").and_then(as_bool), Some(true));

    // Valid arrays for both edits and test_edits work cleanly under verify_fix.
    let causal_cmd = shell_cmd(
        "findstr /C:marker_ok test_probe.txt >nul && findstr /C:fixed_value src\\a.rs >nul && (echo running 1 test& echo test probe ... ok& echo test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured& exit /b 0) || (echo running 1 test& echo test probe ... FAILED& echo test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured& exit /b 1)",
        "if grep -q marker_ok test_probe.txt && grep -q fixed_value src/a.rs; then echo 'running 1 test'; echo 'test probe ... ok'; echo 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured'; exit 0; else echo 'running 1 test'; echo 'test probe ... FAILED'; echo 'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured'; exit 1; fi",
    );
    let valid_vf = call_tool(
        "verify_step",
        obj(vec![
            root_arg,
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD")),
            ("test_cmd", causal_cmd),
            (
                "test_edits",
                Value::Array(vec![obj(vec![
                    ("path", Value::string("test_probe.txt")),
                    ("content", Value::string("marker_ok\n")),
                ])]),
            ),
            (
                "edits",
                Value::Array(vec![obj(vec![
                    ("path", Value::string("src/a.rs")),
                    (
                        "content",
                        Value::string("pub fn a() -> i32 { 42 } // fixed_value\n"),
                    ),
                ])]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&valid_vf, "verify_fix_status").and_then(as_str),
        Some("CAUSAL_VERIFIED"),
        "{}",
        stable(&valid_vf)
    );

    trammel::workspace::forget(&dir);
    let _ = fs::remove_dir_all(&dir);
}
