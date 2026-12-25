//! Two-phase causal fix verification (`verify_fix`).
//!
//! First principles:
//! - A regression test only proves a fix caused the green build if the exact
//!   same test fails on the unfixed base commit (`PRE_FIX_RED`) and passes on
//!   the patched tree (`POST_FIX_GREEN`).
//! - A test that is already green on the clean base proves nothing and fails as
//!   `NON_CAUSAL_TEST_FAIL`.
//! - A build error, missing dependency, or non-zero exit with no failing test on
//!   the base is never proof of `PRE_FIX_RED`; it reports "the base could not
//!   be built" (`BASE_BUILD_FAILED`).

use crate::canon;
use crate::harness::{self, Refusal, VerifyRequest};
use crate::json::Value;
use crate::ledger::{self, LedgerEntry, LedgerStatus};
use crate::verify_fix_checks::{
    all_loader_or_import_errors, build_phase1_edits, detect_base_build_error, first_cmd_evidence,
    ledger_has_status, merge_edits, phase_summary,
};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Input for dual-phase causal fix verification.
pub struct VerifyFixRequest {
    pub root: PathBuf,
    pub base_ref: String,
    pub test_cmd: Vec<String>,
    pub test_edits: Vec<(String, String)>,
    pub fix_edits: Vec<(String, String)>,
    pub test_files: Vec<String>,
    pub timeout: Duration,
    pub full_output: bool,
    pub strict_skips: bool,
    pub cancel: Option<Arc<AtomicBool>>,
    pub host_oracle: crate::host_oracle::HostOracleSpec,
    pub spec_lock_verify: bool,
    pub spec_lock_manifest: Option<String>,
}

