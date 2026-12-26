//! One implementation for every CLI subcommand and MCP tool.

use crate::config::{self, ProjectConfig};
use crate::contract::{self, Failure};
use crate::harness::{self, VerifyRequest};
use crate::json::Value;
use crate::lang::analyze;
use crate::planner::{self, Request};
use crate::root::{legacy_db, store_dir};
use crate::store::{self, ClaimError, Store};
use crate::strategies;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const PRIMARY: &[&str] = &[
    "start_plan",
    "decompose",
    "get_plan",
    "complete_plan",
    "verify_step",
    "get_recipe",
    "save_recipe",
    "status",
    "resume",
    "export_plan",
    "get_constraints",
    "add_constraint",
    "add_note",
    "job_status",
    "cancel_job",
    "find_receipt",
];

pub fn all_names() -> Vec<&'static str> {
    let mut names = vec![
        "start_plan",
        "decompose",
        "explore",
        "get_plan",
        "resume",
        "merge_plans",
        "update_plan_status",
        "complete_plan",
        "export_plan",
        "verify_step",
        "verify_plan",
        "record_steps",
        "claim_step",
        "release_step",
        "available_steps",
        "save_recipe",
        "get_recipe",
        "list_recipes",
        "prune_recipes",
        "validate_recipes",
        "list_strategies",
        "add_constraint",
        "get_constraints",
        "deactivate_constraint",
        "failure_history",
        "add_note",
        "resolve_failure",
        "status",
        "estimate",
        "usage_stats",
        "history",
        "list_plans",
        "prune_plans",
        "job_status",
        "cancel_job",
        "find_receipt",
        "record_attempt",
        "rollback_step",
        "emit_seam_defect",
    ];
    names.sort();
    names
}

pub fn call(
    name: &str,
    args: &Value,
    cwd: &Path,
    store_override: Option<&Path>,
    telemetry: bool,
) -> Result<Value, Failure> {
    match name {
        "record_step" => return Err(contract::tool_removed("record_step", "record_steps")),
        "create_plan" => return Err(contract::tool_removed("create_plan", "start_plan")),
        _ => {}
    }
    if !all_names().contains(&name) {
        return Err(Failure::new(
            "unknown_tool",
            format!("unknown tool {name}"),
            "Call tools/list",
        ));
    }
    let root = arg_root_checked(args, cwd)?;
    if let Some(explicit) = store_override {
        crate::root::validate_store_override(explicit)?;
    }
    let arg_store = match crate::canon::get(args, "store").filter(|v| !matches!(v, Value::Null)) {
        Some(val) if store_override.is_none() => {
            let raw = crate::canon::as_str(val).ok_or_else(|| {
                Failure::new(
                    "path_outside_root",
                    "store must be a path string inside project_root",
                    "Omit store (uses <project_root>/.trammel) or pass a symlink-free path inside project_root outside .git and .sigillum",
                )
            })?;
            Some(crate::compact_io::confine_writable_path_in_root(
                &root,
                raw,
                &[".git", ".sigillum"],
            )?)
        }
        _ => None,
    };
    let store_path = store_dir(&root, store_override.or(arg_store.as_deref()));
    if let Some(db) = legacy_db(&root, store_override) {
        if !store_path.join("store").is_file()
            && name != "status"
            && name != "estimate"
            && name != "list_strategies"
        {
            let mut err = store::legacy_error();
            err.hint = format!("Run trammel migrate --from {}", db.display());
            return Err(err);
        }
    }
    // Read-side non-creation: read-only tools never create `.trammel/` or
    // lockfiles on untouched repositories.
    let no_store = matches!(
        name,
        "decompose"
            | "explore"
            | "estimate"
            | "list_strategies"
            | "verify_step"
            | "job_status"
            | "cancel_job"
            | "find_receipt"
    ) || (name == "start_plan"
        && crate::canon::get(args, "persist").and_then(crate::canon::as_bool) == Some(false));
    let read_only_store = matches!(
        name,
        "status"
            | "list_plans"
            | "get_constraints"
            | "list_recipes"
            | "get_recipe"
            | "failure_history"
            | "usage_stats"
            | "available_steps"
            | "get_plan"
            | "resume"
            | "history"
            | "export_plan"
    );
    let mut store =
        if no_store {
            None
        } else if read_only_store {
            if telemetry && Store::exists(&store_path) {
                Some(Store::open(&store_path).map_err(|e| {
                    Failure::new("store", e, "Check that the store directory is writable")
                })?)
            } else {
                Store::open_existing_shared(&store_path).map_err(|e| {
                    Failure::new("store", e, "Check that the store directory is readable")
                })?
            }
        } else if name == "verify_plan" {
            if Store::exists(&store_path) {
                Some(Store::open(&store_path).map_err(|e| {
                    Failure::new("store", e, "Check that the store directory is writable")
                })?)
            } else {
                None
            }
        } else {
            if !Store::exists(&store_path) {
                crate::gitref::ensure_store_excluded(&root, &store_path);
            }
            Some(Store::open(&store_path).map_err(|e| {
                Failure::new("store", e, "Check that the store directory is writable")
            })?)
        };
    if telemetry {
        if let Some(store) = store.as_mut() {
            store.log_usage(name, "");
        }
    }
    let result = dispatch(name, args, &root, store.as_mut(), &store_path)?;
    if let Some(store) = store.as_mut() {
        store
            .save()
            .map_err(|e| Failure::new("store", e, "Retry the write"))?;
    }
    Ok(result)
}

fn dispatch(
    name: &str,
    args: &Value,
    root: &Path,
    store: Option<&mut Store>,
    store_path: &Path,
) -> Result<Value, Failure> {
    match name {
        "decompose" | "explore" | "start_plan" => plan_tool(name, args, root, store, store_path),
        "get_plan" | "resume" | "history" => {
            let id = required_i64(args, "plan_id")?;
            let Some(store) = store else {
                return Err(Failure::new(
                    "plan_not_found",
                    format!("plan {id} was not found"),
                    "Call list_plans for valid plan ids",
                ));
            };
            let plan = store.get_plan(id).ok_or_else(|| {
                Failure::new(
                    "plan_not_found",
                    format!("plan {id} was not found"),
                    "Call list_plans for valid plan ids",
                )
            })?;
            if name == "history" {
                return Ok(crate::canon::obj(vec![
                    ("plan_id", Value::Int(id)),
                    ("trajectories", Value::Array(store.trajectories(id))),
                ]));
            }
            let plan = lean_plan(plan);
            let mut reply = if wants_full(args) {
                plan.clone()
            } else {
                compact_plan(&plan)
            };
            if name == "resume" {
                point_at_next(&mut reply, &plan);
            }
            Ok(reply)
        }
        "list_plans" => {
            if crate::canon::get(args, "db_path").is_some() {
                return Err(Failure::new(
                    "unknown_argument",
                    "list_plans no longer accepts db_path",
                    "Set --store or TRAMMEL_DB_PATH",
                ));
            }
            let status = crate::canon::get(args, "status").and_then(crate::canon::as_str);
            Ok(Value::Array(
                store.map(|s| s.list_plans(status)).unwrap_or_default(),
            ))
        }
        "update_plan_status" => {
            let id = required_i64(args, "plan_id")?;
            let status = required_str(args, "status")?;
            if !store.unwrap().update_plan_status(id, &status) {
                return Err(Failure::new(
                    "plan_not_found",
                    format!("plan {id} was not found"),
                    "Call list_plans for valid plan ids",
                ));
            }
            Ok(crate::canon::obj(vec![
                ("plan_id", Value::Int(id)),
                ("status", Value::string(status)),
            ]))
        }
        "complete_plan" => complete(args, root, store_path, store.unwrap()),
        "record_steps" => {
            let steps = crate::canon::get(args, "steps")
                .and_then(crate::canon::as_array)
                .ok_or_else(|| missing("steps", "an array of {step_id, status}"))?;
            let (n, unknown) = store.unwrap().record_steps(steps);
            let mut out = crate::canon::obj(vec![("updated", Value::Int(n as i64))]);
            if !unknown.is_empty() {
                crate::canon::insert(
                    &mut out,
                    "not_found",
                    Value::Array(unknown.into_iter().map(Value::Int).collect()),
                );
                crate::canon::insert(
                    &mut out,
                    "hint",
                    Value::string("step_id is the step `id` from get_plan, not step_index"),
                );
            }
            Ok(out)
        }
        "add_constraint" => {
            let kind = required_str(args, "constraint_type")?;
            let description = required_str(args, "description")?;
            let context = crate::canon::get(args, "context")
                .cloned()
                .unwrap_or(Value::Object(vec![]));
            let id = store.unwrap().add_constraint(
                &kind,
                &description,
                &context,
                crate::canon::get(args, "plan_id").and_then(crate::canon::as_i64),
                crate::canon::get(args, "step_id").and_then(crate::canon::as_i64),
            );
            Ok(crate::canon::obj(vec![("constraint_id", Value::Int(id))]))
        }
        "get_constraints" => Ok(Value::Array(
            store
                .map(|s| {
                    s.constraints(
                        crate::canon::get(args, "constraint_type").and_then(crate::canon::as_str),
                    )
                })
                .unwrap_or_default(),
        )),
        "deactivate_constraint" => {
            let id = required_i64(args, "constraint_id")?;
            if !store.unwrap().deactivate_constraint(id) {
                return Err(Failure::new(
                    "not_found",
                    format!("constraint {id} was not found"),
                    "Call get_constraints for active constraint ids",
                ));
            }
            Ok(crate::canon::obj(vec![
                ("constraint_id", Value::Int(id)),
                ("active", Value::Bool(false)),
            ]))
        }
        "save_recipe" => {
            let goal = required_str(args, "goal")?;
            let strategy = crate::canon::get(args, "strategy")
                .cloned()
                .unwrap_or(Value::Object(vec![]));
            let outcome = crate::canon::get(args, "outcome")
                .and_then(crate::canon::as_bool)
                .unwrap_or(true);
            let sig = store.unwrap().save_recipe(&goal, &strategy, outcome);
            Ok(crate::canon::obj(vec![("signature", Value::string(sig))]))
        }
        "get_recipe" => {
            let goal = required_str(args, "goal")?;
            match store.and_then(|s| s.best_recipe(&goal, 0.55)) {
                Some(row) => Ok(if wants_full(args) {
                    row
                } else {
                    compact_recipe(&row)
                }),
                None => Ok(crate::canon::obj(vec![("recipe", Value::Null)])),
            }
        }
        "list_recipes" => Ok(Value::Array(
            store
                .map(|s| {
                    s.list_recipes(
                        crate::canon::get(args, "limit")
                            .and_then(crate::canon::as_i64)
                            .map(|n| n.clamp(0, 10_000) as usize)
                            .unwrap_or(50),
                    )
                })
                .unwrap_or_default(),
        )),
        "add_note" => {
            let plan = required_i64(args, "plan_id")?;
            let text = required_str(args, "text")?;
            let store = store.unwrap();
            if store.get_plan(plan).is_none() {
                return Err(Failure::new(
                    "plan_not_found",
                    format!("plan {plan} was not found"),
                    "Call list_plans for valid plan ids",
                ));
            }
            let agent = crate::canon::get(args, "agent_id").and_then(crate::canon::as_str);
            let step = crate::canon::get(args, "step_id").and_then(crate::canon::as_i64);
            Ok(crate::canon::obj(vec![(
                "note_id",
                Value::Int(store.add_note(plan, &text, agent, step)),
            )]))
        }
        "prune_plans" => {
            let days = crate::canon::get(args, "max_age_days")
                .and_then(crate::canon::as_f64)
                .unwrap_or(7.0);
            let status = match crate::canon::get(args, "status") {
                Some(Value::Null) => None,
                Some(value) => crate::canon::as_str(value).map(String::from),
                None => Some("pending".to_string()),
            };
            Ok(crate::canon::obj(vec![(
                "removed",
                Value::Int(store.unwrap().prune_plans(days, status.as_deref()) as i64),
            )]))
        }
        "prune_recipes" => {
            let days = crate::canon::get(args, "max_age_days")
                .and_then(crate::canon::as_f64)
                .unwrap_or(90.0);
            let ratio = crate::canon::get(args, "min_success_ratio")
                .and_then(crate::canon::as_f64)
                .unwrap_or(0.1);
            Ok(crate::canon::obj(vec![(
                "removed",
                Value::Int(store.unwrap().prune_recipes(days, ratio) as i64),
            )]))
        }
        "validate_recipes" => {
            let (checked, missing, removed) = store.unwrap().validate_recipes(root);
            Ok(crate::canon::obj(vec![
                ("recipes_checked", Value::Int(checked as i64)),
                ("files_missing", Value::Int(missing as i64)),
                ("removed", Value::Int(removed as i64)),
            ]))
        }
        "list_strategies" => {
            let stats = store::strategy_stats_if_present(store_path);
            Ok(Value::Array(
                strategies::builtin()
                    .iter()
                    .map(|s| {
                        let (succ, fail) = stats.get(s.name).copied().unwrap_or((0, 0));
                        crate::canon::obj(vec![
                            ("name", Value::string(s.name)),
                            ("description", Value::string(s.description)),
                            ("successes", Value::Int(succ)),
                            ("failures", Value::Int(fail)),
                        ])
                    })
                    .collect(),
            ))
        }
        "estimate" => {
            let cfg = config::load(root);
            let language = crate::canon::get(args, "language")
                .and_then(crate::canon::as_str)
                .map(|s| s.to_string())
                .unwrap_or_else(|| analyze::detect(root, &cfg));
            let files = analyze::estimate(root, &language);
            Ok(crate::canon::obj(vec![
                ("language", Value::string(language)),
                (
                    "scope",
                    crate::canon::get(args, "scope")
                        .cloned()
                        .unwrap_or(Value::Null),
                ),
                ("matching_files", Value::Int(files as i64)),
                (
                    "recommendation",
                    Value::string(if files > 5000 {
                        "use scope"
                    } else {
                        "full analysis OK"
                    }),
                ),
            ]))
        }
        "status" => {
            // Use the store `call` already holds (or zero counts when no store exists yet).
            let counts = match store {
                Some(open) => open.counts(),
                None => store::empty_counts(),
            };
            Ok(crate::canon::obj(vec![
                ("store", Value::string(store_path.display().to_string())),
                ("counts", counts),
                (
                    "primary_tools",
                    Value::Array(PRIMARY.iter().copied().map(Value::string).collect()),
                ),
                (
                    "advanced_tools",
                    Value::Array(
                        all_names()
                            .into_iter()
                            .filter(|n| !PRIMARY.contains(n))
                            .map(Value::string)
                            .collect(),
                    ),
                ),
                ("tool_surface_default", Value::string("primary")),
                ("tool_surface_env", Value::string("TRAMMEL_MCP_SURFACE")),
            ]))
        }
        "usage_stats" => match store {
            Some(s) => usage(s),
            None => Ok(empty_usage()),
        },
        "failure_history" => Ok(Value::Array(
            store
                .map(|s| {
                    s.failures(
                        crate::canon::get(args, "file_path").and_then(crate::canon::as_str),
                        crate::canon::get(args, "limit")
                            .and_then(crate::canon::as_i64)
                            .map(|n| n.clamp(0, 10_000) as usize)
                            .unwrap_or(50),
                    )
                })
                .unwrap_or_default(),
        )),
        "resolve_failure" => {
            let file = required_str(args, "file_path")?;
            let error_type = required_str(args, "error_type")?;
            let resolution = required_str(args, "resolution")?;
            let id = store.unwrap().record_failure(
                &file,
                &error_type,
                &resolution,
                crate::canon::get(args, "plan_id").and_then(crate::canon::as_i64),
                crate::canon::get(args, "step_id").and_then(crate::canon::as_i64),
            );
            Ok(crate::canon::obj(vec![("failure_id", Value::Int(id))]))
        }
        "claim_step" => {
            let plan = required_i64(args, "plan_id")?;
            let step = required_i64(args, "step_id")?;
            let agent = required_str(args, "agent_id")?;
            store.unwrap().claim(plan, step, &agent).map_err(|e| match e {
                ClaimError::NotFound => step_failure("step not found".into(), "step_not_found", ""),
                ClaimError::Held(owner) => Failure::new("claim_held", format!("claimed by {owner}"), "Pick another step from available_steps, or wait for the 10 minute expiry"),
                ClaimError::Blocked(ids) => Failure::new(
                    "step_blocked",
                    format!("step {step} depends on steps {} that are not passed or skipped", ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", ")),
                    format!("Finish or record steps {:?} first, or call available_steps for steps you can claim now", ids),
                ),
            })?;
            Ok(crate::canon::obj(vec![
                ("claimed", Value::Bool(true)),
                ("step_id", Value::Int(step)),
            ]))
        }
        "release_step" => {
            let step = required_i64(args, "step_id")?;
            let agent = required_str(args, "agent_id")?;
            store.unwrap().release(step, &agent).map_err(|e| {
                step_failure(
                    e,
                    "claim_mismatch",
                    "Pass the agent_id that holds the claim",
                )
            })?;
            Ok(crate::canon::obj(vec![("released", Value::Bool(true))]))
        }
        "available_steps" => {
            let plan = required_i64(args, "plan_id")?;
            let agent = required_str(args, "agent_id")?;
            Ok(Value::Array(
                store.map(|s| s.available(plan, &agent)).unwrap_or_default(),
            ))
        }
        "merge_plans" => merge(args, store.unwrap()),
        "verify_step" => verify_step(args, root, store_path, None),
        "job_status" => {
            let id = required_str(args, "job_id")?;
            // Default: wait until the job ends (C6). `wait_s` is the 4.x name.
            let wait = crate::canon::get(args, "waitSeconds")
                .or_else(|| crate::canon::get(args, "wait_s"))
                .and_then(crate::canon::as_f64)
                .unwrap_or(crate::jobs::MAX_WAIT_S);
            Ok(crate::jobs::status(&id, wait))
        }
        "cancel_job" => Ok(crate::jobs::cancel(&required_str(args, "job_id")?)),
        "find_receipt" => find_receipt(args, root, store_path),
        "verify_plan" => verify_plan(args, root, store_path, store),
        "export_plan" => export_plan(args, root, store),
        "record_attempt" => crate::capsule::tool_record_attempt(args, root, store.unwrap()),
        "rollback_step" => crate::capsule::tool_rollback_step(args, root, store.unwrap()),
        "emit_seam_defect" => crate::seam::tool_emit_seam_defect(args, store.unwrap()),
        other => Err(Failure::new(
            "unknown_tool",
            format!("unknown tool {other}"),
            "Call tools/list",
        )),
    }
}

