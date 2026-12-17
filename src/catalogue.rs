//! What `tools/list` tells a model: one line on when to call each tool and the
//! arguments its handler in `src/tools.rs` reads, as JSON Schema.

use crate::canon::obj;
use crate::json::Value;

/// `(name, type, required, description)`. Types: `string`, `integer`,
/// `boolean`, `object`, `string[]`, `object[]`, `edits`, `steps`, `cmd`, or
/// `a|b|c` for a string enum.
type Param = (&'static str, &'static str, bool, &'static str);

const ROOT: Param = (
    "project_root",
    "string",
    false,
    "Project or worktree directory. Default: the server's working directory.",
);

const PLAN: &[Param] = &[
    ("goal", "string", true, "What to change, in plain words. Name the files when you know them (paths, file names such as game.rs, `module` names, crate::paths): the plan starts from those. A path that does not exist yet is a create step when the goal creates something (\"a.py uses b.py\" orders them)."),
    ("files", "string[]", false, "Files to plan from, relative to project_root (new ones too). Added to the files the goal names."),
    ("scope", "string", false, "Subdirectory to analyze, relative to project_root."),
    ("language", "string", false, "Override detection: python, typescript, javascript, go, rust, cpp, c, java, kotlin, csharp, ruby, php, swift, dart, zig."),
    ("focus_keywords", "string[]", false, "Extra words that mark files as relevant."),
    ("focus_globs", "string[]", false, "Only plan files matching these globs, e.g. src/api/**."),
    ("relevant_only", "boolean", false, "Order steps by goal relevance instead of dependency order."),
    ("summary_only", "boolean", false, "Return file list and counts, not full steps."),
    ("max_steps", "integer", false, "Cap the number of steps returned."),
    ("max_files", "integer", false, "Cap analyzed files (at most 15 unless expand_repo is false)."),
    ("expand_repo", "boolean", false, "Default true: cap a whole-repo plan at the 15 most goal-relevant files. false lifts the cap."),
    ("num_beams", "integer", false, "Beam count for explore, 3 to 12. Default 3."),
    ("strict_greenfield", "boolean", false, "Reject create-only goals that name no file paths."),
    ("suppress_creation_hints", "boolean", false, "Omit creation_hints from the result."),
];

const FULL: Param = ("full", "boolean", false, "Return every field (symbols, rationale, dependency graph, analysis details). Default false: a compact reply.");

const PLAN_ID: Param = (
    "plan_id",
    "integer",
    true,
    "Plan id from start_plan or list_plans.",
);
const STEP_ID: Param = (
    "step_id",
    "integer",
    true,
    "The step's `id` from start_plan, get_plan or available_steps (not step_index).",
);
const AGENT_ID: Param = (
    "agent_id",
    "string",
    true,
    "Stable name for the calling agent, e.g. its session or role.",
);

const VERIFY: &[Param] = &[
    ("test_cmd", "cmd", false, "Test command as a string or argv array. Default: .trammel.json test_cmd, else the language default (python -m unittest, cargo test, npm test, go test ./...)."),
    ("language", "string", false, "Override language detection for the default test command."),
    ("full_output", "boolean", false, "Return the whole test output instead of 4 KB head and tail."),
    ("timeout_s", "number", false, "Seconds the test command may run before it and every process it started are stopped. Default: verify_timeout_s in .trammel.json, else 300; at most 21600."),
    ("ref", "string", false, "Verify a clean checkout of this commit (branch, tag, id, e.g. HEAD) instead of the working tree: tracked files only, line endings as a fresh checkout makes them. Your index and worktrees are not touched."),
    ("strict_skips", "boolean", false, "When true, fail the run if any test is skipped or ignored. Default false: skipped tests are reported in skipped/skipped_tests without failing a pass."),
];

struct Tool {
    name: &'static str,
    description: &'static str,
    params: &'static [Param],
    extra: &'static [&'static [Param]],
}

