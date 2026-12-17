//! Failure records and 3-question stagnation checks.
//!
//! Tool handlers (`tool_record_attempt` and `tool_rollback_step`) live in
//! `crate::attempt_tools` and are re-exported here.

use crate::canon;
use crate::contract::Failure;
use crate::json::Value;

pub use crate::attempt_tools::{tool_record_attempt, tool_rollback_step};
pub use crate::snapshot::validate_rel_path;

pub const FAILURE_CLASSES: &[&str] = &[
    "deterministic_regression",
    "intermittent_flake",
    "mutation_survivor",
    "slo_regression",
    "harness_or_fixture_defect",
];

pub const NEXT_ROLES: &[&str] = &["builder", "runner", "debugger", "coordinator", "human"];

pub const MAX_CAPSULE_LINES: usize = 12;

/// Validated `<= 12`-line failure record.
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

/// Stagnation check result after a second failed attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagnationDecision {
    pub evaluated: bool,
    pub tripped: bool,
    pub action: &'static str,
    pub recommended_next_role: &'static str,
    pub reasons: Vec<String>,
}

/// Default `next_role` routing by failure class and attempt generation.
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
    /// Parse and validate a `FailureCapsule` from nested `capsule` or flat args.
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
                "brief_attribution_checked must be true: verify whether the failure came from the brief or instructions before recording a worker failure",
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
                "rendered FailureCapsule exceeded {MAX_CAPSULE_LINES}-line cap ({} lines)",
                yaml.lines().count()
            )));
        }
        Ok(capsule)
    }

    /// Render the flat YAML frontmatter block (`<= 12` lines).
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

/// Evaluate the 3-question stagnation check after a second failed attempt.
/// Trips whenever `gen_num >= 2` or `failed_count >= 2` and any of the 3
/// answers is `false` or omitted.
pub fn evaluate_stagnation(
    gen_num: u64,
    failed_count: usize,
    failure_class: &str,
    requested_next_role: &str,
    args: &Value,
) -> StagnationDecision {
    if gen_num < 2 && failed_count < 2 {
        return StagnationDecision {
            evaluated: false,
            tripped: false,
            action: "CONTINUE",
            recommended_next_role: default_next_role(failure_class, gen_num),
            reasons: Vec::new(),
        };
    }
    let reasons = missing_stagnation_checks(args);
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

pub(crate) fn missing_stagnation_checks(args: &Value) -> Vec<String> {
    let src = canon::get(args, "stagnation").unwrap_or(args);
    let ask = |k: &str| {
        canon::get(src, k)
            .or_else(|| canon::get(args, k))
            .and_then(canon::as_bool)
    };
    let mut reasons = Vec::new();
    if ask("state_advanced") != Some(true) {
        reasons.push(
            "state_advanced is false or omitted: verified on-disk state did not measurably advance"
                .into(),
        );
    }
    if ask("hypothesis_falsified") != Some(true) {
        reasons.push("hypothesis_falsified is false or omitted: no concrete causal hypothesis was empirically falsified".into());
    }
    if ask("structurally_different") != Some(true) {
        reasons.push("structurally_different is false or omitted: next attempt is not structurally different".into());
    }
    reasons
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

pub(crate) fn bad_capsule(msg: impl Into<String>) -> Failure {
    Failure::new(
        "invalid_capsule",
        msg.into(),
        "Provide a valid <=12-line FailureCapsule with attempt, failure_class, next_role, brief_attribution_checked: true, failing_command, error_signature, causal_fact, forbidden_dead_end, and guardrail",
    )
}
