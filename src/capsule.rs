//! Failure-Capsule Clean-Slate Reset, Path-Scoped Rollback & Stagnation Breaker
//! (`IDEA-08`, `PA-04`, Contract 4).
//!
//! First principles:
//! - Blindly retrying inside a failed conversation or running `git reset --hard`
//!   destroys unrelated dirty work and recycles stale context.
//! - Instead, Trammel snapshots files strictly inside a step's declared `files`,
//!   reverts ONLY tracked files inside that scope via `git --no-optional-locks
//!   restore --source=HEAD --staged --worktree -- <tracked>` and removes ONLY
//!   worker-created untracked files inside that scope via `std::fs::remove_file`.
//! - Failures are captured as a validated `<= 12`-line `FailureCapsule` carrying
//!   the exact 5-way `failure_class`, `next_role`, and mandatory
//!   `brief_attribution_checked: true` (`PA-04` `#15`).
//! - After a Gen 2 failure, a hard 3-Question Stagnation Circuit Breaker halts
//!   blind Gen 3 retries with `HALT_ESCALATE` unless all three answers are `true`.

use crate::canon;
use crate::contract::Failure;
use crate::hash::sha256_hex;
use crate::json::Value;
use crate::store::Store;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Stdio;

pub const FAILURE_CLASSES: &[&str] = &[
    "deterministic_regression",
    "intermittent_flake",
    "mutation_survivor",
    "slo_regression",
    "harness_or_fixture_defect",
];

pub const NEXT_ROLES: &[&str] = &["builder", "runner", "debugger", "coordinator", "human"];

pub const MAX_CAPSULE_LINES: usize = 12;

/// Validated Contract 4 `FailureCapsule`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailureCapsule {
    pub attempt: String,
    pub gen_num: u64,
    pub failure_class: String,
    pub next_role: String,
    pub brief_attribution_checked: bool,
    pub failing_command: String,
    pub error_signature: String,
    pub causal_fact: String,
    pub forbidden_dead_end: String,
    pub guardrail: String,
    pub target_scope: Vec<String>,
}

/// 3-Question Stagnation Circuit Breaker evaluation after Gen 2 failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagnationDecision {
    pub evaluated: bool,
    pub tripped: bool,
    pub action: &'static str,
    pub recommended_next_role: &'static str,
    pub reasons: Vec<String>,
}

/// Snapshot of declared files before or after a step attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopeSnapshot {
    pub declared_files: Vec<String>,
    pub tracked_in_head: Vec<String>,
    pub existing_untracked: Vec<String>,
    pub hashes: BTreeMap<String, String>,
}

/// Outcome of safe path-scoped rollback.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RollbackOutcome {
    pub dry_run: bool,
    pub declared_files: Vec<String>,
    pub restored_tracked: Vec<String>,
    pub removed_created: Vec<String>,
    pub preserved_pre_existing: Vec<String>,
}

/// Deterministic default `next_role` routing per Contract 4 (`PA-04`).
pub fn default_next_role(failure_class: &str, gen_num: u64) -> &'static str {
    match failure_class {
        "deterministic_regression" => {
            if gen_num >= 2 {
                "debugger"
            } else {
                "builder"
            }
        }
        "intermittent_flake" => {
            if gen_num >= 2 {
                "debugger"
            } else {
                "runner"
            }
        }
        "mutation_survivor" => "builder",
        "slo_regression" => "debugger",
        "harness_or_fixture_defect" => "coordinator",
        _ => "debugger",
    }
}

/// Parse `gen-<n>` (`n >= 1`) into its generation number.
pub fn parse_attempt_gen(attempt: &str) -> Result<u64, String> {
    let rest = attempt.strip_prefix("gen-").ok_or_else(|| {
        format!(
            "attempt {attempt:?} must match \"gen-<n>\" where n >= 1 (e.g. \"gen-1\", \"gen-2\")"
        )
    })?;
    if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!(
            "attempt {attempt:?} must match \"gen-<n>\" where n >= 1"
        ));
    }
    let n = rest
        .parse::<u64>()
        .map_err(|_| format!("attempt {attempt:?} has invalid generation number"))?;
    if n < 1 {
        return Err(format!("attempt {attempt:?} must have generation >= 1"));
    }
    Ok(n)
}