const TOOLS: &[Tool] = &[
    Tool { name: "start_plan", description: "Plan a change that spans several files and save it. Use it when the files must change in dependency order, or when another agent or a later session will continue the work (get_plan, add_note). Skip it for a one- or two-file edit you can make now. Name the files in the goal or pass files: the plan starts from them, adds a few direct dependencies, dependents and tests ranked below them, and lists code before tests, each step with a role. Without named files it ranks the whole repo by goal words (15 files). Returns plan_id and each step's id.",
        params: &[("persist", "boolean", false, "Default true. false returns the plan without saving it."), ("strategy", "string", false, "Strategy name to record on the saved plan."), ("seam_contracts", "object[]", false, "Frozen seam contract refs [{seam_id, contract_ref, wave, files}] attached to matching steps."), FULL], extra: &[PLAN] },
    Tool { name: "decompose", description: "Plan a change without saving it: which files it touches and in what order (dependencies first, tests last), with goal relevance and each file's role (named, dependency, dependent, test). Each step's read.tokens says how much it makes an agent read, so you can slice work for a builder by reading cost. Read-only. Same options as start_plan. Not worth it for a single-file fix. full: true adds symbols and the import graph.",
        params: &[FULL], extra: &[PLAN] },
    Tool { name: "explore", description: "Plan a change and return num_beams alternative step orderings (bottom_up, top_down, ...). Read-only.",
        params: &[], extra: &[PLAN] },
    Tool { name: "get_plan", description: "Load a saved plan with its steps, step status, claims, each step's last verify_step outcome (verification) and handoff notes. Use it to pick up work another agent or session left.",
        params: &[PLAN_ID, FULL], extra: &[] },
    Tool { name: "resume", description: "get_plan plus next_step: the first step with no passing verify_step (and not passed or skipped). Use it to continue a plan after a context summary or a handoff.",
        params: &[PLAN_ID, FULL], extra: &[] },
    Tool { name: "history", description: "Beam outcomes recorded for a plan by the goal command (`trammel GOAL`): variant, steps completed, success, failure reason.",
        params: &[PLAN_ID], extra: &[] },
    Tool { name: "add_note", description: "Leave a free-text note on a plan for whoever picks it up next: what you did, what is left, what to watch out for. get_plan and resume return the notes.",
        params: &[PLAN_ID, ("text", "string", true, "The note, a few sentences."), ("agent_id", "string", false, "Who wrote it."), ("step_id", "integer", false, "The step `id` it is about.")], extra: &[] },
    Tool { name: "list_plans", description: "List saved plans newest first (id, goal, status, step counts, times), optionally by status.",
        params: &[("status", "pending|running|completed|failed", false, "Only plans with this status.")], extra: &[] },
    Tool { name: "update_plan_status", description: "Set a plan's status, e.g. failed when abandoning it.",
        params: &[PLAN_ID, ("status", "pending|running|completed|failed", true, "New status.")], extra: &[] },
    Tool { name: "complete_plan", description: "Close a plan as completed (or failed) and save its strategy as a recipe for similar goals. verify: true runs the tests first (the plan stays open if they fail); note adds a handoff note.",
        params: &[PLAN_ID, ("outcome", "boolean", false, "Default true. false records a failure."), ("verify", "boolean", false, "Run verify_step first; test_cmd, ref and timeout_s as there."), ("note", "string", false, "Handoff note: what was done, what is left."), ("test_cmd", "cmd", false, "For verify."), ("ref", "string", false, "For verify, e.g. HEAD.")], extra: &[] },
    Tool { name: "merge_plans", description: "Save a new plan whose steps are plan A's then plan B's (or interleaved).",
        params: &[("plan_a_id", "integer", true, "First plan id."), ("plan_b_id", "integer", true, "Second plan id."), ("strategy", "sequential|interleave", false, "Default sequential.")], extra: &[] },
    Tool { name: "export_plan", description: "Return a saved plan as a trammel.plan document (steps with their id and last verification), and write it to path when given.",
        params: &[PLAN_ID, ("path", "string", false, "File to write the JSON to.")], extra: &[] },
    Tool { name: "verify_step", description: "Run tests on a commit (ref: \"HEAD\") or working tree in a clean copy—no plan or prior store setup needed (creates the store on first run, including for linked worktrees). Keeps a receipt and returns receipt_id, evidence, and verified_line (ready to paste under `verified:` in a hand-back). Parses test_counts (failing on 0 executed tests; skipped tests pass unless strict_skips: true, with up to 10 names in skipped_tests; non-runner output uses exit code and says \"no test counts recognised\"). verify_fix: true proves a failing test on base_ref turns green after the fix (base build errors report \"the base could not be built\"). Repeats on the same tree and command answer from the stored receipt unless rerun: true.",
        params: &[("worktree_root", "string", false, "Alias for project_root when verifying a named or linked worktree."), ("edits", "edits", false, "Files to write in the copy: [{path, content}], content is the whole new file."), ("waitSeconds", "number", false, "Return after this many seconds with a job_id if the run has not ended; job_status then waits for it. Default: wait until it ends."), ("background", "boolean", false, "Same as waitSeconds: 0."), ("plan_id", "integer", false, "With step_id: store the outcome on that plan step; a pass marks it passed."), ("step_id", "integer", false, "The step `id` from start_plan, get_plan or resume (not step_index). Needs plan_id."), ("rerun", "boolean", false, "Run even when a receipt for this exact tree and command exists."), ("verify_fix", "boolean", false, "Run two-phase fix verification: requires a failing test on base_ref then a pass on the patched tree; rejects passing base tests and base build errors."), ("base_ref", "string", false, "Clean base commit ref for verify_fix phase 1. Default: ref or HEAD."), ("test_edits", "edits", false, "Regression test edits applied in both verify_fix phases."), ("test_files", "string[]", false, "Working-tree test paths overlaid onto base_ref during verify_fix phase 1."), ("preflight_uncommitted", "boolean", false, "Refuse to run inside a detached-HEAD worktree or with ref set during uncommitted-diff preflight.")], extra: &[VERIFY] },
    Tool { name: "record_attempt", description: "Save pre-attempt file bytes and git index entries before an attempt starts (phase: \"start\"), close the snapshot on pass, or record a <=12-line FailureCapsule on fail. After a second failure, stops the next phase: \"start\" until all three progress checks (state_advanced, hypothesis_falsified, structurally_different) are answered true.",
        params: &[PLAN_ID, STEP_ID, ("phase", "start|pass|fail", false, "Attempt phase. Defaults to fail when capsule fields are given, else start."), ("attempt", "string", false, "Generation label matching gen-N, e.g. gen-1 or gen-2."), ("files", "string[]", false, "Declared step files relative to project_root. Default: step's planned file."), ("capsule", "object", false, "Structured FailureCapsule object with attempt, failure_class, next_role, brief_attribution_checked, failing_command, error_signature, causal_fact, forbidden_dead_end, guardrail and optional target_scope."), ("failure_class", "deterministic_regression|intermittent_flake|mutation_survivor|slo_regression|harness_or_fixture_defect", false, "5-way failure classification."), ("next_role", "builder|runner|debugger|coordinator|human", false, "Next role for recovery."), ("brief_attribution_checked", "boolean", false, "Must be true before recording a worker failure."), ("failing_command", "string", false, "Single-line failing command, up to 240 chars."), ("error_signature", "string", false, "Single-line normalized error, up to 200 chars."), ("causal_fact", "string", false, "Single-line observed root cause, up to 240 chars."), ("forbidden_dead_end", "string", false, "Single-line disallowed retry shortcut, up to 240 chars."), ("guardrail", "string", false, "Single-line invariant the next generation must uphold, up to 240 chars."), ("target_scope", "string[]", false, "Project-relative paths scoped by the capsule."), ("stagnation", "object", false, "Three progress checks {state_advanced, hypothesis_falsified, structurally_different} required to continue after a second failure."), ("state_advanced", "boolean", false, "Did verified on-disk state measurably advance?"), ("hypothesis_falsified", "boolean", false, "Was a causal hypothesis empirically falsified?"), ("structurally_different", "boolean", false, "Is the next attempt structurally different?")], extra: &[] },
    Tool { name: "rollback_step", description: "Restore only files changed during an attempt back to their exact pre-attempt bytes saved by record_attempt (phase: \"start\"), restore their git index entries, and delete only files created during the attempt. Pre-existing dirty and untracked files are never destroyed; with no open start snapshot, changes nothing and explains how to take one.",
        params: &[PLAN_ID, STEP_ID, ("files", "string[]", false, "Declared step files relative to project_root to roll back. Default: files in the open start snapshot."), ("dry_run", "boolean", false, "Preview paths that would be restored or removed without touching disk."), ("agent_id", "string", false, "Agent recording the rollback note."), ("capsule", "object", false, "Optional FailureCapsule to validate and record atomically with rollback."), ("stagnation", "object", false, "Optional three progress checks when recording a Gen 2 failure capsule.")], extra: &[] },
    Tool { name: "emit_seam_defect", description: "Emit a cross-wave SEAM_DEFECT_SIGNAL against a frozen seam contract, reopening affected upstream steps when reopen_count <= 1 and transitioning to HALT_ESCALATE on a second signal for the same seam_id.",
        params: &[PLAN_ID, ("seam_id", "string", true, "Identifier of the frozen seam contract."), ("reporter_agent", "string", true, "Agent reporting the seam conflict."), ("reporter_wave", "string", true, "Downstream wave label, e.g. wave-2."), ("conflicting_clause", "string", true, "Exact frozen contract clause that conflicted."), ("empirical_evidence", "string", true, "Observed file:line or failing proof of the conflict."), ("proposed_contract_delta", "string", true, "Proposed update to resolve the seam contract."), ("affected_paths", "string[]", true, "Project-relative upstream paths affected by the seam defect."), ("upstream_step_ids", "integer[]", false, "Explicit upstream step ids to reopen; default matches affected_paths and seam_refs.")], extra: &[] },
    Tool { name: "find_receipt", description: "Did suite X pass on commit Y? Look up verify_step receipts without running anything: by ref (a commit; default the working tree as it is now) and test_cmd, or by receipt_id. Each receipt says passed or failed, when it ran, whether this environment matches, its evidence pointer, and verified_line when passed.",
        params: &[("worktree_root", "string", false, "Alias for project_root when looking up receipts for a named worktree."), ("ref", "string", false, "Commit, branch or tag. Default: the working tree as it is now."), ("test_cmd", "cmd", false, "Only receipts of this command. Default: any command."), ("receipt_id", "integer", false, "One receipt by its id (receipt_id or receipt.id in a verify_step reply)."), ("limit", "integer", false, "Default 5.")], extra: &[] },
    Tool { name: "job_status", description: "Wait for a verify job and get its result. Call it once: it waits until the job ends (completed, failed or cancelled, with the verify result) and returns. Do not poll. waitSeconds: 0 reads progress at once.",
        params: &[("job_id", "string", true, "Id from verify_step."), ("waitSeconds", "number", false, "Seconds to wait before answering if the job is still running. Default: until it ends (at most six hours).")], extra: &[] },
    Tool { name: "cancel_job", description: "Stop a verify job: its test command and every process it started are stopped. job_status then returns the cancelled result.",
        params: &[("job_id", "string", true, "Id from verify_step.")], extra: &[] },
    Tool { name: "verify_plan", description: "Run verify_step for each step of a saved plan that carries file content, in order, stopping at the first failure, and store each outcome on its step. Steps without content count as done. The whole call stops after 600 s with timed_out.",
        params: &[PLAN_ID], extra: &[VERIFY] },
    Tool { name: "record_steps", description: "Set the status of plan steps, e.g. skipped (verify_step already marks a passing step passed). Unknown ids are listed in not_found.",
        params: &[("steps", "steps", true, "[{step_id, status}]. step_id is the step `id` from get_plan. Status: pending, running, passed, failed or skipped.")], extra: &[] },
    Tool { name: "claim_step", description: "Claim a step for one agent so others skip it. Refused (step_blocked) until the steps it depends on are passed or skipped. A claim expires after 10 minutes; claiming again refreshes it.",
        params: &[("plan_id", "integer", true, "Plan id."), STEP_ID, AGENT_ID], extra: &[] },
    Tool { name: "release_step", description: "Drop your claim on a step so another agent can take it.",
        params: &[STEP_ID, AGENT_ID], extra: &[] },
    Tool { name: "available_steps", description: "Steps of a plan that are ready: pending or running, not claimed by another agent, and every step they depend on passed or skipped.",
        params: &[("plan_id", "integer", true, "Plan id."), AGENT_ID], extra: &[] },
    Tool { name: "save_recipe", description: "Save a strategy that worked so get_recipe can return it for similar goals.",
        params: &[("goal", "string", true, "The goal the strategy solved."), ("strategy", "object", false, "The strategy object, e.g. a decompose result."), ("outcome", "boolean", false, "Default true.")], extra: &[] },
    Tool { name: "get_recipe", description: "Return the saved recipe whose goal best matches this one, paraphrases included (similarity at least 0.55), or {recipe: null}.",
        params: &[("goal", "string", true, "Goal to match."), FULL], extra: &[] },
    Tool { name: "list_recipes", description: "List saved recipes, most recently updated first.",
        params: &[("limit", "integer", false, "Default 50.")], extra: &[] },
    Tool { name: "prune_recipes", description: "Delete recipes not updated for max_age_days whose success ratio is below min_success_ratio (or that never succeeded). Returns removed.",
        params: &[("max_age_days", "number", false, "Default 90."), ("min_success_ratio", "number", false, "Default 0.1.")], extra: &[] },
    Tool { name: "validate_recipes", description: "Check every recipe's files against the project; delete recipes whose files are all gone. Returns recipes_checked, files_missing, removed.",
        params: &[], extra: &[] },
    Tool { name: "prune_plans", description: "Delete plans not updated for max_age_days with the given status, plus their steps, notes, trajectories and constraints. Returns removed.",
        params: &[("max_age_days", "number", false, "Default 7."), ("status", "string", false, "Default pending. null means any status.")], extra: &[] },
    Tool { name: "list_strategies", description: "List the nine built-in beam strategies explore can use.", params: &[], extra: &[] },
    Tool { name: "add_constraint", description: "Record a rule or known-bad approach (e.g. do not edit generated files) so every later agent sees it via get_constraints.",
        params: &[("constraint_type", "string", true, "Short category, e.g. avoid, dependency, incompatible."), ("description", "string", true, "The rule, in one sentence."), ("context", "object", false, "Any extra JSON."), ("plan_id", "integer", false, "Tie it to a plan."), ("step_id", "integer", false, "Tie it to a step id.")], extra: &[] },
    Tool { name: "get_constraints", description: "List active constraints. Read these before editing.",
        params: &[("constraint_type", "string", false, "Only this category.")], extra: &[] },
    Tool { name: "deactivate_constraint", description: "Turn off a constraint that no longer applies.",
        params: &[("constraint_id", "integer", true, "Id from get_constraints.")], extra: &[] },
    Tool { name: "resolve_failure", description: "Record what fixed an error in a file, so failure_history can tell the next agent.",
        params: &[("file_path", "string", true, "File that failed, relative to project_root."), ("error_type", "string", true, "e.g. ImportError, test_failure."), ("resolution", "string", true, "What fixed it."), ("plan_id", "integer", false, "Related plan."), ("step_id", "integer", false, "Related step id.")], extra: &[] },
    Tool { name: "failure_history", description: "Past failures and their fixes, optionally for one file. Check before editing a file that failed before.",
        params: &[("file_path", "string", false, "Only this file."), ("limit", "integer", false, "Default 50.")], extra: &[] },
    Tool { name: "status", description: "Store location and counts of plans, steps, recipes, constraints and failures.", params: &[], extra: &[] },
    Tool { name: "estimate", description: "Count the source files a plan would analyze, to decide whether to pass scope first.",
        params: &[("language", "string", false, "Override language detection."), ("scope", "string", false, "Subdirectory to count.")], extra: &[] },
    Tool { name: "usage_stats", description: "Count of local usage events, recorded only when TRAMMEL_TELEMETRY=1.", params: &[], extra: &[] },
];