fn plan_tool(
    name: &str,
    args: &Value,
    root: &Path,
    store: Option<&mut Store>,
    store_path: &Path,
) -> Result<Value, Failure> {
    let goal = required_str(args, "goal")?;
    let project = arg_path(args, "project_root").unwrap_or_else(|| root.to_path_buf());
    let mut request = Request::new(goal.clone(), project);
    request.scope = crate::canon::get(args, "scope")
        .and_then(crate::canon::as_str)
        .map(|s| s.to_string());
    request.language = crate::canon::get(args, "language")
        .and_then(crate::canon::as_str)
        .map(|s| s.to_string());
    request.relevant_only = crate::canon::get(args, "relevant_only")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false);
    request.summary_only = crate::canon::get(args, "summary_only")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false);
    request.max_steps = crate::canon::get(args, "max_steps")
        .and_then(crate::canon::as_i64)
        .map(|n| n.clamp(0, 10_000) as usize);
    request.max_files = crate::canon::get(args, "max_files").and_then(crate::canon::as_i64);
    request.num_beams = crate::canon::get(args, "num_beams")
        .and_then(crate::canon::as_i64)
        .unwrap_or(3)
        .clamp(1, 9) as usize;
    request.strict_greenfield = crate::canon::get(args, "strict_greenfield")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false);
    request.suppress_creation_hints = crate::canon::get(args, "suppress_creation_hints")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false);
    request.expand_repo = crate::canon::get(args, "expand_repo").and_then(crate::canon::as_bool);
    request.focus_keywords = string_list(args, "focus_keywords");
    request.focus_globs = string_list(args, "focus_globs");
    request.files = string_list(args, "files");
    if name == "explore" {
        let stats = store::strategy_stats_if_present(store_path);
        return planner::explore_with_stats(&request, &stats).map_err(|e| Failure::new("decompose_rejected", e, "Name the files to create in the goal (for example src/report.py), or set strict_greenfield to false"));
    }
    let persist = name == "start_plan"
        && crate::canon::get(args, "persist")
            .and_then(crate::canon::as_bool)
            .unwrap_or(true);
    let seam_contracts = if name == "start_plan" {
        crate::seam::parse_seam_contracts(args)?
    } else {
        Vec::new()
    };
    // A saved plan always keeps its steps; summary_only only trims the reply.
    let summary_only = request.summary_only;
    if persist {
        request.summary_only = false;
    }
    let full = planner::decompose(&request).map_err(|e| Failure::new("decompose_rejected", e, "Name the files to create in the goal (for example src/report.py), or set strict_greenfield to false"))?;
    let strategy = if persist && summary_only {
        planner::summary(&full)
    } else {
        full.clone()
    };
    // The reply is compact unless the caller asks for everything; the saved
    // plan always keeps the full strategy.
    let mut strategy = if summary_only || wants_full(args) {
        strategy
    } else {
        compact_strategy(&strategy)
    };
    add_read_cost(&mut strategy, &request.root);
    if name == "decompose" {
        return Ok(strategy);
    }
    if !persist {
        return Ok(crate::canon::obj(vec![
            ("strategy", strategy),
            ("plan_id", Value::Null),
            ("persisted", Value::Bool(false)),
            ("workflow", Value::string("start_plan")),
        ]));
    }
    let forced = crate::canon::get(args, "strategy")
        .and_then(crate::canon::as_str)
        .map(|s| s.to_string());
    let mut stored = full;
    if let Some(name) = forced {
        crate::canon::insert(&mut stored, "strategy_name", Value::string(name));
    }
    let store = store.ok_or_else(|| {
        Failure::new(
            "store",
            "store is not open",
            "Check that the store directory is writable",
        )
    })?;
    let id = store.create_plan(&goal, &stored);
    if !seam_contracts.is_empty() {
        store.attach_seam_contracts(id, &seam_contracts);
    }
    let rows = store
        .get_plan(id)
        .and_then(|p| {
            crate::canon::get(&p, "steps")
                .and_then(crate::canon::as_array)
                .map(|a| a.to_vec())
        })
        .unwrap_or_default();
    let mut reply = vec![
        ("plan_id", Value::Int(id)),
        ("persisted", Value::Bool(true)),
        ("workflow", Value::string("start_plan")),
    ];
    // Each step's `id` (what verify_step, add_note and claim_step take), so
    // no get_plan is needed. Without steps in the reply (summary_only) they
    // come as a short list.
    match crate::canon::get_mut(&mut strategy, "steps") {
        Some(Value::Array(steps)) => {
            for step in steps.iter_mut() {
                let index = crate::canon::get(step, "step_index").and_then(crate::canon::as_i64);
                if let Some(row) = rows.iter().find(|r| {
                    crate::canon::get(r, "step_index").and_then(crate::canon::as_i64) == index
                }) {
                    if let Some(sid) = crate::canon::get(row, "id").cloned() {
                        crate::canon::insert(step, "id", sid);
                    }
                    for coord in [
                        "seam_handoff_path",
                        "seam_section_span",
                        "wave",
                        "seam_refs",
                    ] {
                        if let Some(v) = crate::canon::get(row, coord).cloned() {
                            crate::canon::insert(step, coord, v);
                        }
                    }
                }
            }
        }
        _ => reply.push((
            "steps",
            Value::Array(
                rows.iter()
                    .map(|r| {
                        pick(
                            r,
                            &[
                                "id",
                                "step_index",
                                "file",
                                "action",
                                "description",
                                "seam_handoff_path",
                                "seam_section_span",
                                "wave",
                            ],
                        )
                    })
                    .collect(),
            ),
        )),
    }
    if let Some(first) = crate::store::next_unverified(&rows)
        .and_then(|r| crate::canon::get(r, "id"))
        .and_then(crate::canon::as_i64)
    {
        reply.push(("next", Value::string(format!("Work on step {first}, then verify_step with plan_id {id} and step_id {first}: a pass marks the step passed. Finish with complete_plan (verify: true runs the tests first)"))));
    }
    reply.insert(0, ("strategy", strategy));
    Ok(crate::canon::obj(reply))
}

/// Rough bytes per token for source text, for sizing work by what it reads.
const BYTES_PER_TOKEN: u64 = 4;

/// What each step makes an agent read, from the files on disk: its own
/// file (`bytes`, `tokens`) and, with the files of the steps it depends on,
/// `with_deps_tokens`. `analysis_meta.read_tokens` is every planned file
/// once. A lead slices work by this instead of by guess: a builder whose
/// steps add up past its context will not finish.
fn add_read_cost(strategy: &mut Value, root: &Path) {
    let Some(Value::Array(steps)) = crate::canon::get_mut(strategy, "steps") else {
        return;
    };
    let size = |file: Option<&str>| {
        file.and_then(|f| std::fs::metadata(root.join(f)).ok())
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .unwrap_or(0)
    };
    let by_index: Vec<(i64, u64, String)> = steps
        .iter()
        .map(|s| {
            let file = crate::canon::get(s, "file").and_then(crate::canon::as_str);
            (
                crate::canon::get(s, "step_index")
                    .and_then(crate::canon::as_i64)
                    .unwrap_or(-1),
                size(file),
                file.unwrap_or("").to_string(),
            )
        })
        .collect();
    let tokens = |bytes: u64| bytes.div_ceil(BYTES_PER_TOKEN);
    let mut seen = std::collections::BTreeSet::new();
    let mut total = 0u64;
    for step in steps.iter_mut() {
        let file = crate::canon::get(step, "file")
            .and_then(crate::canon::as_str)
            .unwrap_or("")
            .to_string();
        let own = size(Some(&file));
        if seen.insert(file) {
            total += own;
        }
        let deps: Vec<i64> = crate::canon::get(step, "depends_on")
            .and_then(crate::canon::as_array)
            .map(|d| d.iter().filter_map(crate::canon::as_i64).collect())
            .unwrap_or_default();
        let mut files = std::collections::BTreeSet::new();
        let with_deps = own
            + by_index
                .iter()
                .filter(|(i, _, f)| deps.contains(i) && files.insert(f.clone()))
                .map(|(_, b, _)| *b)
                .sum::<u64>();
        crate::canon::insert(
            step,
            "read",
            crate::canon::obj(vec![
                ("bytes", Value::Int(own as i64)),
                ("tokens", Value::Int(tokens(own) as i64)),
                ("with_deps_tokens", Value::Int(tokens(with_deps) as i64)),
            ]),
        );
    }
    if let Some(meta) = crate::canon::get_mut(strategy, "analysis_meta") {
        crate::canon::insert(meta, "read_tokens", Value::Int(tokens(total) as i64));
    }
}

