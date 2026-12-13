//! Cross-wave `SEAM_DEFECT_SIGNAL` and frozen seam contract refs (`IDEA-07`, Contract 8).
//!
//! First principles:
//! - Wave `K` builders build against frozen seam contracts committed by Wave `K-1`.
//! - When downstream code proves an upstream seam contract clause is empirically
//!   incompatible, it emits a structured `SEAM_DEFECT_SIGNAL`.
//! - Trammel re-opens the affected upstream plan step(s) at most ONCE per
//!   `seam_id` (`reopen_count <= 1`). A second defect on the same `seam_id`
//!   (`reopen_count >= 2`) MUST NOT reopen upstream again; it transitions to
//!   `HALT_ESCALATE` requiring human architect intervention.

use crate::canon;
use crate::capsule::validate_rel_path;
use crate::contract::Failure;
use crate::json::Value;
use crate::store::Store;

pub const SIGNAL_KIND: &str = "SEAM_DEFECT_SIGNAL";
pub const MAX_SEAM_REOPENS: i64 = 1;

/// Validate an optional `seam_contracts` array supplied to `start_plan`.
/// Each contract needs a non-empty `seam_id` and `contract_ref` (e.g. a
/// Relatum `<id>#<slug>@<stamp>` anchor or repo path), with optional `wave`,
/// `files`, `step_ids`, `clauses`, and `frozen` (defaults to `true`).
pub fn parse_seam_contracts(args: &Value) -> Result<Vec<Value>, Failure> {
    let Some(raw) = canon::get(args, "seam_contracts") else {
        return Ok(Vec::new());
    };
    if matches!(raw, Value::Null) {
        return Ok(Vec::new());
    }
    let items = canon::as_array(raw).ok_or_else(|| {
        Failure::new(
            "bad_argument",
            "seam_contracts must be an array of objects",
            "Pass seam_contracts as [{seam_id, contract_ref, wave, files}]",
        )
    })?;
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let seam_id = canon::get(item, "seam_id")
            .and_then(canon::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                Failure::new(
                    "bad_argument",
                    format!("seam_contracts[{idx}].seam_id must be a non-empty string"),
                    "Each seam contract requires seam_id and contract_ref",
                )
            })?;
        let contract_ref = canon::get(item, "contract_ref")
            .and_then(canon::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                Failure::new(
                    "bad_argument",
                    format!("seam_contracts[{idx}].contract_ref must be a non-empty string"),
                    "Each seam contract requires seam_id and contract_ref",
                )
            })?;
        let frozen = canon::get(item, "frozen")
            .and_then(canon::as_bool)
            .unwrap_or(true);
        let mut fields = vec![
            ("seam_id", Value::string(seam_id)),
            ("contract_ref", Value::string(contract_ref)),
            ("frozen", Value::Bool(frozen)),
        ];
        if let Some(wave) = canon::get(item, "wave")
            .and_then(canon::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            fields.push(("wave", Value::string(wave)));
        }
        if let Some(files) = canon::get(item, "files").and_then(canon::as_array) {
            let mut clean = Vec::new();
            for f in files {
                let raw_path = canon::as_str(f).ok_or_else(|| {
                    Failure::new(
                        "bad_argument",
                        format!("seam_contracts[{idx}].files entries must be strings"),
                        "Pass relative paths",
                    )
                })?;
                let norm = validate_rel_path(raw_path)
                    .map_err(|m| Failure::new("bad_path", m, "Use relative project paths"))?;
                clean.push(Value::string(norm));
            }
            fields.push(("files", Value::Array(clean)));
        }
        if let Some(ids) = canon::get(item, "step_ids").and_then(canon::as_array) {
            let parsed: Vec<Value> = ids
                .iter()
                .filter_map(canon::as_i64)
                .map(Value::Int)
                .collect();
            fields.push(("step_ids", Value::Array(parsed)));
        }
        if let Some(clauses) = canon::get(item, "clauses").and_then(canon::as_array) {
            let parsed: Vec<Value> = clauses
                .iter()
                .filter_map(canon::as_str)
                .map(Value::string)
                .collect();
            if !parsed.is_empty() {
                fields.push(("clauses", Value::Array(parsed)));
            }
        }
        out.push(canon::obj(fields));
    }
    Ok(out)
}