pub fn description(name: &str) -> &'static str {
    find(name).map(|t| t.description).unwrap_or("")
}

pub fn input_schema(name: &str) -> Value {
    let mut properties = Vec::new();
    let mut required = Vec::new();
    if let Some(tool) = find(name) {
        for (key, ty, needed, text) in tool
            .params
            .iter()
            .chain(tool.extra.iter().flat_map(|group| group.iter()))
            .chain(std::iter::once(&ROOT))
        {
            if properties.iter().any(|(k, _): &(String, Value)| k == key) {
                continue;
            }
            properties.push((key.to_string(), property(ty, text)));
            if *needed {
                required.push(Value::string(*key));
            }
        }
    }
    let mut fields = vec![
        ("type", Value::string("object")),
        ("properties", Value::Object(properties)),
    ];
    if !required.is_empty() {
        fields.push(("required", Value::Array(required)));
    }
    obj(fields)
}

/// Names of the required arguments, for tests and error hints.
pub fn required(name: &str) -> Vec<&'static str> {
    find(name)
        .map(|tool| {
            tool.params
                .iter()
                .chain(tool.extra.iter().flat_map(|g| g.iter()))
                .filter(|p| p.2)
                .map(|p| p.0)
                .collect()
        })
        .unwrap_or_default()
}