fn wants_full(args: &Value) -> bool {
    crate::canon::get(args, "full")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false)
        || crate::canon::get(args, "verbose")
            .and_then(crate::canon::as_bool)
            .unwrap_or(false)
}

const OMITTED: &str = "symbols, rationale, relevance parts, dependency_graph and analysis details; pass full: true for them";

/// Copy only `keys` of an object, in that order, skipping absent and null ones.
fn pick(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter_map(|k| {
                crate::canon::get(value, k)
                    .filter(|v| !matches!(v, Value::Null))
                    .map(|v| (k.to_string(), v.clone()))
            })
            .collect(),
    )
}

fn compact_meta(meta: Option<&Value>) -> Value {
    meta.map(|m| {
        pick(
            m,
            &[
                "language",
                "scope",
                "anchors",
                "files_analyzed",
                "max_files_truncated",
                "plan_source",
                "named_files",
                "unresolved_files",
                "ambiguous_files",
                "named_files_hint",
            ],
        )
    })
    .unwrap_or(Value::Object(vec![]))
}

/// The default start_plan / decompose reply: what an agent acts on.
/// Each step keeps its file, description (which names its main symbols),
/// dependencies and relevance.
fn compact_strategy(full: &Value) -> Value {
    let steps: Vec<Value> = crate::canon::get(full, "steps")
        .and_then(crate::canon::as_array)
        .unwrap_or(&[])
        .iter()
        .map(|s| {
            pick(
                s,
                &[
                    "step_index",
                    "file",
                    "role",
                    "action",
                    "description",
                    "depends_on",
                    "relevance",
                ],
            )
        })
        .collect();
    let mut out = pick(full, &["goal", "goal_fingerprint"]);
    crate::canon::insert(&mut out, "steps", Value::Array(steps));
    crate::canon::insert(
        &mut out,
        "analysis_meta",
        compact_meta(crate::canon::get(full, "analysis_meta")),
    );
    if let Some(files) = crate::canon::get(full, "creation_hints")
        .and_then(|h| crate::canon::get(h, "suggested_files"))
        .and_then(crate::canon::as_array)
    {
        let paths: Vec<Value> = files
            .iter()
            .filter_map(|f| crate::canon::get(f, "path").cloned())
            .collect();
        if !paths.is_empty() {
            crate::canon::insert(&mut out, "suggested_files", Value::Array(paths));
        }
    }
    crate::canon::insert(&mut out, "omitted", Value::string(OMITTED));
    out
}

/// The default get_plan / resume reply: plan status, step rows and notes.
fn compact_plan(plan: &Value) -> Value {
    let mut out = pick(
        plan,
        &[
            "id",
            "goal",
            "status",
            "current_step",
            "total_steps",
            "created",
            "updated",
            "seam_contracts",
        ],
    );
    let steps: Vec<Value> = crate::canon::get(plan, "steps")
        .and_then(crate::canon::as_array)
        .unwrap_or(&[])
        .iter()
        .map(|s| {
            pick(
                s,
                &[
                    "id",
                    "step_index",
                    "file",
                    "role",
                    "action",
                    "description",
                    "status",
                    "depends_on",
                    "relevance",
                    "claimed_by",
                    "claimed_at",
                    "verification",
                    "wave",
                    "seam_handoff_path",
                    "seam_section_span",
                    "seam_refs",
                    "reopened_by_seam",
                    "reopen_count",
                    "last_capsule",
                    "stagnation_tripped",
                ],
            )
        })
        .collect();
    crate::canon::insert(&mut out, "steps", Value::Array(steps));
    crate::canon::insert(
        &mut out,
        "notes",
        crate::canon::get(plan, "notes")
            .cloned()
            .unwrap_or(Value::Array(vec![])),
    );
    crate::canon::insert(
        &mut out,
        "analysis_meta",
        compact_meta(
            crate::canon::get(plan, "strategy").and_then(|s| crate::canon::get(s, "analysis_meta")),
        ),
    );
    crate::canon::insert(&mut out, "omitted", Value::string(OMITTED));
    out
}

/// The default get_recipe reply: the match and the files its strategy touched.
fn compact_recipe(row: &Value) -> Value {
    let mut out = pick(
        row,
        &[
            "sig",
            "pattern",
            "similarity",
            "successes",
            "failures",
            "updated",
        ],
    );
    let files: Vec<Value> = crate::canon::get(row, "strategy")
        .and_then(|s| crate::canon::get(s, "steps"))
        .and_then(crate::canon::as_array)
        .unwrap_or(&[])
        .iter()
        .filter_map(|s| crate::canon::get(s, "file").cloned())
        .collect();
    crate::canon::insert(&mut out, "files", Value::Array(files));
    crate::canon::insert(
        &mut out,
        "omitted",
        Value::string("the stored strategy; pass full: true for it"),
    );
    out
}

/// The reply for get_plan and resume. The stored strategy repeats every step
/// (about half the bytes) without status or claims, so the reply leaves that
/// copy out; `steps` is the live list. `depends_on` is stored as JSON text and
/// goes out as an array of step indexes.
fn lean_plan(mut plan: Value) -> Value {
    // `scaffold` is always the text "[]": a 3.x column with no 4.x writer.
    if let Value::Object(fields) = &mut plan {
        fields.retain(|(k, _)| k != "scaffold");
    }
    if let Some(Value::Object(fields)) = crate::canon::get(&plan, "strategy").cloned() {
        let kept = fields.into_iter().filter(|(k, _)| k != "steps").collect();
        crate::canon::insert(&mut plan, "strategy", Value::Object(kept));
    }
    if let Some(Value::Array(steps)) = crate::canon::get(&plan, "steps").cloned() {
        let steps = steps
            .into_iter()
            .map(|mut step| {
                if let Some(parsed) = crate::canon::get(&step, "depends_on")
                    .and_then(crate::canon::as_str)
                    .and_then(|t| crate::json::parse(t).ok())
                {
                    crate::canon::insert(&mut step, "depends_on", parsed);
                }
                step
            })
            .collect();
        crate::canon::insert(&mut plan, "steps", Value::Array(steps));
    }
    plan
}

/// Close a plan. With `verify: true` the tests run first (as verify_step on
/// the working tree, or on `ref`), and a failure leaves the plan open. `note`
/// is added as a handoff note. One call instead of verify_step, add_note and
/// complete_plan.
fn complete(
    args: &Value,
    root: &Path,
    store_path: &Path,
    store: &mut Store,
) -> Result<Value, Failure> {
    let id = required_i64(args, "plan_id")?;
    let outcome = crate::canon::get(args, "outcome")
        .and_then(crate::canon::as_bool)
        .unwrap_or(true);
    let plan = store.get_plan(id).ok_or_else(|| {
        Failure::new(
            "plan_not_found",
            format!("plan {id} was not found"),
            "Call list_plans for valid plan ids",
        )
    })?;
    let verify = crate::canon::get(args, "verify")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false);
    let mut verified = None;
    if verify && outcome {
        // Only the verify arguments: plan_id without step_id is not a link.
        let keys = [
            "project_root",
            "worktree_root",
            "test_cmd",
            "language",
            "timeout_s",
            "ref",
            "commit",
            "full_output",
            "rerun",
            "strict_skips",
        ];
        let mut one = Value::Object(
            keys.iter()
                .filter_map(|k| crate::canon::get(args, k).map(|v| (k.to_string(), v.clone())))
                .collect(),
        );
        crate::canon::insert(&mut one, "background", Value::Bool(false));
        let reply = verify_step(&one, root, store_path, Some(&mut *store))?;
        if crate::canon::get(&reply, "success").and_then(crate::canon::as_bool) != Some(true) {
            return Ok(crate::canon::obj(vec![
                ("plan_id", Value::Int(id)),
                ("completed", Value::Bool(false)),
                ("verify", reply),
                ("hint", Value::string("The tests failed, so the plan is still open and no note was added. Fix the failure and call complete_plan with verify: true again")),
            ]));
        }
        verified = Some(pick(
            &reply,
            &[
                "success",
                "source",
                "commit",
                "ref",
                "elapsed_s",
                "status",
                "summary",
                "stored",
                "receipt",
                "receipt_id",
                "evidence",
                "verified_line",
                "left_behind",
                "tool_ledger",
                "test_counts",
                "test_counts_note",
                "skipped",
                "skipped_tests",
                "skipped_more",
            ],
        ));
    }
    let note = crate::canon::get(args, "note")
        .and_then(crate::canon::as_str)
        .filter(|t| !t.trim().is_empty())
        .map(|text| {
            store.add_note(
                id,
                text,
                crate::canon::get(args, "agent_id").and_then(crate::canon::as_str),
                None,
            )
        });
    let goal = crate::canon::get(&plan, "goal")
        .and_then(crate::canon::as_str)
        .unwrap_or("")
        .to_string();
    let strategy = crate::canon::get(&plan, "strategy")
        .cloned()
        .unwrap_or(Value::Object(vec![]));
    let sig = store.save_recipe(&goal, &strategy, outcome);
    store.update_plan_status(id, if outcome { "completed" } else { "failed" });
    let mut out = crate::canon::obj(vec![
        ("plan_id", Value::Int(id)),
        ("completed", Value::Bool(true)),
        ("recipe", Value::string(sig)),
        ("outcome", Value::Bool(outcome)),
    ]);
    if let Some(v) = verified {
        crate::canon::insert(&mut out, "verify", v);
    }
    if let Some(n) = note {
        crate::canon::insert(&mut out, "note_id", Value::Int(n));
    }
    Ok(out)
}

/// The verify time limit: `timeout_s`, else `verify_timeout_s` from the
/// project config, else 300 s, capped at six hours. The second value
/// explains a cap.
fn verify_timeout(args: &Value, root: &Path) -> (Duration, Option<String>) {
    let asked = crate::canon::get(args, "timeout_s")
        .and_then(crate::canon::as_f64)
        .or_else(|| config::load(root).verify_timeout_s.map(|s| s as f64))
        .unwrap_or(harness::DEFAULT_TIMEOUT_S as f64);
    let max = harness::MAX_TIMEOUT_S;
    let secs = asked.round().clamp(1.0, max as f64) as u64;
    let note =
        (asked > max as f64).then(|| format!("timeout_s {asked} was capped at {max} (six hours)"));
    (Duration::from_secs(secs), note)
}

/// What a run is keyed by: the exact tree, the command and the environment.
struct Identity {
    tree: crate::receipts::Tree,
    command: String,
    env: String,
    env_names: Vec<String>,
    key: String,
}