impl FailureCapsule {
    /// Parse and strictly validate a `FailureCapsule` from JSON (either nested
    /// under `capsule` or passed as flat fields on `args`).
    pub fn from_args(args: &Value) -> Result<FailureCapsule, Failure> {
        let src = canon::get(args, "capsule").unwrap_or(args);
        let field_str = |key: &str| -> Option<String> {
            canon::get(src, key)
                .or_else(|| canon::get(args, key))
                .and_then(canon::as_str)
                .map(str::to_string)
        };
        let attempt = field_str("attempt")
            .ok_or_else(|| bad_capsule("attempt is required (e.g. \"gen-1\", \"gen-2\")"))?;
        let gen_num = parse_attempt_gen(&attempt).map_err(bad_capsule)?;

        let failure_class =
            field_str("failure_class").ok_or_else(|| bad_capsule("failure_class is required"))?;
        if !FAILURE_CLASSES.contains(&failure_class.as_str()) {
            return Err(bad_capsule(format!(
                "failure_class {failure_class:?} must be one of {}",
                FAILURE_CLASSES.join(" | ")
            )));
        }

        let next_role = field_str("next_role").ok_or_else(|| {
            bad_capsule("next_role is required (builder | runner | debugger | coordinator | human)")
        })?;
        if !NEXT_ROLES.contains(&next_role.as_str()) {
            return Err(bad_capsule(format!(
                "next_role {next_role:?} must be one of {}",
                NEXT_ROLES.join(" | ")
            )));
        }

        let brief_checked = canon::get(src, "brief_attribution_checked")
            .or_else(|| canon::get(args, "brief_attribution_checked"))
            .and_then(canon::as_bool);
        if brief_checked != Some(true) {
            return Err(bad_capsule(
                "brief_attribution_checked must be true (PA-04 #15: verify coordinator/user brief attribution before recording worker failure)",
            ));
        }

        let failing_command = validate_line("failing_command", field_str("failing_command"), 240)?;
        let error_signature = validate_line("error_signature", field_str("error_signature"), 200)?;
        let causal_fact = validate_line("causal_fact", field_str("causal_fact"), 240)?;
        let forbidden_dead_end =
            validate_line("forbidden_dead_end", field_str("forbidden_dead_end"), 240)?;
        let guardrail = validate_line("guardrail", field_str("guardrail"), 240)?;

        let mut target_scope = Vec::new();
        if let Some(items) = canon::get(src, "target_scope")
            .or_else(|| canon::get(args, "target_scope"))
            .and_then(canon::as_array)
        {
            for item in items {
                let raw = canon::as_str(item).ok_or_else(|| {
                    bad_capsule("target_scope entries must be relative path strings")
                })?;
                target_scope.push(validate_rel_path(raw).map_err(bad_capsule)?);
            }
        }

        let capsule = FailureCapsule {
            attempt,
            gen_num,
            failure_class,
            next_role,
            brief_attribution_checked: true,
            failing_command,
            error_signature,
            causal_fact,
            forbidden_dead_end,
            guardrail,
            target_scope,
        };
        let yaml = capsule.render_yaml();
        if yaml.lines().count() > MAX_CAPSULE_LINES {
            return Err(bad_capsule(format!(
                "rendered FailureCapsule exceeded hard {MAX_CAPSULE_LINES}-line cap ({} lines)",
                yaml.lines().count()
            )));
        }
        Ok(capsule)
    }