pub fn names() -> Vec<&'static str> {
    TOOLS.iter().map(|t| t.name).collect()
}

fn find(name: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|t| t.name == name)
}

fn property(ty: &str, text: &str) -> Value {
    let d = ("description", Value::string(text));
    let string = || obj(vec![("type", Value::string("string"))]);
    match ty {
        "string[]" => obj(vec![
            ("type", Value::string("array")),
            ("items", string()),
            d,
        ]),
        "integer[]" => obj(vec![
            ("type", Value::string("array")),
            ("items", obj(vec![("type", Value::string("integer"))])),
            d,
        ]),
        "object[]" => obj(vec![
            ("type", Value::string("array")),
            ("items", obj(vec![("type", Value::string("object"))])),
            d,
        ]),
        "cmd" => obj(vec![
            (
                "type",
                Value::Array(vec![Value::string("string"), Value::string("array")]),
            ),
            ("items", string()),
            d,
        ]),
        "edits" => obj(vec![
            ("type", Value::string("array")),
            (
                "items",
                obj(vec![
                    ("type", Value::string("object")),
                    (
                        "properties",
                        obj(vec![("path", string()), ("content", string())]),
                    ),
                    (
                        "required",
                        Value::Array(vec![Value::string("path"), Value::string("content")]),
                    ),
                ]),
            ),
            d,
        ]),
        "steps" => obj(vec![
            ("type", Value::string("array")),
            (
                "items",
                obj(vec![
                    ("type", Value::string("object")),
                    (
                        "properties",
                        obj(vec![
                            ("step_id", obj(vec![("type", Value::string("integer"))])),
                            ("status", string()),
                        ]),
                    ),
                    ("required", Value::Array(vec![Value::string("step_id")])),
                ]),
            ),
            d,
        ]),
        enumerated if enumerated.contains('|') => obj(vec![
            ("type", Value::string("string")),
            (
                "enum",
                Value::Array(enumerated.split('|').map(Value::string).collect()),
            ),
            d,
        ]),
        plain => obj(vec![("type", Value::string(plain)), d]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_a_description_and_schema() {
        let mut listed = names();
        listed.sort();
        assert_eq!(listed, crate::tools::all_names());
        for name in names() {
            assert!(
                description(name).len() > 20,
                "{name} needs a real description"
            );
            let schema = input_schema(name);
            let props = crate::canon::get(&schema, "properties")
                .and_then(|p| {
                    if let Value::Object(f) = p {
                        Some(f.len())
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            assert!(props >= 1, "{name} has no properties");
        }
    }

    /// Text a shell damaged on its way into a description: command output
    /// pasted in (`id` once became "uid=197609(miko5) gid=..."), or a
    /// backticked word removed, which leaves a gap or an empty pair.
    pub(crate) fn damage(text: &str) -> Option<String> {
        for marker in [
            "uid=", "gid=", "groups=", "``", "  ", " ,", " . ", "( )", "()", "$(", "\t",
        ] {
            if text.contains(marker) {
                return Some(format!("contains {marker:?}"));
            }
        }
        if text.matches('`').count() % 2 == 1 {
            return Some("has an unpaired backtick".into());
        }
        if text != text.trim() {
            return Some("starts or ends with a space".into());
        }
        None
    }

    #[test]
    fn no_description_was_damaged_by_a_shell() {
        let mut texts: Vec<(String, &str)> =
            vec![("instructions".into(), crate::mcp::INSTRUCTIONS)];
        for tool in TOOLS {
            texts.push((tool.name.to_string(), tool.description));
            for (key, _, _, text) in tool
                .params
                .iter()
                .chain(tool.extra.iter().flat_map(|g| g.iter()))
                .chain(std::iter::once(&ROOT))
            {
                texts.push((format!("{}.{key}", tool.name), text));
            }
        }
        for (place, text) in texts {
            assert!(
                damage(text).is_none(),
                "{place}: {} in {text:?}",
                damage(text).unwrap()
            );
        }
        // The fault that shipped in 4.5.x is caught.
        assert!(damage(
            "The step uid=197609(miko5) gid=197609 groups=197609 from get_plan or resume"
        )
        .is_some());
        assert!(damage("The step  from get_plan or resume").is_some());
    }

    #[test]
    fn required_arguments_match_what_the_handlers_demand() {
        // Call each tool with nothing, then add whatever it says is missing.
        // The arguments it asks for must be exactly the schema's `required`.
        let dir = std::env::temp_dir().join(format!("trammel-catalogue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join(".trammel");
        let no_op = Value::Array(
            crate::harness::no_op_cmd()
                .into_iter()
                .map(Value::String)
                .collect(),
        );
        for name in names() {
            let mut args = obj(vec![
                ("project_root", Value::string(dir.display().to_string())),
                ("test_cmd", no_op.clone()),
            ]);
            let mut asked = Vec::new();
            for _ in 0..12 {
                match crate::tools::call(name, &args, &dir, Some(&store), false) {
                    Err(failure) if failure.code == "missing_argument" => {
                        let key = failure.message.split(' ').next().unwrap().to_string();
                        assert!(
                            failure.hint.contains(&key),
                            "{name}: hint should name {key}: {}",
                            failure.hint
                        );
                        let ty = find(name)
                            .unwrap()
                            .params
                            .iter()
                            .chain(find(name).unwrap().extra.iter().flat_map(|g| g.iter()))
                            .find(|p| p.0 == key)
                            .map(|p| p.1)
                            .unwrap_or("string");
                        let dummy = match ty {
                            "integer" => Value::Int(1),
                            "string[]" => Value::Array(vec![Value::string("x")]),
                            "integer[]" => Value::Array(vec![Value::Int(1)]),
                            "steps" => Value::Array(vec![obj(vec![
                                ("step_id", Value::Int(1)),
                                ("status", Value::string("passed")),
                            ])]),
                            t if t.contains('|') => Value::string(t.split('|').next().unwrap()),
                            _ => Value::string("x"),
                        };
                        crate::canon::insert(&mut args, &key, dummy);
                        asked.push(key);
                    }
                    _ => break,
                }
            }
            asked.sort();
            let mut want: Vec<String> = required(name).into_iter().map(String::from).collect();
            want.sort();
            assert_eq!(asked, want, "{name}");
        }
        crate::workspace::forget(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
