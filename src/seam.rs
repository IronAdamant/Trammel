//! Cross-wave `SEAM_DEFECT_SIGNAL` and frozen seam contract refs.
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

/// Validate an optional `seam_contracts` array (or top-level
/// `seam_handoff_path` / `seam_section_span` coordinates) supplied to
/// `start_plan`. Each contract carries `seam_id`, `contract_ref`, and optional
/// `seam_handoff_path` (e.g. `.swarmwork/handoffs/<seam>.md`),
/// `seam_section_span` (`#L<start>-L<end>`), `wave`, `files`, `step_ids`,
/// `clauses`, and `frozen` (defaults to `true`).
pub fn parse_seam_contracts(args: &Value) -> Result<Vec<Value>, Failure> {
    let top_handoff = parse_optional_handoff_path(args, "seam_handoff_path")?;
    let top_span = parse_optional_section_span(args, "seam_section_span")?;
    let Some(raw) = canon::get(args, "seam_contracts") else {
        if let Some(path) = top_handoff {
            let seam_id = canon::get(args, "seam_id")
                .and_then(canon::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| derive_seam_id(&path));
            let contract_ref = match &top_span {
                Some(span) => format!("{path}{span}"),
                None => path.clone(),
            };
            let mut fields = vec![
                ("seam_id", Value::string(seam_id)),
                ("contract_ref", Value::string(contract_ref)),
                ("seam_handoff_path", Value::string(path)),
                ("frozen", Value::Bool(true)),
            ];
            if let Some(span) = top_span {
                fields.push(("seam_section_span", Value::string(span)));
            }
            if let Some(wave) = canon::get(args, "wave")
                .and_then(canon::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                fields.push(("wave", Value::string(wave)));
            }
            return Ok(vec![canon::obj(fields)]);
        }
        return Ok(Vec::new());
    };
    if matches!(raw, Value::Null) {
        return Ok(Vec::new());
    }
    let items = canon::as_array(raw).ok_or_else(|| {
        Failure::new(
            "bad_argument",
            "seam_contracts must be an array of objects",
            "Pass seam_contracts as [{seam_id, contract_ref, seam_handoff_path, seam_section_span, wave, files}]",
        )
    })?;
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let handoff_path =
            parse_optional_handoff_path(item, &format!("seam_contracts[{idx}].seam_handoff_path"))?
                .or_else(|| top_handoff.clone());
        let section_span =
            parse_optional_section_span(item, &format!("seam_contracts[{idx}].seam_section_span"))?
                .or_else(|| top_span.clone());
        let seam_id = canon::get(item, "seam_id")
            .and_then(canon::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| handoff_path.as_deref().map(derive_seam_id))
            .ok_or_else(|| {
                Failure::new(
                    "bad_argument",
                    format!("seam_contracts[{idx}].seam_id must be a non-empty string"),
                    "Each seam contract requires seam_id and contract_ref (or seam_handoff_path)",
                )
            })?;
        let contract_ref = canon::get(item, "contract_ref")
            .and_then(canon::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| {
                handoff_path.as_ref().map(|p| match &section_span {
                    Some(span) => format!("{p}{span}"),
                    None => p.clone(),
                })
            })
            .ok_or_else(|| {
                Failure::new(
                    "bad_argument",
                    format!("seam_contracts[{idx}].contract_ref must be a non-empty string"),
                    "Each seam contract requires contract_ref or seam_handoff_path",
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
        if let Some(path) = handoff_path {
            fields.push(("seam_handoff_path", Value::string(path)));
        }
        if let Some(span) = section_span {
            fields.push(("seam_section_span", Value::string(span)));
        }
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

fn parse_optional_handoff_path(obj: &Value, label: &str) -> Result<Option<String>, Failure> {
    let Some(val) = canon::get(obj, "seam_handoff_path") else {
        return Ok(None);
    };
    if matches!(val, Value::Null) {
        return Ok(None);
    }
    let raw = canon::as_str(val)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            Failure::new(
                "bad_argument",
                format!("{label} must be a non-empty relative path string"),
                "Pass e.g. \".swarmwork/handoffs/arena.md\"",
            )
        })?;
    let norm = validate_rel_path(raw)
        .map_err(|m| Failure::new("bad_path", m, "Use a project-relative seam handoff path"))?;
    Ok(Some(norm))
}

fn parse_optional_section_span(obj: &Value, label: &str) -> Result<Option<String>, Failure> {
    let Some(val) = canon::get(obj, "seam_section_span") else {
        return Ok(None);
    };
    if matches!(val, Value::Null) {
        return Ok(None);
    }
    if let Value::Object(_) = val {
        let start = canon::get(val, "start_line").and_then(canon::as_i64);
        let end = canon::get(val, "end_line").and_then(canon::as_i64);
        if let (Some(s), Some(e)) = (start, end) {
            if s >= 1 && e >= s {
                return Ok(Some(format!("#L{s}-L{e}")));
            }
        }
        return Err(Failure::new(
            "bad_argument",
            format!("{label} object must specify valid start_line >= 1 and end_line >= start_line"),
            "Pass seam_section_span as \"#L10-L42\" or {\"start_line\": 10, \"end_line\": 42}",
        ));
    }
    let raw = canon::as_str(val).map(str::trim).unwrap_or("");
    normalize_section_span(raw).map(Some).ok_or_else(|| {
        Failure::new(
            "bad_argument",
            format!("{label} ({raw:?}) must match #L<start>-L<end> with 1 <= start <= end"),
            "Pass seam_section_span as \"#L10-L42\"",
        )
    })
}

/// Normalize `#L10-L42`, `L10-L42`, or `10-42` into canonical `#L10-L42`.
pub fn normalize_section_span(raw: &str) -> Option<String> {
    let stripped = raw.trim().trim_start_matches('#');
    let (a, b) = stripped.split_once('-')?;
    let start: u64 = a.trim_start_matches(['L', 'l']).parse().ok()?;
    let end: u64 = b.trim_start_matches(['L', 'l']).parse().ok()?;
    (start >= 1 && end >= start).then(|| format!("#L{start}-L{end}"))
}

fn derive_seam_id(handoff_path: &str) -> String {
    let file = handoff_path.rsplit('/').next().unwrap_or(handoff_path);
    file.strip_suffix(".md").unwrap_or(file).to_string()
}

/// Handler for the `emit_seam_defect` MCP/CLI tool.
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