    /// Render the Contract 4 flat YAML frontmatter block (`<= 12` lines).
    pub fn render_yaml(&self) -> String {
        let mut lines = vec![
            "---".to_string(),
            format!("attempt: {}", self.attempt),
            format!("failure_class: {}", self.failure_class),
            format!("next_role: {}", self.next_role),
            format!(
                "brief_attribution_checked: {}",
                self.brief_attribution_checked
            ),
            format!("failing_command: {}", yaml_quote(&self.failing_command)),
            format!("error_signature: {}", yaml_quote(&self.error_signature)),
            format!("causal_fact: {}", yaml_quote(&self.causal_fact)),
            format!(
                "forbidden_dead_end: {}",
                yaml_quote(&self.forbidden_dead_end)
            ),
            format!("guardrail: {}", yaml_quote(&self.guardrail)),
        ];
        if !self.target_scope.is_empty() {
            lines.push(format!("target_scope: [{}]", self.target_scope.join(", ")));
        }
        lines.push("---".to_string());
        lines.join("\n")
    }

    pub fn value(&self) -> Value {
        let mut fields = vec![
            ("attempt", Value::string(self.attempt.clone())),
            ("failure_class", Value::string(self.failure_class.clone())),
            ("next_role", Value::string(self.next_role.clone())),
            (
                "brief_attribution_checked",
                Value::Bool(self.brief_attribution_checked),
            ),
            (
                "failing_command",
                Value::string(self.failing_command.clone()),
            ),
            (
                "error_signature",
                Value::string(self.error_signature.clone()),
            ),
            ("causal_fact", Value::string(self.causal_fact.clone())),
            (
                "forbidden_dead_end",
                Value::string(self.forbidden_dead_end.clone()),
            ),
            ("guardrail", Value::string(self.guardrail.clone())),
        ];
        if !self.target_scope.is_empty() {
            fields.push((
                "target_scope",
                Value::Array(
                    self.target_scope
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            ));
        }
        canon::obj(fields)
    }
}

/// Evaluate the 3-Question Stagnation Circuit Breaker (Contract 4).
/// Trips whenever `gen_num >= 2` or `failed_attempts_including_current >= 2`
/// and ANY of the 3 answers is `false` or omitted.
pub fn evaluate_stagnation(
    gen_num: u64,
    failed_count: usize,
    failure_class: &str,
    requested_next_role: &str,
    args: &Value,
) -> StagnationDecision {
    let needs_gate = gen_num >= 2 || failed_count >= 2;
    if !needs_gate {
        return StagnationDecision {
            evaluated: false,
            tripped: false,
            action: "CONTINUE",
            recommended_next_role: default_next_role(failure_class, gen_num),
            reasons: Vec::new(),
        };
    }
    let src = canon::get(args, "stagnation").unwrap_or(args);
    let ask = |k: &str| {
        canon::get(src, k)
            .or_else(|| canon::get(args, k))
            .and_then(canon::as_bool)
    };
    let q1 = ask("state_advanced");
    let q2 = ask("hypothesis_falsified");
    let q3 = ask("structurally_different");
    let mut reasons = Vec::new();
    if q1 != Some(true) {
        reasons.push(
            "state_advanced is false or omitted: verified on-disk state did not measurably advance"
                .into(),
        );
    }
    if q2 != Some(true) {
        reasons.push("hypothesis_falsified is false or omitted: no concrete causal hypothesis was empirically falsified".into());
    }
    if q3 != Some(true) {
        reasons.push("structurally_different is false or omitted: next attempt is not structurally different".into());
    }
    if reasons.is_empty() {
        return StagnationDecision {
            evaluated: true,
            tripped: false,
            action: "ALLOW_NEXT_GEN",
            recommended_next_role: default_next_role(failure_class, gen_num),
            reasons,
        };
    }
    let escalate_role = if gen_num >= 3 || requested_next_role == "human" {
        "human"
    } else if failure_class == "harness_or_fixture_defect" || requested_next_role == "coordinator" {
        "coordinator"
    } else {
        "debugger"
    };
    StagnationDecision {
        evaluated: true,
        tripped: true,
        action: "HALT_ESCALATE",
        recommended_next_role: escalate_role,
        reasons,
    }
}

/// Validate a project-relative path staying strictly inside `project_root`.
pub fn validate_rel_path(raw: &str) -> Result<String, String> {
    if raw.contains('\n') || raw.contains('\r') || raw.trim().is_empty() {
        return Err(format!(
            "path {raw:?} must be a non-empty single-line relative path"
        ));
    }
    if Path::new(raw).is_absolute() || raw.contains(':') {
        return Err(format!("path {raw:?} must be relative to project_root"));
    }
    let slash = raw.replace('\\', "/");
    if slash.split('/').any(|seg| seg == ".." || seg == ".git") {
        return Err(format!(
            "path {raw:?} must stay inside project_root and never target .git"
        ));
    }
    let clean = crate::walk::norm_slash(&slash);
    if clean.is_empty() {
        return Err(format!("path {raw:?} normalized to an empty path"));
    }
    Ok(clean)
}

/// Snapshot tracked vs. pre-existing untracked files and content hashes strictly
/// inside `declared_files`. Uses `--no-optional-locks` + `GIT_OPTIONAL_LOCKS=0`.
pub fn snapshot_scope(root: &Path, declared_files: &[String]) -> Result<ScopeSnapshot, Failure> {
    let normalized = normalize_scope(declared_files)?;
    let in_head = git_head_files(root, &normalized);
    let mut tracked_in_head = Vec::new();
    let mut existing_untracked = Vec::new();
    let mut hashes = BTreeMap::new();
    for rel in &normalized {
        let abs = root.join(rel);
        if abs.is_file() {
            if let Ok(bytes) = fs::read(&abs) {
                hashes.insert(rel.clone(), sha256_hex(&bytes));
            }
            if !in_head.contains(rel) {
                existing_untracked.push(rel.clone());
            }
        }
        if in_head.contains(rel) {
            tracked_in_head.push(rel.clone());
        }
    }
    Ok(ScopeSnapshot {
        declared_files: normalized,
        tracked_in_head,
        existing_untracked,
        hashes,
    })
}

/// Safe path-scoped rollback strictly inside `declared_files`:
/// - Tracked `HEAD` files modified/staged during this attempt ->
///   `git --no-optional-locks restore --source=HEAD --staged --worktree -- <tracked...>`
/// - Newly created files inside `declared_files` (absent from `HEAD` and absent
///   from `pre_existing_untracked`) -> unstage if staged, then `fs::remove_file`
/// - Unrelated dirty/untracked files outside `declared_files` AND any
///   `pre_existing_untracked` files inside `declared_files` remain byte-identical.
/// - NEVER invokes `git reset --hard` or `git clean`.
pub fn rollback_paths(
    root: &Path,
    declared_files: &[String],
    pre_existing_untracked: &BTreeSet<String>,
    pre_hashes: Option<&BTreeMap<String, String>>,
    dry_run: bool,
) -> Result<RollbackOutcome, Failure> {
    let normalized = normalize_scope(declared_files)?;
    let in_head = git_head_files(root, &normalized);
    let head_dirty = git_changed_from_head(root, &normalized);
    let staged_index = git_index_files(root, &normalized);

    let mut tracked_to_restore = Vec::new();
    let mut created_to_remove = Vec::new();
    let mut staged_created = Vec::new();
    let mut preserved = Vec::new();

    for rel in &normalized {
        let abs = root.join(rel);
        if in_head.contains(rel) {
            let changed_vs_head = head_dirty.contains(rel) || !abs.is_file();
            if !changed_vs_head {
                continue;
            }
            // If a pre-attempt snapshot exists and this file's bytes did not change
            // during the attempt (already dirty beforehand), preserve it untouched.
            if let Some(pre) = pre_hashes {
                let now_hash = fs::read(&abs).ok().map(|b| sha256_hex(&b));
                if let (Some(before), Some(now)) = (pre.get(rel), now_hash.as_ref()) {
                    if before == now && !is_staged_diff(root, rel) {
                        preserved.push(rel.clone());
                        continue;
                    }
                }
            }
            tracked_to_restore.push(rel.clone());
        } else if abs.exists() || staged_index.contains(rel) {
            if pre_existing_untracked.contains(rel) {
                preserved.push(rel.clone());
            } else {
                if staged_index.contains(rel) {
                    staged_created.push(rel.clone());
                }
                if abs.is_file() {
                    created_to_remove.push(rel.clone());
                }
            }
        }
    }

    if !dry_run {
        if !tracked_to_restore.is_empty() {
            let mut cmd = crate::gitref::git_cmd(root);
            cmd.args(["restore", "--source=HEAD", "--staged", "--worktree", "--"]);
            for rel in &tracked_to_restore {
                cmd.arg(rel);
            }
            let out = cmd.output().map_err(|e| {
                Failure::new(
                    "git_restore",
                    format!("could not run git restore: {e}"),
                    "Check that git is installed",
                )
            })?;
            if !out.status.success() {
                return Err(Failure::new(
                    "git_restore",
                    format!("git restore failed: {}", String::from_utf8_lossy(&out.stderr).trim()),
                    "Verify the repository has a valid HEAD commit and declared files are valid paths",
                ));
            }
        }
        if !staged_created.is_empty() {
            let mut cmd = crate::gitref::git_cmd(root);
            cmd.args(["rm", "--cached", "-f", "--"]);
            for rel in &staged_created {
                cmd.arg(rel);
            }
            let _ = cmd.stderr(Stdio::null()).output();
        }
        for rel in &created_to_remove {
            let abs = root.join(rel);
            if abs.is_file() {
                fs::remove_file(&abs).map_err(|e| {
                    Failure::new(
                        "rollback_remove",
                        format!("could not remove worker-created file {rel}: {e}"),
                        "Check file permissions",
                    )
                })?;
            }
        }
    }

    Ok(RollbackOutcome {
        dry_run,
        declared_files: normalized,
        restored_tracked: tracked_to_restore,
        removed_created: created_to_remove,
        preserved_pre_existing: preserved,
    })
}

/// Handler for the `record_attempt` MCP/CLI tool.
pub fn tool_record_attempt(args: &Value, root: &Path, store: &mut Store) -> Result<Value, Failure> {
    let plan_id = req_i64(args, "plan_id")?;
    let step_id = req_i64(args, "step_id")?;
    ensure_plan_step(store, plan_id, step_id)?;

    let has_capsule_input = canon::get(args, "capsule").is_some()
        || canon::get(args, "failure_class").is_some()
        || canon::get(args, "failing_command").is_some();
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
        let attempt = canon::get(args, "attempt")
            .and_then(canon::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("gen-{}", prior.len() + 1));
        parse_attempt_gen(&attempt).map_err(bad_capsule)?;
        let snap = snapshot_scope(root, &declared)?;
        let record = canon::obj(vec![
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            ("attempt", Value::string(attempt.clone())),
            ("status", Value::string("running")),
            ("declared_files", str_array(&snap.declared_files)),
            ("pre_tracked", str_array(&snap.tracked_in_head)),
            (
                "pre_existing_untracked",
                str_array(&snap.existing_untracked),
            ),
            ("pre_hashes", hash_map_val(&snap.hashes)),
        ]);
        let attempt_id = store.add_attempt(record);
        return Ok(canon::obj(vec![
            ("attempt_id", Value::Int(attempt_id)),
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            ("attempt", Value::string(attempt)),
            ("phase", Value::string("start")),
            ("status", Value::string("running")),
            ("declared_files", str_array(&snap.declared_files)),
            ("pre_tracked", str_array(&snap.tracked_in_head)),
            (
                "pre_existing_untracked",
                str_array(&snap.existing_untracked),
            ),
        ]));
    }