fn verify_step(
    args: &Value,
    fallback: &Path,
    store_path: &Path,
    held: Option<&mut Store>,
) -> Result<Value, Failure> {
    let root = arg_path(args, "project_root")
        .or_else(|| arg_path(args, "worktree_root"))
        .map(|p| {
            if p.is_absolute() {
                p
            } else {
                fallback.to_path_buf()
            }
        })
        .unwrap_or_else(|| fallback.to_path_buf());
    let commit_phase1_opts = crate::canon::get(args, "commit_phase1")
        .filter(|v| !matches!(v, Value::Null))
        .map(crate::commit_gate::CommitPhase1Options::from_value);
    if let Some(c_opts) = &commit_phase1_opts {
        let has_explicit_test = crate::canon::get(args, "test_cmd").is_some()
            || crate::canon::get(args, "edits").is_some()
            || crate::canon::get(args, "verify_fix").and_then(crate::canon::as_bool) == Some(true);
        if !has_explicit_test {
            let mut gate = crate::commit_gate::verify_commit_phase1(&root, c_opts)?;
            let ok = crate::canon::get(&gate, "ok").and_then(crate::canon::as_bool) == Some(true);
            crate::canon::insert(&mut gate, "success", Value::Bool(ok));
            return Ok(gate);
        }
    }
    let host_oracle = crate::host_oracle::HostOracleSpec::from_args(args);
    let spec_lock_verify = crate::canon::get(args, "spec_lock_verify")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false)
        || crate::canon::get(args, "spec_lock_manifest").is_some();
    let spec_lock_manifest = crate::canon::get(args, "spec_lock_manifest")
        .and_then(crate::canon::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let extra_salt = {
        let mut s = host_oracle.cache_salt();
        if spec_lock_verify {
            s.push_str("|sl:");
            s.push_str(
                spec_lock_manifest
                    .as_deref()
                    .unwrap_or(".sigillum/spec-lock.manifest"),
            );
        }
        if commit_phase1_opts.is_some() {
            s.push_str("|cp1");
        }
        s
    };
    let edits = edits_of(args)?;
    let test_edits = edits_field(args, "test_edits")?;
    let full = crate::canon::get(args, "full_output")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false);
    let strict_skips = crate::canon::get(args, "strict_skips")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false);
    let background = crate::canon::get(args, "background")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false);
    // Block until the run ends, unless the caller asks for an early return
    // (waitSeconds, or background: true for waitSeconds 0).
    let wait_s = if background {
        Some(0.0)
    } else {
        crate::canon::get(args, "waitSeconds")
            .and_then(crate::canon::as_f64)
            .map(|s| s.max(0.0))
    };
    if background && !crate::jobs::enabled() {
        return Err(Failure::new("background_unavailable", "background jobs need the MCP server; this process exits after one call", "Drop background (the CLI waits for the result), or call verify_step through trammel mcp"));
    }
    let wait_s = wait_s.filter(|_| crate::jobs::enabled());
    let git_ref = match crate::canon::get(args, "ref").or_else(|| crate::canon::get(args, "commit"))
    {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => Some(name.clone()),
        Some(_) => {
            return Err(Failure::new(
                "bad_argument",
                "ref must be a string",
                "Pass ref as a branch, tag or commit id, e.g. \"HEAD\"",
            ))
        }
    };
    let link = plan_link(args)?;
    let mut held = held;
    if let Some((plan, step)) = link {
        let known = match held.as_deref_mut() {
            Some(store) => (store.get_plan(plan).is_some(), store.has_step(plan, step)),
            None => match Store::open_existing_shared(store_path).map_err(|e| {
                Failure::new("store", e, "Check that the store directory is readable")
            })? {
                Some(store) => (store.get_plan(plan).is_some(), store.has_step(plan, step)),
                None => (false, false),
            },
        };
        match known {
            (false, _) => {
                return Err(Failure::new(
                    "plan_not_found",
                    format!("plan {plan} was not found"),
                    "Call list_plans for valid plan ids",
                ))
            }
            (true, false) => {
                return Err(Failure::new(
                    "step_not_found",
                    format!("step {step} is not a step of plan {plan}"),
                    "step_id is the step `id` from get_plan or resume, not step_index",
                ))
            }
            _ => {}
        }
    }
    // Only work out a test command when it will run: a failed preflight
    // answers at once, and an explicit or configured command needs no
    // language detection.
    let test_cmd = if !harness::preflight_ok(&edits) {
        Vec::new()
    } else {
        match crate::canon::get(args, "test_cmd") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(crate::canon::as_str)
                .map(|s| s.to_string())
                .collect(),
            Some(Value::String(text)) => config::split_cmd(text),
            _ => analyze::default_test_cmd(
                &root,
                crate::canon::get(args, "language").and_then(crate::canon::as_str),
            ),
        }
    };
    let (timeout, note) = verify_timeout(args, &root);
    let rerun = crate::canon::get(args, "rerun")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false);
    let preflight_uncommitted = crate::canon::get(args, "preflight_uncommitted")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false);
    let is_verify_fix = crate::canon::get(args, "verify_fix")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false);

    if is_verify_fix {
        let base_ref = crate::canon::get(args, "base_ref")
            .and_then(crate::canon::as_str)
            .map(str::to_string)
            .or_else(|| git_ref.clone())
            .unwrap_or_else(|| "HEAD".to_string());
        let test_files = string_list(args, "test_files");
        let base_commit = crate::gitref::resolve(&root, &base_ref).map_err(|message| {
            Failure::new(
                "bad_ref",
                message,
                "Pass base_ref as a branch, tag or commit id (default HEAD) in this git repository",
            )
        })?;
        let mut combined_edits = test_edits.clone();
        combined_edits.extend(edits.clone());
        let patched_tree = crate::receipts::tree(&root, None, &combined_edits);
        let causal_tree = crate::receipts::Tree {
            id: format!("verify_fix:{base_commit}->{}", patched_tree.id),
            commit: patched_tree.commit.clone(),
            git_tree: patched_tree.git_tree.clone(),
            head: patched_tree.head.clone().or(Some(base_commit.clone())),
            dirty: patched_tree.dirty.clone(),
            label: format!(
                "verify_fix {} -> {}",
                &base_commit[..base_commit.len().min(12)],
                patched_tree.label
            ),
        };
        let command = test_cmd.join(" ");
        let (env, env_names) = crate::receipts::environment();
        let key =
            crate::receipts::key_with_salt(&causal_tree, &command, &env, strict_skips, &extra_salt);
        let identity = Identity {
            tree: causal_tree,
            command,
            env,
            env_names,
            key,
        };
        let vf_req = crate::verify_fix::VerifyFixRequest {
            root: root.clone(),
            base_ref,
            test_cmd: test_cmd.clone(),
            test_edits,
            fix_edits: edits.clone(),
            test_files,
            timeout,
            full_output: full,
            strict_skips,
            cancel: None,
            host_oracle: host_oracle.clone(),
            spec_lock_verify,
            spec_lock_manifest: spec_lock_manifest.clone(),
        };
        let mut verdict =
            crate::verify_fix::run(&vf_req).map_err(|r| Failure::new(r.code, r.message, r.hint))?;
        apply_commit_phase1(&root, commit_phase1_opts.as_ref(), &mut verdict)?;
        let req_for_settle = VerifyRequest {
            edits: combined_edits,
            full_output: full,
            git_ref: None,
            preflight_uncommitted: false,
            strict_skips,
            host_oracle,
            spec_lock_verify,
            spec_lock_manifest,
            ..VerifyRequest::new(root, test_cmd, timeout)
        };
        settle(
            held,
            store_path,
            link,
            Some(&identity),
            &mut verdict,
            &req_for_settle,
        );
        if let Some(note) = note {
            crate::canon::insert(&mut verdict, "timeout_note", Value::string(note));
        }
        return Ok(verdict);
    }

    let mut request = VerifyRequest {
        edits,
        full_output: full,
        git_ref,
        preflight_uncommitted,
        strict_skips,
        host_oracle,
        spec_lock_verify,
        spec_lock_manifest,
        ..VerifyRequest::new(root.clone(), test_cmd, timeout)
    };
    // The receipt key. A bad ref is left for `prepare` to report.
    let identity = if request.test_cmd.is_empty() || !harness::preflight_ok(&request.edits) {
        None
    } else {
        let commit = request
            .git_ref
            .as_ref()
            .map(|name| crate::gitref::resolve(&request.root, name).ok());
        match commit {
            Some(None) => None,
            commit => {
                let tree = crate::receipts::tree(
                    &request.root,
                    commit.flatten().as_deref(),
                    &request.edits,
                );
                let command = request.test_cmd.join(" ");
                let (env, env_names) = crate::receipts::environment();
                let key = crate::receipts::key_with_salt(
                    &tree,
                    &command,
                    &env,
                    strict_skips,
                    &extra_salt,
                );
                Some(Identity {
                    tree,
                    command,
                    env,
                    env_names,
                    key,
                })
            }
        }
    };
    // The same command on the same tree in the same environment ran before:
    // answer from its receipt. Bypass cache when commit_phase1 or live host-oracle
    // probes (service_addr, wire_capture_path, artifact_paths) are requested,
    // because those inspect live host/staging state outside the git tree hash.
    let bypass_cache =
        rerun || commit_phase1_opts.is_some() || request.host_oracle.needs_live_probe();
    if let (false, Some(identity)) = (bypass_cache, &identity) {
        let found = match held.as_deref_mut() {
            Some(store) => stored_answer(store, identity, &request.root, store_path, link),
            None if store_path.join("store").is_file() => Store::open_shared(store_path)
                .ok()
                .and_then(|store| stored_answer(&store, identity, &request.root, store_path, link)),
            None => None,
        };
        if let Some(mut reply) = found {
            if let Some((plan, step)) = link {
                settle(
                    held,
                    store_path,
                    Some((plan, step)),
                    None,
                    &mut reply,
                    &request,
                );
            }
            if let Some(note) = note {
                crate::canon::insert(&mut reply, "timeout_note", Value::string(note));
            }
            return Ok(reply);
        }
    }
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if wait_s.is_some() {
        if !crate::jobs::has_room() {
            return Err(too_many_jobs(format!(
                "{} verify jobs are already running",
                crate::jobs::MAX_RUNNING
            )));
        }
        request.cancel = Some(std::sync::Arc::clone(&cancel));
    }
    // The copy is made here, also for a job, so a bad ref or a copy too deep
    // for Windows is an error now rather than a job result.
    let stage = harness::prepare(&request).map_err(|r| Failure::new(r.code, r.message, r.hint))?;
    let mut reply = match wait_s {
        Some(wait) => {
            let store_path = store_path.to_path_buf();
            let job_root = root.clone();
            let job_cp1 = commit_phase1_opts.clone();
            let label = identity
                .as_ref()
                .map(|i| i.tree.label.clone())
                .unwrap_or_else(|| "the working tree".into());
            let started = crate::jobs::start(
                timeout.as_secs(),
                &request.test_cmd.join(" "),
                &label,
                cancel,
                move || {
                    let mut verdict = harness::finish(stage, &request);
                    if let Err(err) = apply_commit_phase1(&job_root, job_cp1.as_ref(), &mut verdict)
                    {
                        crate::canon::insert(
                            &mut verdict,
                            "commit_phase1",
                            crate::canon::obj(vec![
                                ("ok", Value::Bool(false)),
                                ("error", Value::string(err.code)),
                                ("message", Value::string(&err.message)),
                            ]),
                        );
                        mark_commit_phase1_failed(&mut verdict, err.code, &err.message);
                    }
                    settle(
                        None,
                        &store_path,
                        link,
                        identity.as_ref(),
                        &mut verdict,
                        &request,
                    );
                    verdict
                },
            )
            .map_err(too_many_jobs)?;
            let id = crate::canon::get(&started, "job_id")
                .and_then(crate::canon::as_str)
                .unwrap_or("")
                .to_string();
            if wait > 0.0 {
                crate::jobs::answer(&id, wait).unwrap_or(started)
            } else {
                started
            }
        }
        None => {
            let mut verdict = harness::finish(stage, &request);
            apply_commit_phase1(&root, commit_phase1_opts.as_ref(), &mut verdict)?;
            settle(
                held,
                store_path,
                link,
                identity.as_ref(),
                &mut verdict,
                &request,
            );
            verdict
        }
    };
    if let Some(note) = note {
        crate::canon::insert(&mut reply, "timeout_note", Value::string(note));
    }
    Ok(reply)
}

fn apply_commit_phase1(
    root: &Path,
    opts: Option<&crate::commit_gate::CommitPhase1Options>,
    verdict: &mut Value,
) -> Result<(), Failure> {
    let Some(c_opts) = opts else {
        return Ok(());
    };
    if crate::canon::get(verdict, "success").and_then(crate::canon::as_bool) != Some(true) {
        crate::canon::insert(
            verdict,
            "commit_phase1",
            crate::canon::obj(vec![
                ("ok", Value::Bool(false)),
                ("skipped", Value::Bool(true)),
                ("commit_executed", Value::Bool(false)),
                ("error", Value::string("verification_failed")),
                (
                    "reason",
                    Value::string("skipped commit_phase1 because verification failed"),
                ),
            ]),
        );
        return Ok(());
    }
    let gate = crate::commit_gate::verify_commit_phase1(root, c_opts)?;
    let gate_ok = crate::canon::get(&gate, "ok").and_then(crate::canon::as_bool) == Some(true);
    let gate_err = crate::canon::get(&gate, "error")
        .and_then(crate::canon::as_str)
        .unwrap_or("commit_phase1_failed")
        .to_string();
    let gate_detail = crate::canon::get(&gate, "message")
        .or_else(|| crate::canon::get(&gate, "reason"))
        .and_then(crate::canon::as_str)
        .unwrap_or("Phase 1 commit gate failed")
        .to_string();
    crate::canon::insert(verdict, "commit_phase1", gate);
    if !gate_ok {
        mark_commit_phase1_failed(verdict, &gate_err, &gate_detail);
    }
    Ok(())
}

fn mark_commit_phase1_failed(verdict: &mut Value, err_code: &str, detail: &str) {
    crate::canon::insert(verdict, "success", Value::Bool(false));
    crate::canon::insert(verdict, "status", Value::string("failed"));
    crate::canon::insert(verdict, "score", Value::Float(0.0));
    if crate::canon::get(verdict, "verify_fix_status").is_some()
        || crate::canon::get(verdict, "verify_fix").and_then(crate::canon::as_bool) == Some(true)
    {
        crate::canon::insert(
            verdict,
            "verify_fix_status",
            Value::string("COMMIT_PHASE1_FAILED"),
        );
    }
    crate::canon::insert(
        verdict,
        "summary",
        Value::string(format!("FAIL commit_phase1 ({err_code}): {detail}")),
    );
    if let Some(Value::Array(rows)) = crate::canon::get_mut(verdict, "tool_ledger") {
        rows.push(
            crate::ledger::LedgerEntry::new(
                "commit_phase1",
                crate::ledger::LedgerStatus::Fail,
                format!("{err_code}: {detail}"),
            )
            .value(),
        );
    }
}

