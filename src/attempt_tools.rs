//! Handlers for `record_attempt` and `rollback_step`.
//!
//! Coordinates pre-attempt snapshots (`crate::snapshot`), failure recording
//! (`crate::attempt_fail`), and stagnation enforcement (`crate::capsule`).

use crate::attempt_fail::{hash_map_val, record_fail_attempt, str_array};
use crate::canon;
use crate::capsule::{bad_capsule, missing_stagnation_checks, parse_attempt_gen, FailureCapsule};
use crate::contract::Failure;
use crate::json::Value;
use crate::snapshot::{self, RollbackOutcome};
use crate::store::Store;
use std::path::Path;

/// Handler for the `record_attempt` MCP/CLI tool.
pub fn tool_record_attempt(args: &Value, root: &Path, store: &mut Store) -> Result<Value, Failure> {
    let plan_id = req_i64(args, "plan_id")?;
    let step_id = req_i64(args, "step_id")?;
    ensure_plan_step(store, plan_id, step_id)?;

    let has_capsule_input = has_capsule_args(args);
    let phase = canon::get(args, "phase")
        .and_then(canon::as_str)
        .unwrap_or(if has_capsule_input { "fail" } else { "start" });
    if !matches!(phase, "start" | "pass" | "fail") {
        return Err(Failure::new(
            "bad_argument",
            format!("phase {phase:?} must be start, pass, or fail"),
            "Pass phase as start, pass, or fail",
        ));
    }

    let declared = resolve_declared_files(args, store, plan_id, step_id)?;
    let prior = store.step_attempts(plan_id, step_id);

    if phase == "start" {
        return start_attempt(args, root, store, plan_id, step_id, &declared, &prior);
    }
    if phase == "pass" {
        let attempt = canon::get(args, "attempt")
            .and_then(canon::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| latest_attempt_label(&prior).unwrap_or_else(|| "gen-1".into()));
        close_open_snapshots(store, plan_id, step_id, "passed");
        store.set_step_field(plan_id, step_id, "stagnation_tripped", Value::Bool(false));
        let record = canon::obj(vec![
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            ("attempt", Value::string(attempt.clone())),
            ("phase", Value::string("pass")),
            ("status", Value::string("passed")),
            ("declared_files", str_array(&declared)),
        ]);
        let attempt_id = store.add_attempt(record);
        return Ok(canon::obj(vec![
            ("attempt_id", Value::Int(attempt_id)),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            ("attempt", Value::string(attempt)),
            ("phase", Value::string("pass")),
            ("status", Value::string("passed")),
        ]));
    }
    record_fail_attempt(args, root, store, plan_id, step_id, &declared, &prior)
}

fn start_attempt(
    args: &Value,
    root: &Path,
    store: &mut Store,
    plan_id: i64,
    step_id: i64,
    declared: &[String],
    prior: &[Value],
) -> Result<Value, Failure> {
    if let Some(step) = store.get_step(plan_id, step_id) {
        if canon::get(&step, "stagnation_tripped").and_then(canon::as_bool) == Some(true) {
            let missing = missing_stagnation_checks(args);
            if !missing.is_empty() {
                let role = canon::get(&step, "recommended_next_role")
                    .and_then(canon::as_str)
                    .unwrap_or("debugger");
                return Err(Failure::new(
                    "stagnation_halted",
                    format!(
                        "step {step_id} is halted after repeated failures ({}); next attempt not started",
                        missing.join("; ")
                    ),
                    format!(
                        "Escalate to {role}, or start the next attempt with state_advanced: true, hypothesis_falsified: true, and structurally_different: true once a different approach is ready"
                    ),
                ));
            }
            store.set_step_field(plan_id, step_id, "stagnation_tripped", Value::Bool(false));
        }
    }
    let prior_starts = prior
        .iter()
        .filter(|r| {
            canon::get(r, "phase").and_then(canon::as_str) == Some("start")
                || canon::get(r, "status").and_then(canon::as_str) == Some("running")
        })
        .count();
    let attempt = canon::get(args, "attempt")
        .and_then(canon::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("gen-{}", prior_starts + 1));
    parse_attempt_gen(&attempt).map_err(bad_capsule)?;

    close_open_snapshots(store, plan_id, step_id, "replaced");
    let tag = format!("p{plan_id}-s{step_id}-n{}", prior.len() + 1);
    let snap = snapshot::take_start_snapshot(root, store.dir(), &tag, declared)?;
    let summary = snapshot::summary_text(&snap);
    let record = canon::obj(vec![
        ("plan_id", Value::Int(plan_id)),
        ("step_id", Value::Int(step_id)),
        ("attempt", Value::string(attempt.clone())),
        ("phase", Value::string("start")),
        ("status", Value::string("running")),
        ("snapshot_state", Value::string("open")),
        ("snapshot_in_git", Value::Bool(snap.in_git)),
        (
            "snapshot_entries",
            snapshot::entries_to_value(&snap.entries),
        ),
        ("declared_files", str_array(&snap.declared_files)),
        ("pre_tracked", str_array(&snap.tracked_in_head)),
        (
            "pre_existing_untracked",
            str_array(&snap.existing_untracked),
        ),
        ("pre_hashes", hash_map_val(&snap.hashes)),
    ]);
    let attempt_id = store.add_attempt(record);
    Ok(canon::obj(vec![
        ("attempt_id", Value::Int(attempt_id)),
        ("plan_id", Value::Int(plan_id)),
        ("step_id", Value::Int(step_id)),
        ("attempt", Value::string(attempt)),
        ("phase", Value::string("start")),
        ("status", Value::string("running")),
        ("snapshot", Value::string(summary)),
        ("declared_files", str_array(&snap.declared_files)),
        ("pre_tracked", str_array(&snap.tracked_in_head)),
        (
            "pre_existing_untracked",
            str_array(&snap.existing_untracked),
        ),
    ]))
}