    if phase == "pass" {
        let attempt = canon::get(args, "attempt")
            .and_then(canon::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| latest_attempt_label(&prior).unwrap_or_else(|| "gen-1".into()));
        let record = canon::obj(vec![
            ("plan_id", Value::Int(plan_id)),
            ("step_id", Value::Int(step_id)),
            ("attempt", Value::string(attempt.clone())),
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

    // phase == "fail": validate FailureCapsule, compute scope delta, evaluate Stagnation Breaker.
    let capsule = FailureCapsule::from_args(args)?;
    let (pre_untracked, pre_hashes) = latest_pre_snapshot(&prior);
    let post = snapshot_scope(root, &declared)?;
    let head_dirty = git_changed_from_head(root, &post.declared_files);
    let touched_tracked: Vec<String> = post
        .tracked_in_head
        .iter()
        .filter(|rel| head_dirty.contains(*rel) || !root.join(rel).is_file())
        .cloned()
        .collect();
    let created_untracked: Vec<String> = post
        .existing_untracked
        .iter()
        .filter(|rel| !pre_untracked.contains(*rel))
        .cloned()
        .collect();

    let prior_failed = prior
        .iter()
        .filter(|r| canon::get(r, "status").and_then(canon::as_str) == Some("failed"))
        .count();
    let decision = evaluate_stagnation(
        capsule.gen_num,
        prior_failed + 1,
        &capsule.failure_class,
        &capsule.next_role,
        args,
    );
    let yaml = capsule.render_yaml();
    let yaml_lines = yaml.lines().count() as i64;

    let mut rec = canon::obj(vec![
        ("plan_id", Value::Int(plan_id)),
        ("step_id", Value::Int(step_id)),
        ("attempt", Value::string(capsule.attempt.clone())),
        ("status", Value::string("failed")),
        ("declared_files", str_array(&post.declared_files)),
        (
            "pre_existing_untracked",
            str_array(&pre_untracked.iter().cloned().collect::<Vec<_>>()),
        ),
        ("touched_tracked", str_array(&touched_tracked)),
        ("created_untracked", str_array(&created_untracked)),
        ("capsule", capsule.value()),
        ("capsule_yaml", Value::string(yaml.clone())),
        ("capsule_lines", Value::Int(yaml_lines)),
        ("stagnation_tripped", Value::Bool(decision.tripped)),
        ("action", Value::string(decision.action)),
        (
            "recommended_next_role",
            Value::string(decision.recommended_next_role),
        ),
    ]);
    if let Some(hashes) = pre_hashes {
        canon::insert(&mut rec, "pre_hashes", hash_map_val(&hashes));
    }
    if !decision.reasons.is_empty() {
        canon::insert(&mut rec, "stagnation_reasons", str_array(&decision.reasons));
    }
    let attempt_id = store.add_attempt(rec);
    store.set_step_field(plan_id, step_id, "last_capsule", capsule.value());
    store.set_step_field(
        plan_id,
        step_id,
        "stagnation_tripped",
        Value::Bool(decision.tripped),
    );
    if decision.tripped {
        store.set_step_field(plan_id, step_id, "status", Value::string("failed"));
    }

    let mut reply = canon::obj(vec![
        ("attempt_id", Value::Int(attempt_id)),
        ("plan_id", Value::Int(plan_id)),
        ("step_id", Value::Int(step_id)),
        ("attempt", Value::string(capsule.attempt.clone())),
        ("phase", Value::string("fail")),
        ("status", Value::string("failed")),
        ("capsule", capsule.value()),
        ("capsule_yaml", Value::string(yaml)),
        ("capsule_lines", Value::Int(yaml_lines)),
        ("declared_files", str_array(&post.declared_files)),
        ("touched_tracked", str_array(&touched_tracked)),
        ("created_untracked", str_array(&created_untracked)),
        ("stagnation_evaluated", Value::Bool(decision.evaluated)),
        ("stagnation_tripped", Value::Bool(decision.tripped)),
        ("action", Value::string(decision.action)),
        (
            "recommended_next_role",
            Value::string(decision.recommended_next_role),
        ),
    ]);
    if !decision.reasons.is_empty() {
        canon::insert(
            &mut reply,
            "stagnation_reasons",
            str_array(&decision.reasons),
        );
    }
    Ok(reply)
}

/// Handler for the `rollback_step` MCP/CLI tool.
pub fn tool_rollback_step(args: &Value, root: &Path, store: &mut Store) -> Result<Value, Failure> {
    let plan_id = req_i64(args, "plan_id")?;
    let step_id = req_i64(args, "step_id")?;
    ensure_plan_step(store, plan_id, step_id)?;

    let declared = resolve_declared_files(args, store, plan_id, step_id)?;
    let dry_run = canon::get(args, "dry_run")
        .and_then(canon::as_bool)
        .unwrap_or(false);
    let prior = store.step_attempts(plan_id, step_id);
    let (pre_untracked, pre_hashes) = latest_pre_snapshot(&prior);

    // Optional atomic capsule recording when supplied directly to rollback_step.
    let has_capsule = canon::get(args, "capsule").is_some()
        || canon::get(args, "failure_class").is_some()
        || canon::get(args, "failing_command").is_some();
    let recorded = if has_capsule {
        let mut fail_args = args.clone();
        canon::insert(&mut fail_args, "phase", Value::string("fail"));
        Some(tool_record_attempt(&fail_args, root, store)?)
    } else {
        None
    };

    let outcome = rollback_paths(
        root,
        &declared,
        &pre_untracked,
        pre_hashes.as_ref(),
        dry_run,
    )?;
    if !dry_run {
        store.add_note(
            plan_id,
            &format!(
                "rollback_step step {step_id}: restored {} tracked, removed {} worker-created, preserved {} pre-existing",
                outcome.restored_tracked.len(),
                outcome.removed_created.len(),
                outcome.preserved_pre_existing.len()
            ),
            canon::get(args, "agent_id").and_then(canon::as_str),
            Some(step_id),
        );
    }

    let mut reply = canon::obj(vec![
        ("rolled_back", Value::Bool(!dry_run)),
        ("dry_run", Value::Bool(dry_run)),
        ("plan_id", Value::Int(plan_id)),
        ("step_id", Value::Int(step_id)),
        ("declared_files", str_array(&outcome.declared_files)),
        ("restored_tracked", str_array(&outcome.restored_tracked)),
        ("removed_created", str_array(&outcome.removed_created)),
        (
            "preserved_pre_existing",
            str_array(&outcome.preserved_pre_existing),
        ),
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
        return normalize_scope(&explicit);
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
            return normalize_scope(&prev);
        }
    }
    if !step_files.is_empty() {
        return normalize_scope(&step_files);
    }
    Err(Failure::new(
        "empty_scope",
        format!("step {step_id} has no declared files to snapshot or roll back"),
        "Pass files as an array of project-relative paths inside the step scope",
    ))
}

fn normalize_scope(files: &[String]) -> Result<Vec<String>, Failure> {
    if files.is_empty() {
        return Err(Failure::new(
            "empty_scope",
            "declared files list is empty",
            "Pass at least one project-relative file path",
        ));
    }
    let mut out = Vec::new();
    for raw in files {
        let clean = validate_rel_path(raw).map_err(|msg| {
            Failure::new(
                "bad_path",
                msg,
                "Use project-relative paths without .. or .git",
            )
        })?;
        if !out.contains(&clean) {
            out.push(clean);
        }
    }
    out.sort();
    Ok(out)
}

fn latest_attempt_label(prior: &[Value]) -> Option<String> {
    prior
        .last()
        .and_then(|r| canon::get(r, "attempt"))
        .and_then(canon::as_str)
        .map(String::from)
}

fn latest_pre_snapshot(prior: &[Value]) -> (BTreeSet<String>, Option<BTreeMap<String, String>>) {
    let Some(row) = prior.iter().rev().find(|r| {
        canon::get(r, "pre_hashes").is_some() || canon::get(r, "pre_existing_untracked").is_some()
    }) else {
        return (BTreeSet::new(), None);
    };
    let untracked: BTreeSet<String> = canon::get(row, "pre_existing_untracked")
        .and_then(canon::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(canon::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let hashes = canon::get(row, "pre_hashes").and_then(|v| match v {
        Value::Object(pairs) => {
            let mut map = BTreeMap::new();
            for (k, val) in pairs {
                if let Some(s) = canon::as_str(val) {
                    map.insert(k.clone(), s.to_string());
                }
            }
            Some(map)
        }
        _ => None,
    });
    (untracked, hashes)
}

fn git_head_files(root: &Path, scope: &[String]) -> BTreeSet<String> {
    let mut cmd = crate::gitref::git_cmd(root);
    cmd.args(["ls-tree", "-r", "--name-only", "-z", "HEAD", "--"]);
    for rel in scope {
        cmd.arg(rel);
    }
    let Ok(out) = cmd.stderr(Stdio::null()).output() else {
        return BTreeSet::new();
    };
    if !out.status.success() {
        return BTreeSet::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(crate::walk::norm_slash)
        .collect()
}

fn git_index_files(root: &Path, scope: &[String]) -> BTreeSet<String> {
    let mut cmd = crate::gitref::git_cmd(root);
    cmd.args(["ls-files", "-z", "--"]);
    for rel in scope {
        cmd.arg(rel);
    }
    let Ok(out) = cmd.stderr(Stdio::null()).output() else {
        return BTreeSet::new();
    };
    if !out.status.success() {
        return BTreeSet::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(crate::walk::norm_slash)
        .collect()
}

fn git_changed_from_head(root: &Path, scope: &[String]) -> BTreeSet<String> {
    let mut out_set = BTreeSet::new();
    for extra in [
        ["diff", "--name-only", "-z", "HEAD", "--"].as_slice(),
        ["diff", "--cached", "--name-only", "-z", "HEAD", "--"].as_slice(),
    ] {
        let mut cmd = crate::gitref::git_cmd(root);
        cmd.args(extra);
        for rel in scope {
            cmd.arg(rel);
        }
        if let Ok(out) = cmd.stderr(Stdio::null()).output() {
            if out.status.success() {
                for p in String::from_utf8_lossy(&out.stdout)
                    .split('\0')
                    .filter(|s| !s.is_empty())
                {
                    out_set.insert(crate::walk::norm_slash(p));
                }
            }
        }
    }
    out_set
}

fn is_staged_diff(root: &Path, rel: &str) -> bool {
    crate::gitref::git_cmd(root)
        .args(["diff", "--cached", "--quiet", "HEAD", "--", rel])
        .stderr(Stdio::null())
        .output()
        .map(|o| !o.status.success())
        .unwrap_or(false)
}

fn validate_line(field: &str, raw: Option<String>, max_chars: usize) -> Result<String, Failure> {
    let val = raw.ok_or_else(|| bad_capsule(format!("{field} is required")))?;
    if val.contains('\n') || val.contains('\r') {
        return Err(bad_capsule(format!(
            "{field} must be a single line (no embedded newlines)"
        )));
    }
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return Err(bad_capsule(format!("{field} must be non-empty")));
    }
    if trimmed.chars().count() > max_chars {
        return Err(bad_capsule(format!(
            "{field} exceeds {max_chars} chars ({})",
            trimmed.chars().count()
        )));
    }
    Ok(trimmed.to_string())
}

fn yaml_quote(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn bad_capsule(msg: impl Into<String>) -> Failure {
    Failure::new(
        "invalid_capsule",
        msg.into(),
        "Provide a valid <=12-line FailureCapsule with attempt, failure_class, next_role, brief_attribution_checked: true, failing_command, error_signature, causal_fact, forbidden_dead_end, and guardrail",
    )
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

fn str_array(items: &[String]) -> Value {
    Value::Array(items.iter().cloned().map(Value::String).collect())
}

fn hash_map_val(map: &BTreeMap<String, String>) -> Value {
    Value::Object(
        map.iter()
            .map(|(k, v)| (k.clone(), Value::string(v.clone())))
            .collect(),
    )
}