/// Handler for the `emit_seam_defect` MCP/CLI tool (Contract 8).
pub fn tool_emit_seam_defect(args: &Value, store: &mut Store) -> Result<Value, Failure> {
    let plan_id = req_i64(args, "plan_id")?;
    let seam_id = req_nonempty_str(args, "seam_id")?;
    let reporter_agent = req_nonempty_str(args, "reporter_agent")?;
    let reporter_wave = req_nonempty_str(args, "reporter_wave")?;
    let conflicting_clause = req_nonempty_str(args, "conflicting_clause")?;
    let empirical_evidence = req_nonempty_str(args, "empirical_evidence")?;
    let proposed_contract_delta = req_nonempty_str(args, "proposed_contract_delta")?;
    let affected_paths = req_rel_paths(args, "affected_paths")?;

    if store.get_plan(plan_id).is_none() {
        return Err(Failure::new(
            "plan_not_found",
            format!("plan {plan_id} was not found"),
            "Call list_plans for valid plan ids",
        ));
    }

    let explicit_upstream: Option<Vec<i64>> = canon::get(args, "upstream_step_ids")
        .and_then(canon::as_array)
        .map(|arr| arr.iter().filter_map(canon::as_i64).collect::<Vec<_>>())
        .filter(|v| !v.is_empty());

    let prior = store.seam_defects_for(plan_id, &seam_id);
    let reopen_count = (prior.len() as i64) + 1;
    let allowed_reopen = reopen_count <= MAX_SEAM_REOPENS;

    let reopened_steps = if allowed_reopen {
        store.reopen_steps_for_seam(
            plan_id,
            &seam_id,
            explicit_upstream.as_deref(),
            &affected_paths,
            reopen_count,
        )
    } else {
        Vec::new()
    };

    let action = if allowed_reopen {
        "REOPEN_UPSTREAM"
    } else {
        "HALT_ESCALATE"
    };
    let halt_escalate = !allowed_reopen;

    let mut payload = canon::obj(vec![
        ("signal", Value::string(SIGNAL_KIND)),
        ("plan_id", Value::Int(plan_id)),
        ("seam_id", Value::string(seam_id.clone())),
        ("reporter_agent", Value::string(reporter_agent.clone())),
        ("reporter_wave", Value::string(reporter_wave.clone())),
        (
            "conflicting_clause",
            Value::string(conflicting_clause.clone()),
        ),
        (
            "empirical_evidence",
            Value::string(empirical_evidence.clone()),
        ),
        (
            "proposed_contract_delta",
            Value::string(proposed_contract_delta.clone()),
        ),
        (
            "affected_paths",
            Value::Array(affected_paths.iter().cloned().map(Value::String).collect()),
        ),
        ("reopen_count", Value::Int(reopen_count)),
        (
            "reopened",
            Value::Bool(allowed_reopen && !reopened_steps.is_empty()),
        ),
        (
            "reopened_steps",
            Value::Array(reopened_steps.iter().copied().map(Value::Int).collect()),
        ),
        ("action", Value::string(action)),
        ("halt_escalate", Value::Bool(halt_escalate)),
    ]);

    if halt_escalate {
        canon::insert(
            &mut payload,
            "recommended_next_role",
            Value::string("human"),
        );
        canon::insert(
            &mut payload,
            "reason",
            Value::string(format!(
                "seam_id {seam_id:?} exceeded hard reopen cap (reopen_count {reopen_count} > {MAX_SEAM_REOPENS}); upstream steps NOT reopened; human architect intervention required"
            )),
        );
    }

    let defect_id = store.add_seam_defect(payload.clone());
    canon::insert(&mut payload, "defect_id", Value::Int(defect_id));

    let note_text = if halt_escalate {
        format!(
            "HALT_ESCALATE SEAM_DEFECT_SIGNAL #{defect_id} on {seam_id} (reopen_count={reopen_count} > {MAX_SEAM_REOPENS}) from {reporter_agent} ({reporter_wave}): {conflicting_clause}"
        )
    } else {
        format!(
            "SEAM_DEFECT_SIGNAL #{defect_id} on {seam_id} (reopen_count={reopen_count}) from {reporter_agent} ({reporter_wave}) reopened steps {reopened_steps:?}: {conflicting_clause}"
        )
    };
    store.add_note(
        plan_id,
        &note_text,
        Some(&reporter_agent),
        reopened_steps.first().copied(),
    );

    Ok(payload)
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

fn req_nonempty_str(args: &Value, key: &str) -> Result<String, Failure> {
    let Some(val) = canon::get(args, key) else {
        return Err(Failure::new(
            "missing_argument",
            format!("{key} is required"),
            format!("Pass {key} as a string; tools/list has the full inputSchema"),
        ));
    };
    let s = canon::as_str(val)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            Failure::new(
                "bad_argument",
                format!("{key} must be a non-empty string"),
                format!("Pass {key} as a non-empty string"),
            )
        })?;
    Ok(s.to_string())
}

fn req_rel_paths(args: &Value, key: &str) -> Result<Vec<String>, Failure> {
    let Some(val) = canon::get(args, key) else {
        return Err(Failure::new(
            "missing_argument",
            format!("{key} is required"),
            format!("Pass {key} as a non-empty array of relative paths"),
        ));
    };
    let items = canon::as_array(val).ok_or_else(|| {
        Failure::new(
            "bad_argument",
            format!("{key} must be a non-empty array of relative path strings"),
            format!("Pass {key} as [\"path/to/file\"]"),
        )
    })?;
    if items.is_empty() {
        return Err(Failure::new(
            "bad_argument",
            format!("{key} must contain at least one path"),
            format!("Pass at least one affected path in {key}"),
        ));
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let raw = canon::as_str(item).ok_or_else(|| {
            Failure::new(
                "bad_argument",
                format!("{key} entries must be strings"),
                format!("Pass string paths in {key}"),
            )
        })?;
        let norm = validate_rel_path(raw)
            .map_err(|m| Failure::new("bad_path", m, "Use relative project paths"))?;
        if !out.contains(&norm) {
            out.push(norm);
        }
    }
    Ok(out)
}