/// The newest receipt with this key, as a reply, when it is an answer worth
/// giving again: a pass or a failure of the tests, not a timeout.
fn stored_answer(
    store: &Store,
    identity: &Identity,
    root: &Path,
    store_path: &Path,
    link: Option<(i64, i64)>,
) -> Option<Value> {
    let text = |v: &Value, k: &str| {
        crate::canon::get(v, k)
            .and_then(crate::canon::as_str)
            .map(str::to_string)
    };
    let row = store.receipts().into_iter().find(|row| {
        let key_ok = crate::canon::get(row, "receipt")
            .and_then(|r| text(r, "key"))
            .as_deref()
            == Some(identity.key.as_str());
        if !key_ok {
            return false;
        }
        match link {
            Some((want_plan, want_step)) => {
                crate::canon::get(row, "plan_id").and_then(crate::canon::as_i64) == Some(want_plan)
                    && crate::canon::get(row, "id").and_then(crate::canon::as_i64)
                        == Some(want_step)
            }
            None => true,
        }
    })?;
    let receipt = crate::canon::get(row, "receipt")?;
    if crate::canon::get(receipt, "timed_out").and_then(crate::canon::as_bool) == Some(true) {
        return None;
    }
    let verification = crate::canon::get(row, "verification")?;
    let passed =
        crate::canon::get(verification, "passed").and_then(crate::canon::as_bool) == Some(true);
    let at = crate::canon::get(verification, "at")
        .and_then(crate::canon::as_f64)
        .unwrap_or(0.0);
    let plan = crate::canon::get(row, "plan_id").and_then(crate::canon::as_i64)?;
    let step = crate::canon::get(row, "id").and_then(crate::canon::as_i64)?;
    let when = format!(
        "{} ({} ago)",
        crate::receipts::utc(at),
        crate::receipts::age(crate::receipts::now() - at)
    );
    let original = text(receipt, "summary").unwrap_or_default();
    let mut reply = crate::canon::obj(vec![
        ("success", Value::Bool(passed)),
        (
            "status",
            Value::string(if passed { "completed" } else { "failed" }),
        ),
        (
            "summary",
            Value::string(format!(
                "Stored answer, not run again (ran {when}): {original}. rerun: true runs it again"
            )),
        ),
        (
            "source",
            crate::canon::get(verification, "source")
                .cloned()
                .unwrap_or(Value::string("working_tree")),
        ),
    ]);
    for key in ["commit", "ref", "elapsed_s"] {
        if let Some(v) = crate::canon::get(verification, key) {
            crate::canon::insert(&mut reply, key, v.clone());
        }
    }
    if let Some(tests) = crate::canon::get(receipt, "failed_tests") {
        crate::canon::insert(&mut reply, "failed_tests", tests.clone());
    }
    for key in [
        "tool_ledger",
        "test_counts",
        "test_counts_note",
        "skipped",
        "skipped_tests",
        "skipped_more",
        "test_count_error",
        "verify_fix",
        "verify_fix_status",
        "pre_fix_phase",
        "post_fix_phase",
        "schema_version",
        "receipt_kind",
        "host_checks",
        "guest_summary_trusted_alone",
        "host_oracle_failed",
        "host_oracle_reasons",
        "spec_lock_verified",
        "spec_lock",
    ] {
        if let Some(v) = crate::canon::get(receipt, key) {
            crate::canon::insert(&mut reply, key, v.clone());
        }
    }
    let cached_git_tree = text(receipt, "git_tree")
        .filter(|t| crate::host_oracle::is_valid_git_oid(t))
        .or_else(|| identity.tree.git_tree.clone());
    let cached_commit = text(verification, "commit").or_else(|| identity.tree.commit.clone());
    crate::host_oracle::stamp_v2_receipt_fields(
        &mut reply,
        passed,
        cached_git_tree.as_deref(),
        cached_commit.as_deref(),
    );
    let evidence = crate::receipts::evidence(root, store_path, plan, step);
    crate::canon::insert(
        &mut reply,
        "receipt",
        receipt_ref(plan, step, &identity.tree.label, at),
    );
    crate::canon::insert(&mut reply, "receipt_id", Value::Int(step));
    crate::canon::insert(&mut reply, "evidence", Value::string(evidence.clone()));
    if passed {
        crate::canon::insert(
            &mut reply,
            "verified_line",
            Value::string(crate::receipts::verified_line(
                &identity.command,
                &identity.tree.label,
                crate::canon::get(receipt, "test_counts"),
                &evidence,
            )),
        );
    }
    crate::canon::insert(&mut reply, "stored", crate::canon::obj(vec![
        ("at", Value::Float(at)),
        ("ran", Value::string(when)),
        ("note", Value::string("The same command ran on this exact tree in this environment, so this is that run's outcome. Pass rerun: true to run it again (for a flaky test, or a change the tree cannot show, such as an installed tool).")),
    ]));
    Some(reply)
}

fn receipt_ref(plan: i64, step: i64, label: &str, at: f64) -> Value {
    crate::canon::obj(vec![
        ("id", Value::Int(step)),
        ("plan_id", Value::Int(plan)),
        ("tree", Value::string(label)),
        ("at", Value::Float(at)),
    ])
}

/// After a run: give the reply its `status` and `summary`, keep a receipt
/// (a run that was cancelled or never started keeps none), and store the
/// outcome on the plan step when linked. One store write for both.
fn settle(
    held: Option<&mut Store>,
    store_path: &Path,
    link: Option<(i64, i64)>,
    identity: Option<&Identity>,
    reply: &mut Value,
    request: &VerifyRequest,
) {
    let command = request.test_cmd.join(" ");
    let fresh = identity.is_some() && crate::canon::get(reply, "stored").is_none();
    if fresh {
        let label = identity
            .map(|i| i.tree.label.as_str())
            .unwrap_or("the working tree");
        if crate::canon::get(reply, "status").is_none() {
            crate::canon::insert(
                reply,
                "status",
                Value::string(crate::receipts::status_of(reply)),
            );
        }
        if crate::canon::get(reply, "summary").is_none() {
            crate::canon::insert(
                reply,
                "summary",
                Value::string(crate::receipts::summary(reply, &command, label)),
            );
        }
    } else if crate::canon::get(reply, "status").is_none() {
        crate::canon::insert(
            reply,
            "status",
            Value::string(crate::receipts::status_of(reply)),
        );
        crate::canon::insert(
            reply,
            "summary",
            Value::string(crate::receipts::summary(
                reply,
                &command,
                "the working tree",
            )),
        );
    }
    let ran = crate::canon::get(reply, "refused").is_none()
        && crate::canon::get(reply, "cancelled").and_then(crate::canon::as_bool) != Some(true)
        && crate::canon::get(reply, "copy").is_some();
    let reply_passed =
        crate::canon::get(reply, "success").and_then(crate::canon::as_bool) == Some(true);
    if crate::canon::get(reply, "host_checks").is_some()
        || crate::canon::get(reply, "verify_fix").and_then(crate::canon::as_bool) == Some(true)
    {
        let gt = identity.and_then(|i| i.tree.git_tree.as_deref());
        let gc = identity.and_then(|i| i.tree.commit.as_deref());
        crate::host_oracle::stamp_v2_receipt_fields(reply, reply_passed, gt, gc);
    }
    let keep = identity.filter(|_| fresh && ran);
    if keep.is_none() && link.is_none() {
        return;
    }
    let record = verification_record(reply, request, keep.and_then(|i| i.tree.commit.clone()));
    let work = |store: &mut Store, reply: &mut Value| {
        if let Some(identity) = keep {
            let passed =
                crate::canon::get(&record, "passed").and_then(crate::canon::as_bool) == Some(true);
            let mut receipt = crate::canon::obj(vec![
                ("tool", Value::string("trammel")),
                (
                    "schema_version",
                    Value::Int(crate::host_oracle::RECEIPT_SCHEMA_VERSION),
                ),
                ("role", Value::string("receipt")),
                (
                    "receipt_kind",
                    Value::string(crate::host_oracle::RECEIPT_KIND_HOST_ORACLE),
                ),
                ("passed", Value::Bool(passed)),
                ("guest_summary_trusted_alone", Value::Bool(false)),
                ("key", Value::string(identity.key.clone())),
                ("tree", Value::string(identity.tree.id.clone())),
                ("label", Value::string(identity.tree.label.clone())),
                ("command", Value::string(identity.command.clone())),
                ("env", Value::string(identity.env.clone())),
                (
                    "env_vars",
                    Value::Array(
                        identity
                            .env_names
                            .iter()
                            .cloned()
                            .map(Value::String)
                            .collect(),
                    ),
                ),
                (
                    "head",
                    identity
                        .tree
                        .head
                        .clone()
                        .map(Value::String)
                        .unwrap_or(Value::Null),
                ),
                (
                    "dirty",
                    identity
                        .tree
                        .dirty
                        .clone()
                        .map(Value::String)
                        .unwrap_or(Value::Null),
                ),
                (
                    "summary",
                    crate::canon::get(reply, "summary")
                        .cloned()
                        .unwrap_or(Value::string("")),
                ),
            ]);
            if let Some(gt) = identity.tree.git_tree.as_deref() {
                crate::canon::insert(&mut receipt, "git_tree", Value::string(gt));
            }
            if crate::canon::get(reply, "timed_out").and_then(crate::canon::as_bool) == Some(true) {
                crate::canon::insert(&mut receipt, "timed_out", Value::Bool(true));
            }
            if request.strict_skips {
                crate::canon::insert(&mut receipt, "strict_skips", Value::Bool(true));
            }
            if let Some(tests) = crate::canon::get(reply, "failed_tests") {
                crate::canon::insert(&mut receipt, "failed_tests", tests.clone());
            }
            for key in [
                "tool_ledger",
                "test_counts",
                "test_counts_note",
                "skipped",
                "skipped_tests",
                "skipped_more",
                "test_count_error",
                "verify_fix",
                "verify_fix_status",
                "pre_fix_phase",
                "post_fix_phase",
                "host_checks",
                "host_oracle_failed",
                "host_oracle_reasons",
                "spec_lock_verified",
                "spec_lock",
            ] {
                if let Some(v) = crate::canon::get(reply, key) {
                    crate::canon::insert(&mut receipt, key, v.clone());
                }
            }
            let description = format!(
                "{} {} on {}",
                if passed { "PASS" } else { "FAIL" },
                identity.command,
                identity.tree.label
            );
            let at = crate::canon::get(&record, "at")
                .and_then(crate::canon::as_f64)
                .unwrap_or(0.0);
            if let Some((plan, step)) = link {
                match store.record_verification_with_receipt(
                    plan,
                    step,
                    record.clone(),
                    Some(receipt),
                ) {
                    Some(status) => {
                        let evidence =
                            crate::receipts::evidence(&request.root, store_path, plan, step);
                        crate::canon::insert(
                            reply,
                            "receipt",
                            receipt_ref(plan, step, &identity.tree.label, at),
                        );
                        crate::canon::insert(reply, "receipt_id", Value::Int(step));
                        crate::canon::insert(
                            reply,
                            "evidence",
                            Value::string(evidence.clone()),
                        );
                        if passed {
                            crate::canon::insert(
                                reply,
                                "verified_line",
                                Value::string(crate::receipts::verified_line(
                                    &identity.command,
                                    &identity.tree.label,
                                    crate::canon::get(reply, "test_counts"),
                                    &evidence,
                                )),
                            );
                        }
                        crate::canon::insert(
                            reply,
                            "recorded",
                            crate::canon::obj(vec![
                                ("plan_id", Value::Int(plan)),
                                ("step_id", Value::Int(step)),
                                ("status", Value::string(status)),
                            ]),
                        );
                    }
                    None => crate::canon::insert(
                        reply,
                        "record_error",
                        Value::string(format!(
                            "step {step} of plan {plan} is gone; the outcome was not stored"
                        )),
                    ),
                }
                return;
            }
            let (plan, step) = store.add_receipt(&description, receipt, record.clone());
            let evidence = crate::receipts::evidence(&request.root, store_path, plan, step);
            crate::canon::insert(
                reply,
                "receipt",
                receipt_ref(plan, step, &identity.tree.label, at),
            );
            crate::canon::insert(reply, "receipt_id", Value::Int(step));
            crate::canon::insert(reply, "evidence", Value::string(evidence.clone()));
            if passed {
                crate::canon::insert(
                    reply,
                    "verified_line",
                    Value::string(crate::receipts::verified_line(
                        &identity.command,
                        &identity.tree.label,
                        crate::canon::get(reply, "test_counts"),
                        &evidence,
                    )),
                );
            }
        }
        if let Some((plan, step)) = link {
            match store.record_verification(plan, step, record.clone()) {
                Some(status) => crate::canon::insert(
                    reply,
                    "recorded",
                    crate::canon::obj(vec![
                        ("plan_id", Value::Int(plan)),
                        ("step_id", Value::Int(step)),
                        ("status", Value::string(status)),
                    ]),
                ),
                None => crate::canon::insert(
                    reply,
                    "record_error",
                    Value::string(format!(
                        "step {step} of plan {plan} is gone; the outcome was not stored"
                    )),
                ),
            }
        }
    };
    match held {
        Some(store) => work(store, reply),
        None => {
            if !Store::exists(store_path) {
                crate::gitref::ensure_store_excluded(&request.root, store_path);
            }
            match Store::open(store_path) {
                Ok(mut store) => {
                    work(&mut store, reply);
                    if let Err(err) = store.save() {
                        crate::canon::insert(
                            reply,
                            "record_error",
                            Value::string(format!("the outcome was not stored: {err}")),
                        );
                    }
                }
                Err(err) => crate::canon::insert(
                    reply,
                    "record_error",
                    Value::string(format!("the outcome was not stored: {err}")),
                ),
            }
        }
    }
}