/// Run Phase 1 (`PRE_FIX_RED` on clean `base_ref` + regression test) then
/// Phase 2 (`POST_FIX_GREEN` on patched tree), returning one causal verdict
/// with a `tool_ledger`.
pub fn run(req: &VerifyFixRequest) -> Result<Value, Refusal> {
    if req.test_cmd.is_empty() {
        return Err(Refusal {
            code: "no_test_cmd",
            message: "verify_fix requires a test command".into(),
            hint: "Pass test_cmd or configure test_cmd in .trammel.json".into(),
        });
    }
    let base_commit =
        crate::gitref::resolve(&req.root, &req.base_ref).map_err(|message| Refusal {
            code: "bad_ref",
            message,
            hint:
                "Pass base_ref as a branch, tag or commit id (default HEAD) in this git repository"
                    .into(),
        })?;
    let started = Instant::now();
    let phase1_edits = build_phase1_edits(&req.root, &req.test_files, &req.test_edits)?;
    let phase2_edits = merge_edits(&req.test_edits, &req.fix_edits);

    let phase1_req = VerifyRequest {
        edits: phase1_edits,
        git_ref: Some(req.base_ref.clone()),
        full_output: req.full_output,
        strict_skips: false,
        cancel: req.cancel.clone(),
        ..VerifyRequest::new(req.root.clone(), req.test_cmd.clone(), req.timeout)
    };
    let phase1 = harness::verify(&phase1_req);
    let cmd_label = req.test_cmd.join(" ");
    let short_base = base_commit[..base_commit.len().min(12)].to_string();

    let flag = |v: &Value, k: &str| canon::get(v, k).and_then(canon::as_bool) == Some(true);
    let p1_ok = flag(&phase1, "success");
    let p1_timed_out = flag(&phase1, "timed_out");
    let p1_cancelled = flag(&phase1, "cancelled");
    let p1_preflight_bad = canon::get(&phase1, "preflight")
        .and_then(|p| canon::get(p, "ok"))
        .and_then(canon::as_bool)
        == Some(false);
    let p1_not_installed = ledger_has_status(&phase1, "NOT_INSTALLED");
    let p1_unsupported = ledger_has_status(&phase1, "UNSUPPORTED_ENV");
    let p1_executed = canon::get(&phase1, "test_counts")
        .and_then(|c| canon::get(c, "executed"))
        .and_then(canon::as_i64);
    let p1_failed_count = canon::get(&phase1, "test_counts")
        .and_then(|c| canon::get(c, "failed"))
        .and_then(canon::as_i64)
        .unwrap_or(0);
    let p1_failed_tests = canon::get(&phase1, "failed_tests")
        .and_then(canon::as_array)
        .unwrap_or(&[]);
    let p1_combined = format!(
        "{}\n{}",
        canon::get(&phase1, "output")
            .and_then(canon::as_str)
            .unwrap_or(""),
        canon::get(&phase1, "trace")
            .and_then(canon::as_str)
            .unwrap_or("")
    );
    let p1_build_err = detect_base_build_error(&p1_combined);

    if p1_not_installed || p1_unsupported || p1_timed_out || p1_cancelled || p1_preflight_bad {
        let st = if p1_not_installed {
            LedgerStatus::NotInstalled
        } else if p1_unsupported {
            LedgerStatus::UnsupportedEnv
        } else if p1_cancelled {
            LedgerStatus::NotRun
        } else {
            LedgerStatus::Fail
        };
        let detail = canon::get(&phase1, "trace")
            .and_then(canon::as_str)
            .unwrap_or("pre-fix base phase could not establish a valid test failure");
        let ledger_entries = vec![
            LedgerEntry::new(format!("{cmd_label} [pre_fix_base]"), st, detail),
            LedgerEntry::new(
                format!("{cmd_label} [post_fix]"),
                LedgerStatus::NotRun,
                "skipped because pre-fix base run did not execute cleanly",
            ),
        ];
        return Ok(early_fail(
            req,
            &base_commit,
            &started,
            &phase1,
            if p1_cancelled { "cancelled" } else { "failed" },
            None,
            "PRE_FIX_INVALID",
            detail,
            &format!("FAIL verify_fix pre-fix phase invalid on {short_base}: {detail}"),
            ledger_entries,
        ));
    }

    if p1_ok || (p1_executed == Some(0) && p1_build_err.is_none()) {
        let reason = if p1_ok {
            format!("NON_CAUSAL_TEST_FAIL: test passed on clean base {short_base} before fix; test does not prove causality")
        } else {
            format!("NON_CAUSAL_TEST_FAIL: 0 tests executed on clean base {short_base}; pre-fix failure was not proved")
        };
        let ledger_entries = vec![
            LedgerEntry::new(
                format!("{cmd_label} [pre_fix_base]"),
                LedgerStatus::Fail,
                &reason,
            ),
            LedgerEntry::new(
                format!("{cmd_label} [post_fix]"),
                LedgerStatus::NotRun,
                "skipped after NON_CAUSAL_TEST_FAIL on clean base",
            ),
        ];
        return Ok(early_fail(
            req,
            &base_commit,
            &started,
            &phase1,
            "failed",
            Some("NON_CAUSAL_TEST_FAIL"),
            "NON_CAUSAL_TEST_FAIL",
            &reason,
            &format!("FAIL {reason}"),
            ledger_entries,
        ));
    }

    let build_only = p1_build_err.is_some()
        && ((p1_failed_count == 0 && p1_failed_tests.is_empty())
            || all_loader_or_import_errors(p1_failed_tests));
    let no_failing_test = p1_failed_count == 0 && p1_failed_tests.is_empty();
    if build_only || no_failing_test {
        let detail = match p1_build_err {
            Some(why) => format!(
                "the base could not be built on {short_base} ({why}); red before the fix requires a failing test"
            ),
            None => format!(
                "the base could not be built on {short_base} (no failing test was recognised); red before the fix requires a failing test"
            ),
        };
        let ledger_entries = vec![
            LedgerEntry::new(
                format!("{cmd_label} [pre_fix_base]"),
                LedgerStatus::Fail,
                &detail,
            ),
            LedgerEntry::new(
                format!("{cmd_label} [post_fix]"),
                LedgerStatus::NotRun,
                "skipped because the base could not be built",
            ),
        ];
        return Ok(early_fail(
            req,
            &base_commit,
            &started,
            &phase1,
            "failed",
            Some("BASE_BUILD_FAILED"),
            "BASE_BUILD_FAILED",
            &detail,
            &format!("FAIL verify_fix: {detail}"),
            ledger_entries,
        ));
    }

    let phase2_req = VerifyRequest {
        edits: phase2_edits,
        git_ref: None,
        full_output: req.full_output,
        strict_skips: req.strict_skips,
        cancel: req.cancel.clone(),
        host_oracle: req.host_oracle.clone(),
        spec_lock_verify: req.spec_lock_verify,
        spec_lock_manifest: req.spec_lock_manifest.clone(),
        ..VerifyRequest::new(req.root.clone(), req.test_cmd.clone(), req.timeout)
    };
    let phase2 = harness::verify(&phase2_req);
    let p2_ok = flag(&phase2, "success");
    let p2_cancelled = flag(&phase2, "cancelled");
    let p2_timed_out = flag(&phase2, "timed_out");
    let p2_host_failed = flag(&phase2, "host_oracle_failed");
    let p2_spec_failed =
        canon::get(&phase2, "spec_lock_verified").and_then(canon::as_bool) == Some(false);
    let p2_state = if p2_ok {
        "POST_FIX_GREEN"
    } else if p2_host_failed {
        "HOST_ORACLE_FAILED"
    } else if p2_spec_failed {
        "SPEC_LOCK_FAILED"
    } else {
        "POST_FIX_RED"
    };
    let vf_status = if p2_ok { "CAUSAL_VERIFIED" } else { p2_state };
    let elapsed_s = canon::py_round(started.elapsed().as_secs_f64(), 1);

    let failed_n = if p1_failed_count > 0 {
        p1_failed_count
    } else {
        p1_failed_tests.len() as i64
    };
    let p1_ev = format!("PRE_FIX_RED confirmed on clean base {short_base} ({failed_n} failed)");
    let p2_status = if p2_ok {
        LedgerStatus::Pass
    } else if ledger_has_status(&phase2, "NOT_INSTALLED") {
        LedgerStatus::NotInstalled
    } else if ledger_has_status(&phase2, "UNSUPPORTED_ENV") {
        LedgerStatus::UnsupportedEnv
    } else if p2_cancelled {
        LedgerStatus::NotRun
    } else {
        LedgerStatus::Fail
    };
    let p2_ev = first_cmd_evidence(&phase2).unwrap_or_else(|| {
        if p2_ok {
            format!("POST_FIX_GREEN in {elapsed_s}s")
        } else {
            "POST_FIX_RED".into()
        }
    });
    let ledger_entries = vec![
        LedgerEntry::new(
            format!("{cmd_label} [pre_fix_base]"),
            LedgerStatus::Pass,
            p1_ev,
        ),
        LedgerEntry::new(format!("{cmd_label} [post_fix]"), p2_status, p2_ev),
    ];

    let mut ledger_rows = match ledger::to_value(&ledger_entries) {
        Value::Array(rows) => rows,
        _ => Vec::new(),
    };
    if let Some(Value::Array(p2_rows)) = canon::get(&phase2, "tool_ledger") {
        for row in p2_rows {
            if matches!(
                canon::get(row, "command").and_then(canon::as_str),
                Some("host_oracle" | "sigillum_spec_lock")
            ) {
                ledger_rows.push(row.clone());
            }
        }
    }

    let mut out = canon::obj(vec![
        ("success", Value::Bool(p2_ok)),
        ("score", Value::Float(if p2_ok { 1.0 } else { 0.0 })),
        (
            "status",
            Value::string(if p2_ok {
                "completed"
            } else if p2_cancelled {
                "cancelled"
            } else {
                "failed"
            }),
        ),
        ("verify_fix", Value::Bool(true)),
        ("verify_fix_status", Value::string(vf_status)),
        ("base_ref", Value::string(req.base_ref.clone())),
        ("base_commit", Value::string(base_commit)),
        ("source", Value::string("verify_fix")),
        ("elapsed_s", Value::Float(elapsed_s)),
        ("timeout_s", Value::Int(req.timeout.as_secs() as i64)),
        (
            "output",
            canon::get(&phase2, "output")
                .cloned()
                .unwrap_or(Value::string("")),
        ),
        (
            "trace",
            canon::get(&phase2, "trace")
                .cloned()
                .unwrap_or(Value::string("")),
        ),
        (
            "truncated",
            canon::get(&phase2, "truncated")
                .cloned()
                .unwrap_or(Value::Bool(false)),
        ),
        (
            "copy",
            canon::get(&phase2, "copy")
                .cloned()
                .unwrap_or(Value::Object(vec![])),
        ),
        (
            "left_behind",
            canon::get(&phase2, "left_behind")
                .cloned()
                .unwrap_or(Value::Object(vec![])),
        ),
        ("pre_fix_phase", phase_summary("PRE_FIX_RED", &phase1)),
        ("post_fix_phase", phase_summary(p2_state, &phase2)),
        ("tool_ledger", Value::Array(ledger_rows)),
    ]);
    for key in [
        "test_counts",
        "test_counts_note",
        "skipped",
        "skipped_tests",
        "skipped_more",
        "failed_tests",
        "failed_tests_more",
        "test_count_error",
        "worktree_warning",
        "receipt_kind",
        "host_checks",
        "guest_summary_trusted_alone",
        "host_oracle_failed",
        "host_oracle_reasons",
        "spec_lock_verified",
        "spec_lock",
    ] {
        if let Some(val) = canon::get(&phase2, key) {
            canon::insert(&mut out, key, val.clone());
        }
    }
    if p2_timed_out {
        canon::insert(&mut out, "timed_out", Value::Bool(true));
    }
    if p2_cancelled {
        canon::insert(&mut out, "cancelled", Value::Bool(true));
    }
    let summary = if p2_ok {
        format!("PASS verify_fix `{cmd_label}`: PRE_FIX_RED on {short_base} -> POST_FIX_GREEN ({elapsed_s} s)")
    } else {
        format!("FAIL verify_fix `{cmd_label}`: PRE_FIX_RED on {short_base} -> POST_FIX_RED ({elapsed_s} s)")
    };
    canon::insert(&mut out, "summary", Value::string(summary));
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn early_fail(
    req: &VerifyFixRequest,
    base_commit: &str,
    started: &Instant,
    phase1: &Value,
    status: &str,
    code: Option<&str>,
    vf_status: &str,
    trace: &str,
    summary: &str,
    ledger_entries: Vec<LedgerEntry>,
) -> Value {
    let p1_label = if vf_status == "NON_CAUSAL_TEST_FAIL" {
        "PRE_FIX_GREEN_UNEXPECTED"
    } else {
        vf_status
    };
    let mut out = canon::obj(vec![
        ("success", Value::Bool(false)),
        ("score", Value::Float(0.0)),
        ("status", Value::string(status)),
        ("verify_fix", Value::Bool(true)),
        ("verify_fix_status", Value::string(vf_status)),
        ("base_ref", Value::string(req.base_ref.clone())),
        ("base_commit", Value::string(base_commit)),
        ("source", Value::string("verify_fix")),
        (
            "elapsed_s",
            Value::Float(canon::py_round(started.elapsed().as_secs_f64(), 1)),
        ),
        ("trace", Value::string(trace)),
        ("summary", Value::string(summary)),
        (
            "copy",
            canon::get(phase1, "copy")
                .cloned()
                .unwrap_or(Value::Object(vec![])),
        ),
        (
            "left_behind",
            canon::get(phase1, "left_behind")
                .cloned()
                .unwrap_or(Value::Object(vec![])),
        ),
        ("pre_fix_phase", phase_summary(p1_label, phase1)),
        (
            "post_fix_phase",
            canon::obj(vec![("status", Value::string("NOT_RUN"))]),
        ),
        ("tool_ledger", ledger::to_value(&ledger_entries)),
    ]);
    if let Some(c) = code {
        canon::insert(&mut out, "code", Value::string(c));
    }
    out
}