/// Handler for the `rollback_step` MCP/CLI tool.
pub fn tool_rollback_step(args: &Value, root: &Path, store: &mut Store) -> Result<Value, Failure> {
    let plan_id = req_i64(args, "plan_id")?;
    let step_id = req_i64(args, "step_id")?;
    ensure_plan_step(store, plan_id, step_id)?;

    let dry_run = canon::get(args, "dry_run")
        .and_then(canon::as_bool)
        .unwrap_or(false);
    let has_capsule = has_capsule_args(args);
    let prior = store.step_attempts(plan_id, step_id);

    let open_snap = require_open_snapshot(&prior, step_id, has_capsule)?;
    if has_capsule {
        let _ = FailureCapsule::from_args(args)?;
    }

    let explicit_files: Vec<String> = canon::get(args, "files")
        .and_then(canon::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(canon::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let requested = if explicit_files.is_empty() {
        None
    } else {
        Some(explicit_files.as_slice())
    };
    let snap_attempt = canon::get(&open_snap, "attempt")
        .and_then(canon::as_str)
        .unwrap_or("gen-1")
        .to_string();

    let recorded = if has_capsule && !dry_run {
        let mut fail_args = args.clone();
        canon::insert(&mut fail_args, "phase", Value::string("fail"));
        let declared = resolve_declared_files(&fail_args, store, plan_id, step_id)?;
        Some(record_fail_attempt(
            &fail_args, root, store, plan_id, step_id, &declared, &prior,
        )?)
    } else {
        None
    };

    let protect_user_hunks = canon::get(args, "protect_user_hunks")
        .and_then(canon::as_bool)
        .unwrap_or(false);
    let mut expected_worker_hashes = std::collections::BTreeMap::new();
    if let Some(Value::Object(pairs)) = canon::get(args, "expected_worker_hashes") {
        for (k, v) in pairs {
            if let Some(h) = canon::as_str(v) {
                expected_worker_hashes.insert(crate::walk::norm_slash(k), h.to_string());
            }
        }
    }
    let rb_opts = snapshot::RollbackOptions {
        protect_user_hunks,
        expected_worker_hashes,
    };

    let outcome: RollbackOutcome = snapshot::apply_rollback_with_options(
        root,
        store.dir(),
        &open_snap,
        requested,
        dry_run,
        &rb_opts,
    )?;
    if !dry_run {
        close_open_snapshots(store, plan_id, step_id, "rolled_back");
        store.add_note(
            plan_id,
            &format!(
                "rollback_step step {step_id}: restored {} file(s), removed {} created, left {} alone",
                outcome.restored.len(),
                outcome.removed_created.len(),
                outcome.left_alone.len()
            ),
            canon::get(args, "agent_id").and_then(canon::as_str),
            Some(step_id),
        );
    }

    let left_alone = Value::Array(
        outcome
            .left_alone
            .iter()
            .map(|(p, why)| {
                canon::obj(vec![
                    ("path", Value::string(p.clone())),
                    ("why", Value::string(why.clone())),
                ])
            })
            .collect(),
    );
    let user_hunk_conflicts = Value::Array(
        outcome
            .user_hunk_conflicts
            .iter()
            .map(|(p, why)| {
                canon::obj(vec![
                    ("path", Value::string(p.clone())),
                    ("why", Value::string(why.clone())),
                ])
            })
            .collect(),
    );
    let mut reply = canon::obj(vec![
        ("rolled_back", Value::Bool(!dry_run)),
        ("dry_run", Value::Bool(dry_run)),
        ("plan_id", Value::Int(plan_id)),
        ("step_id", Value::Int(step_id)),
        ("attempt", Value::string(snap_attempt)),
        ("declared_files", str_array(&outcome.declared_files)),
        ("restored", str_array(&outcome.restored)),
        ("restored_tracked", str_array(&outcome.restored_tracked)),
        ("removed_created", str_array(&outcome.removed_created)),
        ("unchanged", str_array(&outcome.unchanged)),
        (
            "preserved_pre_existing",
            str_array(&outcome.preserved_pre_existing),
        ),
        ("index_restored", str_array(&outcome.index_restored)),
        ("left_alone", left_alone),
        (
            "user_hunks_preserved",
            str_array(&outcome.user_hunks_preserved),
        ),
        ("user_hunk_conflicts", user_hunk_conflicts),
    ]);
    if let Some(rec) = recorded {
        for key in [
            "attempt_id",
            "attempt",
            "capsule",
            "capsule_yaml",
            "capsule_lines",
            "stagnation_evaluated",
            "stagnation_tripped",
            "action",
            "recommended_next_role",
            "stagnation_reasons",
        ] {
            if let Some(val) = canon::get(&rec, key) {
                canon::insert(&mut reply, key, val.clone());
            }
        }
    }
    Ok(reply)
}

fn require_open_snapshot(
    prior: &[Value],
    step_id: i64,
    has_capsule: bool,
) -> Result<Value, Failure> {
    let hint = "Call record_attempt with plan_id, step_id, phase: \"start\", and files before editing so rollback_step knows each file's pre-attempt bytes";
    let cap_note = if has_capsule {
        " and the failure capsule was not recorded"
    } else {
        ""
    };
    let latest = prior
        .iter()
        .rev()
        .find(|r| canon::get(r, "snapshot_state").is_some());
    let Some(row) = latest else {
        return Err(Failure::new(
            "no_start_snapshot",
            format!("no start snapshot exists for step {step_id}: nothing was changed{cap_note}"),
            hint,
        ));
    };
    match canon::get(row, "snapshot_state").and_then(canon::as_str) {
        Some("open") => Ok(row.clone()),
        Some("rolled_back") => Err(Failure::new(
            "no_start_snapshot",
            format!(
                "the start snapshot for step {step_id} was already used by a rollback: nothing was changed{cap_note}"
            ),
            hint,
        )),
        Some("passed") => Err(Failure::new(
            "no_start_snapshot",
            format!(
                "the start snapshot for step {step_id} was closed because the attempt passed: nothing was changed{cap_note}"
            ),
            hint,
        )),
        _ => Err(Failure::new(
            "no_start_snapshot",
            format!("no open start snapshot exists for step {step_id}: nothing was changed{cap_note}"),
            hint,
        )),
    }
}

fn close_open_snapshots(store: &mut Store, plan_id: i64, step_id: i64, reason: &str) {
    let store_dir = store.dir().to_path_buf();
    for mut row in store.step_attempts(plan_id, step_id) {
        if canon::get(&row, "snapshot_state").and_then(canon::as_str) == Some("open") {
            snapshot::delete_saved_copies(&store_dir, &row);
            if let Some(id) = canon::get(&row, "id").and_then(canon::as_i64) {
                canon::insert(&mut row, "snapshot_state", Value::string(reason));
                store.update_attempt(id, row);
            }
        }
    }
}

fn has_capsule_args(args: &Value) -> bool {
    canon::get(args, "capsule").is_some()
        || canon::get(args, "failure_class").is_some()
        || canon::get(args, "failing_command").is_some()
}

fn ensure_plan_step(store: &Store, plan_id: i64, step_id: i64) -> Result<(), Failure> {
    if store.get_plan(plan_id).is_none() {
        return Err(Failure::new(
            "plan_not_found",
            format!("plan {plan_id} was not found"),
            "Call list_plans for valid plan ids",
        ));
    }
    if !store.has_step(plan_id, step_id) {
        return Err(Failure::new(
            "step_not_found",
            format!("step {step_id} is not a step of plan {plan_id}"),
            "step_id is the step `id` from get_plan or resume, not step_index",
        ));
    }
    Ok(())
}

fn resolve_declared_files(
    args: &Value,
    store: &Store,
    plan_id: i64,
    step_id: i64,
) -> Result<Vec<String>, Failure> {
    let step_files = store.step_declared_files(plan_id, step_id);
    let explicit: Vec<String> = canon::get(args, "files")
        .and_then(canon::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(canon::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    if !explicit.is_empty() {
        return snapshot::normalize_scope(&explicit);
    }
    if let Some(last) = store.step_attempts(plan_id, step_id).last() {
        let prev: Vec<String> = canon::get(last, "declared_files")
            .and_then(canon::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(canon::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        if !prev.is_empty() {
            return snapshot::normalize_scope(&prev);
        }
    }
    if !step_files.is_empty() {
        return snapshot::normalize_scope(&step_files);
    }
    Err(Failure::new(
        "empty_scope",
        format!("step {step_id} has no declared files to snapshot or roll back"),
        "Pass files as an array of project-relative paths inside the step scope",
    ))
}

fn latest_attempt_label(prior: &[Value]) -> Option<String> {
    prior
        .last()
        .and_then(|r| canon::get(r, "attempt"))
        .and_then(canon::as_str)
        .map(String::from)
}

fn req_i64(args: &Value, key: &str) -> Result<i64, Failure> {
    canon::get(args, key)
        .and_then(canon::as_i64)
        .ok_or_else(|| {
            Failure::new(
                "missing_argument",
                format!("{key} is required"),
                format!("Pass {key} as an integer; tools/list has the full inputSchema"),
            )
        })
}