/// find_receipt: did this command pass on this tree? Read-only: it runs
/// nothing and changes nothing.
fn find_receipt(args: &Value, fallback: &Path, store_path: &Path) -> Result<Value, Failure> {
    let root = arg_path(args, "project_root")
        .or_else(|| arg_path(args, "worktree_root"))
        .map(|p| {
            if p.is_absolute() {
                p
            } else {
                fallback.to_path_buf()
            }
        })
        .unwrap_or_else(|| fallback.to_path_buf());
    let limit = crate::canon::get(args, "limit")
        .and_then(crate::canon::as_i64)
        .unwrap_or(5)
        .clamp(1, 50) as usize;
    let command = match crate::canon::get(args, "test_cmd") {
        Some(Value::Array(items)) => Some(
            items
                .iter()
                .filter_map(crate::canon::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        Some(Value::String(text)) => Some(config::split_cmd(text).join(" ")),
        _ => None,
    }
    .filter(|c| !c.is_empty());
    let wanted_id = crate::canon::get(args, "receipt_id").and_then(crate::canon::as_i64);
    let git_ref = crate::canon::get(args, "ref")
        .or_else(|| crate::canon::get(args, "commit"))
        .and_then(crate::canon::as_str)
        .map(str::to_string);
    let tree = if wanted_id.is_some() {
        None
    } else {
        let commit = match &git_ref {
            Some(name) => Some(crate::gitref::resolve(&root, name).map_err(|message| Failure::new("bad_ref", message, "Pass ref as a branch, tag or commit id of the project's repository, or leave it out to ask about the working tree as it is now"))?),
            None => None,
        };
        Some(crate::receipts::tree(&root, commit.as_deref(), &[]))
    };
    let store =
        if store_path.join("store").is_file() {
            Some(Store::open_shared(store_path).map_err(|e| {
                Failure::new("store", e, "Check that the store directory is readable")
            })?)
        } else {
            None
        };
    let (env, _) = crate::receipts::environment();
    let text = |v: &Value, k: &str| {
        crate::canon::get(v, k)
            .and_then(crate::canon::as_str)
            .map(str::to_string)
    };
    let rows: Vec<Value> = store
        .as_ref()
        .map(|s| s.receipts().into_iter().cloned().collect())
        .unwrap_or_default();
    let hits: Vec<&Value> = rows
        .iter()
        .filter(|row| {
            let Some(receipt) = crate::canon::get(row, "receipt") else {
                return false;
            };
            if let Some(id) = wanted_id {
                return crate::canon::get(row, "id").and_then(crate::canon::as_i64) == Some(id);
            }
            let same_tree = tree
                .as_ref()
                .map(|t| text(receipt, "tree").as_deref() == Some(t.id.as_str()))
                .unwrap_or(true);
            same_tree
                && command
                    .as_ref()
                    .map(|c| text(receipt, "command").as_deref() == Some(c.as_str()))
                    .unwrap_or(true)
        })
        .take(limit)
        .collect();
    let now = crate::receipts::now();
    let listed: Vec<Value> = hits
        .iter()
        .map(|row| {
            let receipt = crate::canon::get(row, "receipt").unwrap();
            let verification = crate::canon::get(row, "verification")
                .cloned()
                .unwrap_or(Value::Object(vec![]));
            let at = crate::canon::get(&verification, "at")
                .and_then(crate::canon::as_f64)
                .unwrap_or(0.0);
            let plan = crate::canon::get(row, "plan_id")
                .and_then(crate::canon::as_i64)
                .unwrap_or(0);
            let step = crate::canon::get(row, "id")
                .and_then(crate::canon::as_i64)
                .unwrap_or(0);
            let passed = crate::canon::get(&verification, "passed").and_then(crate::canon::as_bool)
                == Some(true);
            let cmd_str = text(receipt, "command").unwrap_or_default();
            let label_str = text(receipt, "label").unwrap_or_default();
            let evidence = crate::receipts::evidence(&root, store_path, plan, step);
            let mut out = crate::canon::obj(vec![
                ("receipt_id", Value::Int(step)),
                ("passed", Value::Bool(passed)),
                ("command", Value::string(cmd_str.clone())),
                ("tree", Value::string(label_str.clone())),
                (
                    "ran",
                    Value::string(format!(
                        "{} ({} ago)",
                        crate::receipts::utc(at),
                        crate::receipts::age(now - at)
                    )),
                ),
                (
                    "same_environment",
                    Value::Bool(text(receipt, "env").as_deref() == Some(env.as_str())),
                ),
                ("evidence", Value::string(evidence.clone())),
            ]);
            if passed {
                crate::canon::insert(
                    &mut out,
                    "verified_line",
                    Value::string(crate::receipts::verified_line(
                        &cmd_str,
                        &label_str,
                        crate::canon::get(receipt, "test_counts"),
                        &evidence,
                    )),
                );
            }
            for key in ["commit", "elapsed_s", "excerpt"] {
                if let Some(v) = crate::canon::get(&verification, key) {
                    crate::canon::insert(&mut out, key, v.clone());
                }
            }
            for key in [
                "tool_ledger",
                "test_counts",
                "test_counts_note",
                "skipped",
                "skipped_tests",
                "skipped_more",
                "test_count_error",
                "verify_fix",
                "verify_fix_status",
                "schema_version",
                "receipt_kind",
                "host_checks",
                "guest_summary_trusted_alone",
                "spec_lock_verified",
            ] {
                if let Some(v) = crate::canon::get(receipt, key) {
                    crate::canon::insert(&mut out, key, v.clone());
                }
            }
            if crate::canon::get(receipt, "timed_out").and_then(crate::canon::as_bool) == Some(true)
            {
                crate::canon::insert(&mut out, "timed_out", Value::Bool(true));
            }
            out
        })
        .collect();
    let asked = command
        .as_ref()
        .map(|c| format!("`{c}`"))
        .unwrap_or_else(|| "any command".into());
    let place = match (&tree, wanted_id) {
        (_, Some(id)) => format!("receipt {id}"),
        (Some(t), None) => t.label.clone(),
        (None, None) => String::new(),
    };
    let mut reply = crate::canon::obj(vec![("found", Value::Int(listed.len() as i64))]);
    match listed.first() {
        Some(first) => {
            let passed =
                crate::canon::get(first, "passed").and_then(crate::canon::as_bool) == Some(true);
            let summary = format!(
                "{} {} on {}, ran {}",
                if passed { "PASS" } else { "FAIL" },
                text(first, "command")
                    .map(|c| format!("`{c}`"))
                    .unwrap_or_default(),
                text(first, "tree").unwrap_or_default(),
                text(first, "ran").unwrap_or_default()
            );
            crate::canon::insert(&mut reply, "summary", Value::string(summary));
            crate::canon::insert(&mut reply, "receipts", Value::Array(listed));
        }
        None => {
            crate::canon::insert(
                &mut reply,
                "summary",
                Value::string(format!(
                    "No receipt for {asked} on {place}: it has not been run there (by verify_step)"
                )),
            );
            crate::canon::insert(&mut reply, "receipts", Value::Array(vec![]));
            let mut call = vec![];
            if let Some(name) = &git_ref {
                call.push(format!("ref: {name:?}"));
            }
            if let Some(c) = &command {
                call.push(format!("test_cmd: {c:?}"));
            }
            let with = if call.is_empty() {
                String::new()
            } else {
                format!(" with {}", call.join(", "))
            };
            let next_call =
                format!("Call verify_step{with} to run it on a clean copy and keep a receipt");
            let why = if store.is_none() {
                format!(
                    "No store exists yet at {}; {next_call}.",
                    store_path.display()
                )
            } else {
                format!(
                    "Read {} receipt(s) from {}; none matched {asked} on {place}. {next_call}.",
                    rows.len(),
                    store_path.display()
                )
            };
            crate::canon::insert(&mut reply, "why_empty", Value::string(why));
            if wanted_id.is_none() {
                crate::canon::insert(&mut reply, "next", Value::string(next_call));
            }
        }
    }
    Ok(reply)
}

fn too_many_jobs(message: String) -> Failure {
    Failure::new(
        "too_many_jobs",
        message,
        "Wait for a job with job_status, or stop one with cancel_job",
    )
}

/// `plan_id` and `step_id` together, or neither.
fn plan_link(args: &Value) -> Result<Option<(i64, i64)>, Failure> {
    let plan = crate::canon::get(args, "plan_id").filter(|v| !matches!(v, Value::Null));
    let step = crate::canon::get(args, "step_id").filter(|v| !matches!(v, Value::Null));
    match (plan, step) {
        (None, None) => Ok(None),
        (Some(_), None) => Err(Failure::new("missing_argument", "step_id is required with plan_id", "Pass step_id (the step `id` from get_plan or resume) to store the outcome on that step, or leave out plan_id")),
        (None, Some(_)) => Err(Failure::new("missing_argument", "plan_id is required with step_id", "Pass plan_id (from start_plan or list_plans) with step_id, or leave out step_id")),
        (Some(p), Some(s)) => match (crate::canon::as_i64(p), crate::canon::as_i64(s)) {
            (Some(p), Some(s)) => Ok(Some((p, s))),
            _ => Err(Failure::new("bad_argument", "plan_id and step_id must be integers", "Pass the plan's id and the step's `id` from get_plan")),
        },
    }
}

/// Characters of a failure kept on a plan step.
const STEP_EXCERPT: usize = 300;

/// What a plan step keeps of a verify_step run: passed or not, the command,
/// what was verified (working tree or commit), when, and for a failure a
/// short excerpt. `exact` is the commit a working tree with no change
/// against HEAD is; a stored answer keeps the time it ran.
fn verification_record(reply: &Value, request: &VerifyRequest, exact: Option<String>) -> Value {
    let passed = crate::canon::get(reply, "success").and_then(crate::canon::as_bool) == Some(true);
    let commit = crate::canon::get(reply, "commit")
        .cloned()
        .or(exact.map(Value::String));
    let source = if request.git_ref.is_some() {
        "commit"
    } else {
        "working_tree"
    };
    let now = crate::canon::get(reply, "stored")
        .and_then(|s| crate::canon::get(s, "at"))
        .and_then(crate::canon::as_f64)
        .unwrap_or_else(crate::receipts::now);
    let mut out = crate::canon::obj(vec![
        ("passed", Value::Bool(passed)),
        ("command", Value::string(request.test_cmd.join(" "))),
        ("source", Value::string(source)),
        ("at", Value::Float(now)),
    ]);
    if let Some(commit) = commit {
        crate::canon::insert(&mut out, "commit", commit);
    }
    if let Some(name) = &request.git_ref {
        crate::canon::insert(&mut out, "ref", Value::string(name.clone()));
    }
    if let Some(elapsed) = crate::canon::get(reply, "elapsed_s") {
        crate::canon::insert(&mut out, "elapsed_s", elapsed.clone());
    }
    if !passed {
        crate::canon::insert(&mut out, "excerpt", Value::string(failure_excerpt(reply)));
    }
    if crate::canon::get(reply, "stored").is_some() {
        crate::canon::insert(&mut out, "stored", Value::Bool(true));
    }
    out
}

fn failure_excerpt(reply: &Value) -> String {
    let text = |key: &str| {
        crate::canon::get(reply, key)
            .and_then(crate::canon::as_str)
            .unwrap_or("")
            .to_string()
    };
    let cut = |line: String| {
        if line.chars().count() > STEP_EXCERPT {
            format!(
                "{}…",
                line.chars().take(STEP_EXCERPT - 1).collect::<String>()
            )
        } else {
            line
        }
    };
    if let Some(Value::Array(tests)) = crate::canon::get(reply, "failed_tests") {
        if let Some(first) = tests.first() {
            let name = crate::canon::get(first, "name")
                .and_then(crate::canon::as_str)
                .unwrap_or("");
            let excerpt = crate::canon::get(first, "excerpt")
                .and_then(crate::canon::as_str)
                .unwrap_or("");
            let more = tests.len() - 1
                + crate::canon::get(reply, "failed_tests_more")
                    .and_then(crate::canon::as_i64)
                    .unwrap_or(0)
                    .max(0) as usize;
            let tail = if more > 0 {
                format!(" (+{more} more failed)")
            } else {
                String::new()
            };
            return cut(format!("{name}: {}{tail}", excerpt.replace('\n', " | ")));
        }
    }
    if crate::canon::get(reply, "timed_out").and_then(crate::canon::as_bool) == Some(true) {
        return format!(
            "timed out after {}s",
            crate::canon::get(reply, "timeout_s")
                .and_then(crate::canon::as_i64)
                .unwrap_or(0)
        );
    }
    if let Some(Value::Array(issues)) =
        crate::canon::get(reply, "preflight").and_then(|p| crate::canon::get(p, "issues"))
    {
        if !issues.is_empty() {
            return cut(format!(
                "preflight: {}",
                issues
                    .iter()
                    .filter_map(crate::canon::as_str)
                    .collect::<Vec<_>>()
                    .join(" | ")
            ));
        }
    }
    crate::testfail::summary(
        &format!("{}\n{}", text("output"), text("trace")),
        STEP_EXCERPT,
    )
}

/// resume: the first step without a passing verify_step (and not passed or
/// skipped), so a later session knows where to pick up.
fn point_at_next(reply: &mut Value, plan: &Value) {
    let steps = crate::canon::get(plan, "steps")
        .and_then(crate::canon::as_array)
        .unwrap_or(&[]);
    match crate::store::next_unverified(steps) {
        Some(step) => {
            let next = pick(
                step,
                &[
                    "id",
                    "step_index",
                    "file",
                    "description",
                    "status",
                    "verification",
                ],
            );
            let id = crate::canon::get(step, "id")
                .and_then(crate::canon::as_i64)
                .unwrap_or(0);
            crate::canon::insert(reply, "next_step", next);
            crate::canon::insert(reply, "next", Value::string(format!("Work on step {id}, then verify_step with plan_id and step_id {id} to store the outcome on it")));
        }
        None => {
            crate::canon::insert(reply, "next_step", Value::Null);
            crate::canon::insert(reply, "next", Value::string("Every step has a passing verify_step or is passed or skipped; call complete_plan"));
        }
    }
}

/// verify_step for each step with content, in order. The whole call stays
/// within six hours: each step gets what is left of that budget at most.
fn verify_plan(
    args: &Value,
    fallback: &Path,
    store_path: &Path,
    store: Option<&mut Store>,
) -> Result<Value, Failure> {
    let id = required_i64(args, "plan_id")?;
    let Some(store) = store else {
        return Err(Failure::new(
            "plan_not_found",
            format!("plan {id} was not found"),
            "Call list_plans for valid plan ids",
        ));
    };
    let plan = store.get_plan(id).ok_or_else(|| {
        Failure::new(
            "plan_not_found",
            format!("plan {id} was not found"),
            "Call list_plans for valid plan ids",
        )
    })?;
    let steps = crate::canon::get(&plan, "steps")
        .and_then(crate::canon::as_array)
        .map(|items| items.to_vec())
        .unwrap_or_default();
    let root = arg_path(args, "project_root").unwrap_or_else(|| fallback.to_path_buf());
    let (per_step, _) = verify_timeout(args, &root);
    let budget = Duration::from_secs(harness::MAX_TIMEOUT_S);
    let started = std::time::Instant::now();
    let mut completed = 0i64;
    for step in &steps {
        let content = crate::canon::get(step, "content").and_then(crate::canon::as_str);
        let file = crate::canon::get(step, "file").and_then(crate::canon::as_str);
        if let (Some(file), Some(content)) = (file, content) {
            let left = budget.saturating_sub(started.elapsed());
            if left < Duration::from_secs(1) {
                return Ok(crate::canon::obj(vec![
                    ("success", Value::Bool(false)),
                    ("timed_out", Value::Bool(true)),
                    ("steps_completed", Value::Int(completed)),
                    ("hint", Value::string(format!("verify_plan stops after {}s in one call. Run verify_step for the remaining steps", harness::MAX_TIMEOUT_S))),
                ]));
            }
            let mut one = args.clone();
            crate::canon::insert(
                &mut one,
                "edits",
                Value::Array(vec![crate::canon::obj(vec![
                    ("path", Value::string(file)),
                    ("content", Value::string(content)),
                ])]),
            );
            crate::canon::insert(
                &mut one,
                "timeout_s",
                Value::Int(per_step.min(left).as_secs() as i64),
            );
            crate::canon::insert(&mut one, "background", Value::Bool(false));
            // Each step's outcome is stored on it, as verify_step does.
            if let Some(id) = crate::canon::get(step, "id").cloned() {
                crate::canon::insert(&mut one, "step_id", id);
            }
            let verdict = verify_step(&one, fallback, store_path, Some(&mut *store))?;
            if crate::canon::get(&verdict, "success").and_then(crate::canon::as_bool) != Some(true)
            {
                return Ok(crate::canon::obj(vec![
                    ("success", Value::Bool(false)),
                    ("steps_completed", Value::Int(completed)),
                    ("failed_step", step.clone()),
                    ("verdict", verdict),
                ]));
            }
        }
        completed += 1;
    }
    Ok(crate::canon::obj(vec![
        ("success", Value::Bool(true)),
        ("steps_completed", Value::Int(completed)),
    ]))
}

fn export_plan(args: &Value, root: &Path, store: Option<&mut Store>) -> Result<Value, Failure> {
    let id = required_i64(args, "plan_id")?;
    let Some(store) = store else {
        return Err(Failure::new(
            "plan_not_found",
            format!("plan {id} was not found"),
            "Call list_plans for valid plan ids",
        ));
    };
    let plan = store.get_plan(id).ok_or_else(|| {
        Failure::new(
            "plan_not_found",
            format!("plan {id} was not found"),
            "Call list_plans for valid plan ids",
        )
    })?;
    let doc = crate::export::from_plan(&plan);
    if let Some(path) = crate::canon::get(args, "path").and_then(crate::canon::as_str) {
        crate::export::write_confined_json(root, path, &doc)?;
    }
    Ok(doc)
}

fn merge(args: &Value, store: &mut Store) -> Result<Value, Failure> {
    let a = required_i64(args, "plan_a_id")?;
    let b = required_i64(args, "plan_b_id")?;
    let left = store.get_plan(a).ok_or_else(|| {
        Failure::new(
            "plan_not_found",
            format!("plan {a} was not found"),
            "Call list_plans for valid plan ids",
        )
    })?;
    let right = store.get_plan(b).ok_or_else(|| {
        Failure::new(
            "plan_not_found",
            format!("plan {b} was not found"),
            "Call list_plans for valid plan ids",
        )
    })?;
    let strategy = crate::canon::get(args, "strategy")
        .and_then(crate::canon::as_str)
        .unwrap_or("sequential");
    let mut steps = crate::canon::get(&left, "steps")
        .and_then(crate::canon::as_array)
        .map(|items| items.to_vec())
        .unwrap_or_default();
    let mut more = crate::canon::get(&right, "steps")
        .and_then(crate::canon::as_array)
        .map(|items| items.to_vec())
        .unwrap_or_default();
    if strategy == "interleave" {
        let mut mixed = Vec::new();
        let mut i = 0;
        while i < steps.len() || i < more.len() {
            if i < steps.len() {
                mixed.push(steps[i].clone());
            }
            if i < more.len() {
                mixed.push(more[i].clone());
            }
            i += 1;
        }
        steps = mixed;
    } else {
        steps.append(&mut more);
    }
    for (i, step) in steps.iter_mut().enumerate() {
        crate::canon::insert(step, "step_index", Value::Int(i as i64));
    }
    let goal = format!(
        "{} + {}",
        crate::canon::get(&left, "goal")
            .and_then(crate::canon::as_str)
            .unwrap_or(""),
        crate::canon::get(&right, "goal")
            .and_then(crate::canon::as_str)
            .unwrap_or("")
    );
    let merged = crate::canon::obj(vec![
        ("goal", Value::string(goal.clone())),
        ("steps", Value::Array(steps)),
        ("merge_strategy", Value::string(strategy)),
    ]);
    let id = store.create_plan(&goal, &merged);
    Ok(crate::canon::obj(vec![
        ("plan_id", Value::Int(id)),
        ("strategy", Value::string(strategy)),
    ]))
}

fn usage(store: &Store) -> Result<Value, Failure> {
    let n = store.usage_count();
    if n == 0 {
        return Ok(empty_usage());
    }
    Ok(crate::canon::obj(vec![
        ("enabled", Value::Bool(true)),
        ("events", Value::Int(n as i64)),
    ]))
}

fn empty_usage() -> Value {
    crate::canon::obj(vec![
        ("enabled", Value::Bool(false)),
        ("events", Value::Int(0)),
        ("hint", Value::string("Usage tracking is off. Set telemetry in .trammel.json or TRAMMEL_TELEMETRY=1. Events stay on this machine.")),
    ])
}

/// `edits` (or `test_edits`) as (path, content). A non-array, non-null value,
/// or an edit without a string path or whose content is not a string, is
/// refused: silently dropping edits or writing an empty file would pass or
/// fail the tests for a reason the caller cannot see.
fn edits_of(args: &Value) -> Result<Vec<(String, String)>, Failure> {
    edits_field(args, "edits")
}

fn edits_field(args: &Value, key: &str) -> Result<Vec<(String, String)>, Failure> {
    let items = match crate::canon::get(args, key) {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => {
            return Err(Failure::new(
                "bad_edit",
                format!("{key} must be an array of {{path, content}} objects"),
                format!("Pass {key} as a JSON array of {{path, content}} objects, e.g. [{{\"path\": \"...\", \"content\": \"...\"}}]"),
            ));
        }
    };
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let path = crate::canon::get(item, "path")
            .or_else(|| crate::canon::get(item, "file"))
            .and_then(crate::canon::as_str)
            .ok_or_else(|| {
                Failure::new(
                    "bad_edit",
                    format!("{key}[{i}] has no string path"),
                    "Each edit is {path, content} with path relative to project_root",
                )
            })?;
        let content = match crate::canon::get(item, "content") {
            None => "",
            Some(value) => crate::canon::as_str(value).ok_or_else(|| {
                Failure::new(
                    "bad_edit",
                    format!("{key}[{i}] ({path}): content is not a string"),
                    "Pass the whole new file text as a JSON string",
                )
            })?,
        };
        out.push((path.to_string(), content.to_string()));
    }
    Ok(out)
}

fn string_list(args: &Value, key: &str) -> Vec<String> {
    crate::canon::get(args, key)
        .and_then(crate::canon::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(crate::canon::as_str)
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn required_str(args: &Value, key: &str) -> Result<String, Failure> {
    crate::canon::get(args, key)
        .and_then(crate::canon::as_str)
        .map(|s| s.to_string())
        .ok_or_else(|| missing(key, "a string"))
}

fn required_i64(args: &Value, key: &str) -> Result<i64, Failure> {
    crate::canon::get(args, key)
        .and_then(crate::canon::as_i64)
        .ok_or_else(|| missing(key, "an integer"))
}

fn missing(key: &str, kind: &str) -> Failure {
    Failure::new(
        "missing_argument",
        format!("{key} is required"),
        format!("Pass {key} as {kind}; tools/list has the full inputSchema"),
    )
}

/// The store reports an unknown step as "step not found". Agents usually pass
/// `step_index` there, so say which number is wanted.
fn step_failure(message: String, code: &'static str, hint: &str) -> Failure {
    if message == "step not found" {
        return Failure::new(
            "step_not_found",
            message,
            "step_id is the step `id` from get_plan or available_steps, not step_index",
        );
    }
    Failure::new(code, message, hint)
}

fn arg_path(args: &Value, key: &str) -> Option<PathBuf> {
    crate::canon::get(args, key)
        .and_then(crate::canon::as_str)
        .map(PathBuf::from)
}

fn arg_root_checked(args: &Value, cwd: &Path) -> Result<PathBuf, Failure> {
    for key in ["project_root", "worktree_root"] {
        if let Some(val) = crate::canon::get(args, key).filter(|v| !matches!(v, Value::Null)) {
            match crate::canon::as_str(val) {
                Some(s) if !s.trim().is_empty() => {}
                _ => {
                    return Err(Failure::new(
                        "bad_argument",
                        format!("{key} must be a non-empty string path"),
                        "Pass a concrete repository path or omit the parameter",
                    ));
                }
            }
        }
    }
    let raw = arg_path(args, "project_root").or_else(|| arg_path(args, "worktree_root"));
    let allow_home = crate::canon::get(args, "allow_home_root")
        .and_then(crate::canon::as_bool)
        .unwrap_or(false);
    crate::compact_io::resolve_validated_root(raw.as_deref(), cwd, allow_home)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_surface_is_39_tools_including_section2_tools() {
        let names = all_names();
        assert_eq!(names.len(), 39, "{names:?}");
        assert!(names.contains(&"verify_plan"));
        assert!(names.contains(&"record_attempt"));
        assert!(names.contains(&"rollback_step"));
        assert!(names.contains(&"emit_seam_defect"));
        assert!(!names.contains(&"record_step"));
        assert!(!names.contains(&"create_plan"));
        assert_eq!(PRIMARY.len(), 16);
        assert!(
            PRIMARY.contains(&"find_receipt"),
            "a reviewer looks a receipt up from the default surface"
        );
        assert!(
            PRIMARY.contains(&"job_status") && PRIMARY.contains(&"cancel_job"),
            "a background verify needs its poll on the default surface"
        );
        assert!(names.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn summary_only_start_plan_still_saves_the_steps() {
        let dir = std::env::temp_dir().join(format!("trammel-summary-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("models.py"), "class Item:\n    pass\n").unwrap();
        std::fs::write(
            dir.join("store.py"),
            "from models import Item\n\nclass Store:\n    pass\n",
        )
        .unwrap();
        let store = dir.join(".trammel");
        let root = ("project_root", Value::string(dir.display().to_string()));
        let args = crate::canon::obj(vec![
            root.clone(),
            ("goal", Value::string("add stock to Item")),
            ("summary_only", Value::Bool(true)),
        ]);
        let reply = call("start_plan", &args, &dir, Some(&store), false).unwrap();
        let strategy = crate::canon::get(&reply, "strategy").unwrap();
        assert!(
            crate::canon::get(strategy, "steps").is_none(),
            "the reply stays a summary"
        );
        assert_eq!(
            crate::canon::get(strategy, "step_count").and_then(crate::canon::as_i64),
            Some(2)
        );
        let id = crate::canon::get(&reply, "plan_id").cloned().unwrap();
        let plan = call(
            "get_plan",
            &crate::canon::obj(vec![root, ("plan_id", id)]),
            &dir,
            Some(&store),
            false,
        )
        .unwrap();
        assert_eq!(
            crate::canon::get(&plan, "steps")
                .and_then(crate::canon::as_array)
                .map(|s| s.len()),
            Some(2)
        );
        // The reply has one list of steps, with depends_on as an array.
        assert!(crate::canon::get(&plan, "strategy")
            .and_then(|s| crate::canon::get(s, "steps"))
            .is_none());
        let second = &crate::canon::get(&plan, "steps")
            .and_then(crate::canon::as_array)
            .unwrap()[1];
        assert_eq!(
            crate::canon::stable(crate::canon::get(second, "depends_on").unwrap()),
            "[0]"
        );
        // A summary reply still lists each step's id and description.
        let listed = crate::canon::get(&reply, "steps")
            .and_then(crate::canon::as_array)
            .unwrap();
        assert_eq!(
            crate::canon::get(&listed[1], "id"),
            crate::canon::get(second, "id")
        );
        assert!(crate::canon::get(&listed[1], "description")
            .and_then(crate::canon::as_str)
            .is_some());
        // complete_plan still saves the full strategy as the recipe.
        let id = crate::canon::get(&plan, "id").cloned().unwrap();
        call(
            "complete_plan",
            &crate::canon::obj(vec![
                ("project_root", Value::string(dir.display().to_string())),
                ("plan_id", id),
            ]),
            &dir,
            Some(&store),
            false,
        )
        .unwrap();
        let recipe = call(
            "get_recipe",
            &crate::canon::obj(vec![
                ("project_root", Value::string(dir.display().to_string())),
                ("goal", Value::string("add stock to Item")),
                ("full", Value::Bool(true)),
            ]),
            &dir,
            Some(&store),
            false,
        )
        .unwrap();
        assert_eq!(
            crate::canon::get(&recipe, "strategy")
                .and_then(|s| crate::canon::get(s, "steps"))
                .and_then(crate::canon::as_array)
                .map(|s| s.len()),
            Some(2)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_replies_are_compact_unless_full_is_asked() {
        let dir = std::env::temp_dir().join(format!("trammel-compact-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("models.py"), "class Item:\n    pass\n").unwrap();
        std::fs::write(
            dir.join("store.py"),
            "from models import Item\n\nclass Store:\n    def add(self):\n        pass\n",
        )
        .unwrap();
        let store = dir.join(".trammel");
        let root = ("project_root", Value::string(dir.display().to_string()));
        let ask = |name: &str, extra: Vec<(&str, Value)>| {
            let mut fields = vec![root.clone()];
            fields.extend(extra);
            call(name, &crate::canon::obj(fields), &dir, Some(&store), false).unwrap()
        };
        let compact = ask(
            "start_plan",
            vec![("goal", Value::string("add stock to Item in store"))],
        );
        let text = crate::canon::stable(&compact);
        assert!(
            !text.contains("\"symbols\"")
                && !text.contains("\"dependency_graph\":")
                && text.contains("\"omitted\""),
            "{text}"
        );
        let step = &crate::canon::get(&compact, "strategy")
            .and_then(|s| crate::canon::get(s, "steps"))
            .and_then(crate::canon::as_array)
            .unwrap()[1];
        assert_eq!(
            crate::canon::stable(crate::canon::get(step, "depends_on").unwrap()),
            "[0]"
        );
        let full = ask(
            "decompose",
            vec![
                ("goal", Value::string("add stock to Item in store")),
                ("full", Value::Bool(true)),
            ],
        );
        assert!(crate::canon::get(&full, "dependency_graph").is_some());
        assert!(
            crate::canon::stable(&full).len()
                > crate::canon::stable(crate::canon::get(&compact, "strategy").unwrap()).len()
        );
        let id = crate::canon::get(&compact, "plan_id").cloned().unwrap();
        let plan = ask("get_plan", vec![("plan_id", id.clone())]);
        assert!(
            crate::canon::get(&plan, "strategy").is_none()
                && crate::canon::get(&plan, "notes").is_some()
        );
        assert!(!crate::canon::stable(&plan).contains("\"symbols\""));
        let plan_full = ask(
            "get_plan",
            vec![("plan_id", id.clone()), ("full", Value::Bool(true))],
        );
        assert!(crate::canon::get(&plan_full, "strategy").is_some());
        ask("complete_plan", vec![("plan_id", id)]);
        let recipe = ask(
            "get_recipe",
            vec![("goal", Value::string("add stock to Item in store"))],
        );
        assert_eq!(
            crate::canon::stable(crate::canon::get(&recipe, "files").unwrap()),
            r#"["models.py","store.py"]"#
        );
        assert!(crate::canon::get(&recipe, "strategy").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strict_greenfield_says_what_to_do() {
        let dir = std::env::temp_dir().join(format!("trammel-greenfield-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let args = crate::canon::obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("goal", Value::string("create a dashboard")),
            ("strict_greenfield", Value::Bool(true)),
        ]);
        let err = call("decompose", &args, &dir, Some(&dir.join(".trammel")), false).unwrap_err();
        assert_eq!(err.code, "decompose_rejected");
        assert!(
            !err.message.contains("scaffold") && !err.hint.contains("scaffold"),
            "{} / {}",
            err.message,
            err.hint
        );
        assert!(err.hint.contains("strict_greenfield to false"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_timeouts_come_from_the_call_then_config_and_are_capped() {
        let dir =
            std::env::temp_dir().join(format!("trammel-verify-timeout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let none = crate::canon::obj(vec![]);
        assert_eq!(
            verify_timeout(&none, &dir),
            (Duration::from_secs(harness::DEFAULT_TIMEOUT_S), None)
        );
        // A call that waits may run as long as a job: a gate build takes an hour.
        std::fs::write(dir.join(".trammel.json"), r#"{"verify_timeout_s": 5400}"#).unwrap();
        assert_eq!(
            verify_timeout(&none, &dir),
            (Duration::from_secs(5400), None)
        );
        std::fs::write(dir.join(".trammel.json"), r#"{"verify_timeout_s": 90000}"#).unwrap();
        let (secs, note) = verify_timeout(&none, &dir);
        assert_eq!(secs, Duration::from_secs(harness::MAX_TIMEOUT_S));
        assert!(note.unwrap().contains("six hours"));
        let asked = crate::canon::obj(vec![("timeout_s", Value::Int(45))]);
        assert_eq!(verify_timeout(&asked, &dir).0, Duration::from_secs(45));
        // The reply carries the limit it ran with, and the note when capped.
        let root = ("project_root", Value::string(dir.display().to_string()));
        let cmd = (
            "test_cmd",
            Value::Array(
                harness::no_op_cmd()
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            ),
        );
        let reply = call(
            "verify_step",
            &crate::canon::obj(vec![root.clone(), cmd.clone()]),
            &dir,
            Some(&dir.join(".trammel")),
            false,
        )
        .unwrap();
        assert_eq!(
            crate::canon::get(&reply, "timeout_s").and_then(crate::canon::as_i64),
            Some(harness::MAX_TIMEOUT_S as i64)
        );
        assert!(crate::canon::get(&reply, "timeout_note").is_some());
        // An edit whose content is not text is refused, not written empty.
        let bad = crate::canon::obj(vec![
            root.clone(),
            cmd.clone(),
            (
                "edits",
                Value::Array(vec![crate::canon::obj(vec![
                    ("path", Value::string("a.rs")),
                    (
                        "content",
                        crate::canon::obj(vec![("value", Value::string("fn main() {}"))]),
                    ),
                ])]),
            ),
        ]);
        let err = call("verify_step", &bad, &dir, None, false).unwrap_err();
        assert_eq!(err.code, "bad_edit");
        assert!(
            err.message.contains("a.rs") && err.message.contains("not a string"),
            "{}",
            err.message
        );
        // Outside the MCP server a background job could not outlive the call.
        if !crate::jobs::enabled() {
            let err = call(
                "verify_step",
                &crate::canon::obj(vec![root, cmd, ("background", Value::Bool(true))]),
                &dir,
                None,
                false,
            )
            .unwrap_err();
            assert_eq!(err.code, "background_unavailable");
            assert!(err.hint.contains("trammel mcp"));
        }
        crate::workspace::forget(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_files_argument_reaches_the_planner() {
        let dir = std::env::temp_dir().join(format!("trammel-files-arg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("pkg")).unwrap();
        std::fs::write(dir.join("pkg/models.py"), "class Item:\n    pass\n").unwrap();
        std::fs::write(
            dir.join("pkg/store.py"),
            "from pkg.models import Item\n\nclass Store:\n    pass\n",
        )
        .unwrap();
        std::fs::write(dir.join("pkg/other.py"), "def other():\n    return 1\n").unwrap();
        let args = crate::canon::obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("goal", Value::string("rework it")),
            ("files", Value::Array(vec![Value::string("pkg/store.py")])),
        ]);
        let reply = call("decompose", &args, &dir, Some(&dir.join(".trammel")), false).unwrap();
        let text = crate::canon::stable(&reply);
        assert!(text.contains(r#""named_files":["pkg/store.py"]"#), "{text}");
        assert!(
            text.contains(r#""role":"named""#) && text.contains(r#""role":"dependency""#),
            "{text}"
        );
        assert!(!text.contains("other.py"), "{text}");
        // Each step says what it makes an agent read, from the files on disk.
        let steps = crate::canon::get(&reply, "steps")
            .and_then(crate::canon::as_array)
            .unwrap();
        let store_step = steps
            .iter()
            .find(|s| {
                crate::canon::get(s, "file").and_then(crate::canon::as_str) == Some("pkg/store.py")
            })
            .unwrap();
        let read = crate::canon::get(store_step, "read").unwrap();
        let bytes = std::fs::metadata(dir.join("pkg/store.py")).unwrap().len() as i64;
        assert_eq!(
            crate::canon::get(read, "bytes").and_then(crate::canon::as_i64),
            Some(bytes),
            "{text}"
        );
        assert_eq!(
            crate::canon::get(read, "tokens").and_then(crate::canon::as_i64),
            Some((bytes + 3) / 4)
        );
        let models = std::fs::metadata(dir.join("pkg/models.py")).unwrap().len() as i64;
        assert_eq!(
            crate::canon::get(read, "with_deps_tokens").and_then(crate::canon::as_i64),
            Some((bytes + models + 3) / 4),
            "store.py depends on models.py: {text}"
        );
        let meta = crate::canon::get(&reply, "analysis_meta").unwrap();
        assert_eq!(
            crate::canon::get(meta, "read_tokens").and_then(crate::canon::as_i64),
            Some((bytes + models + 3) / 4),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_returns_without_relocking_the_store() {
        let dir = std::env::temp_dir().join(format!("trammel-status-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join("state");
        let args = crate::canon::obj(vec![(
            "project_root",
            Value::string(dir.display().to_string()),
        )]);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = call("status", &args, &dir, Some(&store), false);
            let _ = tx.send(result.is_ok());
        });
        match rx.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(true) => {}
            Ok(false) => panic!("status failed"),
            Err(_) => panic!("status deadlocked on the store lock"),
        }
        let _ = std::fs::remove_dir_all(
            std::env::temp_dir().join(format!("trammel-status-lock-{}", std::process::id())),
        );
    }
}

pub fn surface(name: &str) -> &'static str {
    if PRIMARY.contains(&name) {
        "primary"
    } else {
        "advanced"
    }
}

pub fn hints(name: &str) -> (bool, bool, bool, bool) {
    // Read-only means it changes nothing outside a rebuildable cache: not the
    // store, not a file, and it runs no command. export_plan writes `path`;
    // validate_recipes deletes recipes.
    let read_only = matches!(
        name,
        "job_status"
            | "decompose"
            | "explore"
            | "get_plan"
            | "resume"
            | "get_recipe"
            | "list_recipes"
            | "list_strategies"
            | "get_constraints"
            | "status"
            | "estimate"
            | "usage_stats"
            | "history"
            | "list_plans"
            | "failure_history"
            | "available_steps"
            | "find_receipt"
    );
    let _ = ProjectConfig::default();
    (read_only, !read_only, false, false)
}

#[cfg(test)]
mod hint_tests {
    #[test]
    fn tools_that_write_or_run_are_not_marked_read_only() {
        for name in [
            "export_plan",
            "validate_recipes",
            "verify_step",
            "verify_plan",
            "cancel_job",
            "start_plan",
            "add_note",
            "complete_plan",
            "prune_plans",
            "claim_step",
        ] {
            assert!(!super::hints(name).0, "{name} writes or runs something");
        }
        for name in [
            "get_plan",
            "resume",
            "status",
            "job_status",
            "find_receipt",
            "decompose",
        ] {
            assert!(super::hints(name).0, "{name} only reads");
        }
    }
}
