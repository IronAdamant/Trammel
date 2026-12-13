//! Two-phase causal fix verification (`verify_fix`, `IDEA-09`, `PA-06` `#45`).
//!
//! First principles: a regression test only proves a fix caused the green build
//! if the exact same test fails on the unfixed base commit (`PRE_FIX_RED`) and
//! passes on the patched tree (`POST_FIX_GREEN`). A test that is already green
//! on clean `base_ref` is tautological and fails closed as `NON_CAUSAL_TEST_FAIL`.

use crate::canon;
use crate::harness::{self, Refusal, VerifyRequest};
use crate::json::Value;
use crate::ledger::{self, LedgerEntry, LedgerStatus};
use std::path::{Path, PathBuf};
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
    pub cancel: Option<Arc<AtomicBool>>,
}

/// Run Phase 1 (`PRE_FIX_RED` on clean `base_ref` + regression test) then
/// Phase 2 (`POST_FIX_GREEN` on patched tree), returning one causal verdict
/// with a Contract 1 `tool_ledger`.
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
        cancel: req.cancel.clone(),
        ..VerifyRequest::new(req.root.clone(), req.test_cmd.clone(), req.timeout)
    };
    let phase1 = harness::verify(&phase1_req);
    let cmd_label = req.test_cmd.join(" ");
    let short_base = base_commit[..base_commit.len().min(12)].to_string();

    let p1_ok = canon::get(&phase1, "success").and_then(canon::as_bool) == Some(true);
    let p1_timed_out = canon::get(&phase1, "timed_out").and_then(canon::as_bool) == Some(true);
    let p1_cancelled = canon::get(&phase1, "cancelled").and_then(canon::as_bool) == Some(true);
    let p1_preflight_bad = canon::get(&phase1, "preflight")
        .and_then(|p| canon::get(p, "ok"))
        .and_then(canon::as_bool)
        == Some(false);
    let p1_not_installed = ledger_has_status(&phase1, "NOT_INSTALLED");
    let p1_unsupported = ledger_has_status(&phase1, "UNSUPPORTED_ENV");
    let p1_zero_executed = canon::get(&phase1, "test_counts")
        .and_then(|c| canon::get(c, "executed"))
        .and_then(canon::as_i64)
        == Some(0);

    // Reject tautological green-on-base or zero-test base runs fail-closed.
    if p1_ok || p1_zero_executed {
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
        return Ok(canon::obj(vec![
            ("success", Value::Bool(false)),
            ("score", Value::Float(0.0)),
            ("status", Value::string("failed")),
            ("code", Value::string("NON_CAUSAL_TEST_FAIL")),
            ("verify_fix", Value::Bool(true)),
            ("verify_fix_status", Value::string("NON_CAUSAL_TEST_FAIL")),
            ("base_ref", Value::string(req.base_ref.clone())),
            ("base_commit", Value::string(base_commit)),
            ("source", Value::string("verify_fix")),
            (
                "elapsed_s",
                Value::Float(canon::py_round(started.elapsed().as_secs_f64(), 1)),
            ),
            ("trace", Value::string(reason.clone())),
            ("summary", Value::string(format!("FAIL {reason}"))),
            (
                "copy",
                canon::get(&phase1, "copy")
                    .cloned()
                    .unwrap_or(Value::Object(vec![])),
            ),
            (
                "left_behind",
                canon::get(&phase1, "left_behind")
                    .cloned()
                    .unwrap_or(Value::Object(vec![])),
            ),
            (
                "pre_fix_phase",
                phase_summary("PRE_FIX_GREEN_UNEXPECTED", &phase1),
            ),
            (
                "post_fix_phase",
                canon::obj(vec![("status", Value::string("NOT_RUN"))]),
            ),
            ("tool_ledger", ledger::to_value(&ledger_entries)),
        ]));
    }

    // Cannot claim PRE_FIX_RED if the runner itself failed to start, timed out, or failed syntax preflight.
    if p1_not_installed || p1_unsupported || p1_timed_out || p1_cancelled || p1_preflight_bad {
        let status = if p1_not_installed {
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
            LedgerEntry::new(format!("{cmd_label} [pre_fix_base]"), status, detail),
            LedgerEntry::new(
                format!("{cmd_label} [post_fix]"),
                LedgerStatus::NotRun,
                "skipped because pre-fix base run did not execute cleanly",
            ),
        ];
        return Ok(canon::obj(vec![
            ("success", Value::Bool(false)),
            ("score", Value::Float(0.0)),
            (
                "status",
                Value::string(if p1_cancelled { "cancelled" } else { "failed" }),
            ),
            ("verify_fix", Value::Bool(true)),
            ("verify_fix_status", Value::string("PRE_FIX_INVALID")),
            ("base_ref", Value::string(req.base_ref.clone())),
            ("base_commit", Value::string(base_commit)),
            ("source", Value::string("verify_fix")),
            (
                "elapsed_s",
                Value::Float(canon::py_round(started.elapsed().as_secs_f64(), 1)),
            ),
            ("trace", Value::string(detail)),
            (
                "summary",
                Value::string(format!(
                    "FAIL verify_fix pre-fix phase invalid on {short_base}: {detail}"
                )),
            ),
            (
                "copy",
                canon::get(&phase1, "copy")
                    .cloned()
                    .unwrap_or(Value::Object(vec![])),
            ),
            (
                "left_behind",
                canon::get(&phase1, "left_behind")
                    .cloned()
                    .unwrap_or(Value::Object(vec![])),
            ),
            ("pre_fix_phase", phase_summary("PRE_FIX_INVALID", &phase1)),
            (
                "post_fix_phase",
                canon::obj(vec![("status", Value::string("NOT_RUN"))]),
            ),
            ("tool_ledger", ledger::to_value(&ledger_entries)),
        ]));
    }

    // Phase 1 proved PRE_FIX_RED; now verify Phase 2 (POST_FIX_GREEN) on the patched tree.
    let phase2_req = VerifyRequest {
        edits: phase2_edits,
        git_ref: None,
        full_output: req.full_output,
        cancel: req.cancel.clone(),
        ..VerifyRequest::new(req.root.clone(), req.test_cmd.clone(), req.timeout)
    };
    let phase2 = harness::verify(&phase2_req);
    let p2_ok = canon::get(&phase2, "success").and_then(canon::as_bool) == Some(true);
    let p2_cancelled = canon::get(&phase2, "cancelled").and_then(canon::as_bool) == Some(true);
    let p2_timed_out = canon::get(&phase2, "timed_out").and_then(canon::as_bool) == Some(true);
    let p2_state = if p2_ok {
        "POST_FIX_GREEN"
    } else {
        "POST_FIX_RED"
    };
    let vf_status = if p2_ok {
        "CAUSAL_VERIFIED"
    } else {
        "POST_FIX_RED"
    };
    let elapsed_s = canon::py_round(started.elapsed().as_secs_f64(), 1);

    let p1_ev = format!(
        "PRE_FIX_RED confirmed on clean base {short_base} ({})",
        canon::get(&phase1, "test_counts")
            .and_then(|c| canon::get(c, "failed"))
            .and_then(canon::as_i64)
            .map(|f| format!("{f} failed"))
            .unwrap_or_else(|| "exited non-zero".into())
    );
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
        ("tool_ledger", ledger::to_value(&ledger_entries)),
    ]);
    for key in [
        "test_counts",
        "failed_tests",
        "failed_tests_more",
        "denominator_failure",
        "worktree_warning",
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

fn build_phase1_edits(
    root: &Path,
    test_files: &[String],
    test_edits: &[(String, String)],
) -> Result<Vec<(String, String)>, Refusal> {
    let mut edits = Vec::new();
    for raw in test_files {
        let clean = crate::walk::norm_slash(raw);
        let escapes = Path::new(raw).is_absolute()
            || raw.replace('\\', "/").split('/').any(|p| p == "..")
            || clean.is_empty();
        if escapes {
            return Err(Refusal {
                code: "bad_test_file",
                message: format!("test_files entry {raw:?} must stay relative inside project_root"),
                hint: "Pass project-relative paths in test_files".into(),
            });
        }
        let text = std::fs::read_to_string(root.join(&clean)).map_err(|e| Refusal {
            code: "bad_test_file",
            message: format!("could not read test file {clean}: {e}"),
            hint: "Ensure every path in test_files exists in the working tree or pass test_edits"
                .into(),
        })?;
        edits.push((clean, text));
    }
    Ok(merge_edits(&edits, test_edits))
}

fn merge_edits(first: &[(String, String)], second: &[(String, String)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = first.to_vec();
    for (path, content) in second {
        let clean = crate::walk::norm_slash(path);
        if let Some(existing) = out
            .iter_mut()
            .find(|(p, _)| crate::walk::norm_slash(p) == clean)
        {
            existing.1 = content.clone();
        } else {
            out.push((path.clone(), content.clone()));
        }
    }
    out
}

fn phase_summary(status: &str, reply: &Value) -> Value {
    let mut out = canon::obj(vec![
        ("status", Value::string(status)),
        (
            "success",
            canon::get(reply, "success")
                .cloned()
                .unwrap_or(Value::Bool(false)),
        ),
    ]);
    for key in [
        "commit",
        "ref",
        "source",
        "elapsed_s",
        "test_counts",
        "failed_tests",
        "denominator_failure",
    ] {
        if let Some(val) = canon::get(reply, key) {
            canon::insert(&mut out, key, val.clone());
        }
    }
    out
}

fn ledger_has_status(reply: &Value, status: &str) -> bool {
    canon::get(reply, "tool_ledger")
        .and_then(canon::as_array)
        .map(|rows| {
            rows.iter()
                .any(|r| canon::get(r, "status").and_then(canon::as_str) == Some(status))
        })
        .unwrap_or(false)
}

fn first_cmd_evidence(reply: &Value) -> Option<String> {
    let rows = canon::get(reply, "tool_ledger").and_then(canon::as_array)?;
    rows.iter().rev().find_map(|r| {
        canon::get(r, "evidence")
            .and_then(canon::as_str)
            .map(String::from)
    })
}
