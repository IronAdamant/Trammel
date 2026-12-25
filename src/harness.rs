//! Isolated edit verification. The project is copied (a reused copy per
//! project, see `workspace`), edits are applied, every language gets a
//! preflight, then the test command runs with a timeout.

use crate::json::Value;
use crate::lang::brackets::bracket_errors;
use crate::ledger::{self, LedgerEntry, LedgerStatus};
use crate::pathlen::PathLen;
use crate::workspace::{PrepareError, Source, Workspace};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DEFAULT_CAP: usize = 4096;

/// Seconds a verify may run when nothing else says: enough for an
/// incremental build of a large workspace, well under an MCP client's idle
/// timeout.
pub const DEFAULT_TIMEOUT_S: u64 = 300;
/// The longest a verify may run, waited for or as a job: six hours, for a
/// full build and test of a large workspace on a loaded machine. A call
/// blocks until the run ends; the host moves a long call to the background
/// and tells the agent when it returns.
pub const MAX_TIMEOUT_S: u64 = 21_600;

pub struct VerifyRequest {
    pub edits: Vec<(String, String)>,
    pub root: PathBuf,
    pub test_cmd: Vec<String>,
    pub timeout: Duration,
    pub full_output: bool,
    pub cap: usize,
    /// Set by `cancel_job`; the test command is killed when it turns true.
    pub cancel: Option<Arc<AtomicBool>>,
    /// `ref`: run on a clean checkout of this commit instead of the working
    /// tree.
    pub git_ref: Option<String>,
    /// Strict uncommitted-diff preflight mode: refuses detached-HEAD worktrees
    /// or committed-only `ref` checkouts.
    pub preflight_uncommitted: bool,
    /// When true, any skipped or ignored test causes the run to fail.
    pub strict_skips: bool,
    /// Optional Law G7 host-side oracle specification (Idea 1.8).
    pub host_oracle: crate::host_oracle::HostOracleSpec,
    /// Optional Idea 1.1 `sigillum spec-lock verify` gate.
    pub spec_lock_verify: bool,
    /// Optional custom spec-lock manifest path.
    pub spec_lock_manifest: Option<String>,
}

impl VerifyRequest {
    pub fn new(root: PathBuf, test_cmd: Vec<String>, timeout: Duration) -> VerifyRequest {
        VerifyRequest {
            edits: Vec::new(),
            root,
            test_cmd,
            timeout,
            full_output: false,
            cap: DEFAULT_CAP,
            cancel: None,
            git_ref: None,
            preflight_uncommitted: false,
            strict_skips: false,
            host_oracle: crate::host_oracle::HostOracleSpec::default(),
            spec_lock_verify: false,
            spec_lock_manifest: None,
        }
    }
}

/// A verify that cannot start, as an error for the caller to return.
#[derive(Debug)]
pub struct Refusal {
    pub code: &'static str,
    pub message: String,
    pub hint: String,
}

/// After `prepare`: a reply already (preflight failed, no command, the copy
/// could not be made), or a copy ready for the test command.
pub enum Stage {
    Done(Value),
    Ready(Box<Ready>),
}

pub struct Ready {
    ws: Workspace,
    static_analysis: Value,
    preflight: Value,
    started: Instant,
    commit: Option<String>,
    worktree_warning: Option<String>,
}

/// Check the edits, make the copy and write the edits into it. A bad `ref`,
/// a detached-worktree uncommitted preflight, and a copy too deep for
/// Windows are refusals.
pub fn prepare(request: &VerifyRequest) -> Result<Stage, Refusal> {
    let static_analysis = static_analysis(&request.edits);
    let preflight = preflight(&request.edits);
    let cmd_label = if request.test_cmd.is_empty() {
        "test_cmd".to_string()
    } else {
        request.test_cmd.join(" ")
    };
    // An edit with unbalanced brackets cannot pass. Say so now instead of
    // copying the project and running tests that may not even import it.
    if crate::canon::get(&preflight, "ok").and_then(crate::canon::as_bool) == Some(false) {
        let first_issue = crate::canon::get(&preflight, "issues")
            .and_then(crate::canon::as_array)
            .and_then(|a| a.first())
            .and_then(crate::canon::as_str)
            .unwrap_or("preflight bracket check failed");
        let ledger_entries = vec![
            LedgerEntry::new("trammel_preflight", LedgerStatus::Fail, first_issue),
            LedgerEntry::new(
                &cmd_label,
                LedgerStatus::NotRun,
                "skipped because bracket preflight failed",
            ),
        ];
        return Ok(Stage::Done(crate::canon::obj(vec![
            ("success", Value::Bool(false)),
            ("score", Value::Float(0.0)),
            ("output", Value::string("")),
            ("trace", Value::string("preflight failed; tests were not run. Fix the issues in preflight.issues and verify again.")),
            ("truncated", Value::Bool(false)),
            ("static_analysis", static_analysis),
            ("preflight", preflight),
            ("tool_ledger", ledger::to_value(&ledger_entries)),
        ])));
    }
    if request.test_cmd.is_empty() {
        let ledger_entries = vec![LedgerEntry::new(
            "test_cmd",
            LedgerStatus::NotRun,
            "no test command configured or detected",
        )];
        return Ok(Stage::Done(crate::canon::obj(vec![
            ("success", Value::Bool(false)),
            ("score", Value::Float(0.0)),
            ("trace", Value::string("no test command")),
            ("truncated", Value::Bool(false)),
            ("static_analysis", static_analysis),
            ("preflight", preflight),
            ("tool_ledger", ledger::to_value(&ledger_entries)),
        ])));
    }
    // Guard against running uncommitted-diff preflight inside a detached-HEAD
    // worktree or against a committed-only ref.
    let wt = crate::gitref::worktree_state(&request.root);
    if request.preflight_uncommitted {
        if request.git_ref.is_some() {
            return Err(Refusal {
                code: "detached_worktree_preflight",
                message: "refused uncommitted-diff preflight with ref set: a ref checkout reflects only committed HEAD and hides uncommitted working-tree changes".into(),
                hint: "Omit ref to verify uncommitted changes in the working tree, or pass verify_fix: true with base_ref for two-phase causal proof".into(),
            });
        }
        if wt.in_git && wt.detached_head {
            return Err(Refusal {
                code: "detached_worktree_preflight",
                message: "refused uncommitted-diff preflight inside a detached-HEAD worktree: detached worktrees see only committed HEAD".into(),
                hint: "Run uncommitted preflight from the active branch working tree, or pass verify_fix: true with base_ref".into(),
            });
        }
    }
    let worktree_warning = if wt.in_git
        && wt.detached_head
        && wt.linked_worktree
        && request.git_ref.is_none()
    {
        Some("running inside a detached-HEAD linked worktree; uncommitted edits in the main working tree are not visible here".to_string())
    } else if wt.in_git && wt.dirty && request.git_ref.is_some() {
        Some("ref verifies only the committed snapshot and ignores uncommitted working-tree changes; omit ref or use verify_fix: true for uncommitted preflight".to_string())
    } else {
        None
    };
    let started = Instant::now();
    let commit = match &request.git_ref {
        None => None,
        Some(name) => Some(crate::gitref::resolve(&request.root, name).map_err(|message| Refusal {
            code: "bad_ref",
            message,
            hint: "Pass ref as a branch, tag or commit id of the project's repository (e.g. HEAD), or leave it out to verify the working tree".into(),
        })?),
    };
    let source = match &commit {
        Some(id) => Source::Commit(id.clone()),
        None => Source::WorkingTree,
    };
    let mut ws = match Workspace::prepare(&request.root, &source) {
        Ok(ws) => ws,
        Err(PrepareError::PathTooLong { tree, len }) => return Err(too_long(&tree, &len)),
        Err(PrepareError::Failed(err)) => {
            return Ok(Stage::Done(fail(&err, static_analysis, preflight)))
        }
    };
    for (path, content) in &request.edits {
        if let Err(err) = ws.write_edit(path, content) {
            ws.finish();
            return Err(Refusal {
                code: "bad_edit",
                message: err,
                hint: "Use symlink-free relative paths confined strictly inside project_root"
                    .into(),
            });
        }
    }
    Ok(Stage::Ready(Box::new(Ready {
        ws,
        static_analysis,
        preflight,
        started,
        commit,
        worktree_warning,
    })))
}

fn too_long(tree: &Path, len: &PathLen) -> Refusal {
    Refusal {
        code: "path_too_long",
        message: format!(
            "the verify copy at {} would hold paths of {} characters (deepest: {}); Windows cannot open paths past {} characters, and a build there fails, often with a message about something else",
            tree.display(), len.longest, len.example, crate::pathlen::WINDOWS_MAX
        ),
        hint: "Set TRAMMEL_VERIFY_CACHE to a short directory (for example C:\\tv) in the server's environment, then verify again".into(),
    }
}

/// `prepare` then `run`; a refusal becomes a failed reply.
pub fn verify(request: &VerifyRequest) -> Value {
    match prepare(request) {
        Ok(stage) => finish(stage, request),
        Err(refusal) => {
            let cmd = if request.test_cmd.is_empty() {
                "verify_step".to_string()
            } else {
                request.test_cmd.join(" ")
            };
            let ledger_entries = vec![LedgerEntry::new(
                &cmd,
                LedgerStatus::NotRun,
                format!("refused ({}): {}", refusal.code, refusal.message),
            )];
            crate::canon::obj(vec![
                ("success", Value::Bool(false)),
                ("score", Value::Float(0.0)),
                ("refused", Value::string(refusal.code)),
                ("trace", Value::string(refusal.message)),
                ("hint", Value::string(refusal.hint)),
                ("truncated", Value::Bool(false)),
                ("tool_ledger", ledger::to_value(&ledger_entries)),
            ])
        }
    }
}

/// The reply for a prepared stage: run the tests when there is a copy.
pub fn finish(stage: Stage, request: &VerifyRequest) -> Value {
    match stage {
        Stage::Done(reply) => reply,
        Stage::Ready(ready) => run(*ready, request),
    }
}

fn run(ready: Ready, request: &VerifyRequest) -> Value {
    let Ready {
        ws,
        static_analysis,
        preflight,
        started,
        commit,
        worktree_warning,
    } = ready;
    let mut env: Vec<(&str, PathBuf)> = Vec::new();
    if let Some(target) = &ws.target {
        env.push(("CARGO_TARGET_DIR", target.clone()));
    }
    let service_before = crate::host_oracle::probe_service_health(&request.host_oracle);
    let outcome = run_cmd(
        &ws.tree,
        &request.test_cmd,
        request.timeout,
        &env,
        request.cancel.as_deref(),
    );
    let service_after = crate::host_oracle::probe_service_health(&request.host_oracle);
    let left = ws.left_behind();
    let target = ws.target.clone().unwrap_or_else(|| ws.tree.join("target"));
    let copy = crate::canon::obj(vec![
        ("reused", Value::Bool(ws.cached_copy())),
        ("files_written", Value::Int(ws.files_written as i64)),
        ("path", Value::string(ws.tree.display().to_string())),
        ("target", Value::string(target.display().to_string())),
        ("longest_path", Value::Int(ws.path_len.longest as i64)),
    ]);
    let path_warning = (crate::pathlen::classify(ws.path_len.longest, cfg!(windows)) == crate::pathlen::Check::Near).then(|| format!(
        "the longest path a build would create in the copy is {} characters ({}), near Windows' limit of {}; if a build fails oddly, set TRAMMEL_VERIFY_CACHE to a shorter directory",
        ws.path_len.longest, ws.path_len.example, crate::pathlen::WINDOWS_MAX
    ));
    let combined = format!("{}\n{}", outcome.output, outcome.trace);
    let test_counts = crate::testfail::parse_counts(&combined);
    let executed_targets = test_counts.as_ref().map(|c| c.executed).unwrap_or(0);
    let skipped_targets = test_counts.as_ref().map(|c| c.skipped).unwrap_or(0);
    let host_report = crate::host_oracle::evaluate_host_checks(
        &request.host_oracle,
        &ws.tree,
        &request.root,
        service_before,
        service_after,
        &outcome.output,
        &outcome.trace,
        outcome.success,
        executed_targets,
        skipped_targets,
        request.strict_skips,
    );
    let spec_lock_report = request.spec_lock_verify.then(|| {
        crate::spec_lock::verify_spec_lock_in(
            &ws.tree,
            &request.root,
            request.spec_lock_manifest.as_deref(),
        )
    });
    ws.finish();
    let skipped_names = if test_counts.as_ref().map(|c| c.skipped > 0).unwrap_or(false) {
        crate::testfail::skipped_tests(&combined)
    } else {
        Vec::new()
    };
    let count_error = if outcome.success {
        test_counts
            .as_ref()
            .and_then(|c| c.count_error(request.strict_skips))
    } else {
        None
    };
    let spec_lock_ok = spec_lock_report
        .as_ref()
        .map(|r| r.verified)
        .unwrap_or(true);
    let effective_success =
        outcome.success && count_error.is_none() && host_report.passed && spec_lock_ok;
    let failed = if effective_success {
        Vec::new()
    } else {
        crate::testfail::failed_tests(&combined)
    };
    let mut extra_notes = Vec::new();
    if let Some(reason) = &count_error {
        extra_notes.push(reason.clone());
    }
    if !host_report.passed {
        extra_notes.push(format!(
            "host_oracle failed closed: {}",
            host_report.reasons.join("; ")
        ));
    }
    if let Some(sl) = &spec_lock_report {
        if !sl.verified {
            extra_notes.push(format!(
                "sigillum spec-lock verify failed: {}",
                sl.failures.join("; ")
            ));
        }
    }
    let full_trace = if extra_notes.is_empty() {
        outcome.trace.clone()
    } else if outcome.trace.trim().is_empty() {
        extra_notes.join("\n")
    } else {
        format!("{}\n{}", outcome.trace, extra_notes.join("\n"))
    };
    let (trace, truncated) = cap_text(&full_trace, request.cap, request.full_output);
    let (output, out_trunc) = cap_text(&outcome.output, request.cap, request.full_output);
    let elapsed_s = crate::canon::py_round(started.elapsed().as_secs_f64(), 1);
    let cmd_name = request.test_cmd.join(" ");
    let mut ledger_entries = Vec::new();
    if !request.edits.is_empty() {
        ledger_entries.push(LedgerEntry::new(
            "trammel_preflight",
            LedgerStatus::Pass,
            format!(
                "bracket check passed for {} edited file(s)",
                request.edits.len()
            ),
        ));
    }
    let unsupported_reason = outcome.unsupported_env.clone().or_else(|| {
        (!effective_success)
            .then(|| ledger::detect_unsupported_env(&combined))
            .flatten()
    });
    let ran_to_exit = !outcome.not_installed
        && unsupported_reason.is_none()
        && !outcome.cancelled
        && !outcome.timed_out;
    let primary_entry = if outcome.not_installed {
        LedgerEntry::new(
            &cmd_name,
            LedgerStatus::NotInstalled,
            format!(
                "{} not found on PATH",
                request
                    .test_cmd
                    .first()
                    .map(String::as_str)
                    .unwrap_or("command")
            ),
        )
    } else if let Some(reason) = unsupported_reason {
        LedgerEntry::new(&cmd_name, LedgerStatus::UnsupportedEnv, reason)
    } else if outcome.cancelled {
        LedgerEntry::new(
            &cmd_name,
            LedgerStatus::NotRun,
            "cancelled by cancel_job before completion",
        )
    } else if outcome.timed_out {
        LedgerEntry::new(
            &cmd_name,
            LedgerStatus::Fail,
            format!("timed out after {}s", request.timeout.as_secs()),
        )
    } else if let Some(reason) = &count_error {
        LedgerEntry::new(&cmd_name, LedgerStatus::Fail, reason)
    } else if effective_success {
        let ev = test_counts
            .as_ref()
            .map(crate::testfail::TestCounts::evidence_line)
            .unwrap_or_else(|| format!("exit 0 in {elapsed_s}s; no test counts recognised"));
        LedgerEntry::new(&cmd_name, LedgerStatus::Pass, ev)
    } else {
        let ev = if let Some(counts) = &test_counts {
            counts.evidence_line()
        } else {
            let line = crate::testfail::summary(&combined, 180);
            if line.trim().is_empty() {
                "command exited non-zero; no test counts recognised".to_string()
            } else {
                format!("{line}; no test counts recognised")
            }
        };
        LedgerEntry::new(&cmd_name, LedgerStatus::Fail, ev)
    };
    ledger_entries.push(primary_entry);
    if !host_report.passed {
        ledger_entries.push(LedgerEntry::new(
            "host_oracle",
            LedgerStatus::Fail,
            host_report.reasons.join("; "),
        ));
    } else if request.host_oracle.explicit {
        ledger_entries.push(LedgerEntry::new(
            "host_oracle",
            LedgerStatus::Pass,
            format!(
                "service={}->{}, wire={}, entropy_ok={}",
                host_report.checks.service_health_before,
                host_report.checks.service_health_after,
                host_report.checks.wire_provenance,
                host_report.checks.raw_artifact_entropy_ok
            ),
        ));
    }
    if let Some(sl) = &spec_lock_report {
        ledger_entries.push(LedgerEntry::new(
            "sigillum_spec_lock",
            if sl.verified {
                LedgerStatus::Pass
            } else {
                LedgerStatus::Fail
            },
            if sl.verified {
                format!(
                    "verified {} locked spec file(s) via {}",
                    sl.checked_files, sl.method
                )
            } else {
                sl.failures.join("; ")
            },
        ));
    }
    let mut out = crate::canon::obj(vec![
        ("success", Value::Bool(effective_success)),
        (
            "score",
            Value::Float(if effective_success { 1.0 } else { 0.0 }),
        ),
        ("output", Value::string(output)),
        ("trace", Value::string(trace)),
        ("truncated", Value::Bool(truncated || out_trunc)),
        ("elapsed_s", Value::Float(elapsed_s)),
        ("timeout_s", Value::Int(request.timeout.as_secs() as i64)),
        ("copy", copy),
        (
            "source",
            Value::string(if commit.is_some() {
                "commit"
            } else {
                "working_tree"
            }),
        ),
        ("left_behind", left.value()),
        ("static_analysis", static_analysis),
        ("preflight", preflight),
        ("tool_ledger", ledger::to_value(&ledger_entries)),
        (
            "receipt_kind",
            Value::string(crate::host_oracle::RECEIPT_KIND_HOST_ORACLE),
        ),
        ("host_checks", host_report.checks.to_value()),
        ("guest_summary_trusted_alone", Value::Bool(false)),
    ]);
    if !host_report.passed {
        crate::canon::insert(&mut out, "host_oracle_failed", Value::Bool(true));
        crate::canon::insert(
            &mut out,
            "host_oracle_reasons",
            Value::Array(host_report.reasons.into_iter().map(Value::String).collect()),
        );
    }
    if let Some(sl) = spec_lock_report {
        crate::canon::insert(&mut out, "spec_lock_verified", Value::Bool(sl.verified));
        crate::canon::insert(&mut out, "spec_lock", sl.to_value());
    }
    if let Some(counts) = test_counts {
        if counts.skipped > 0 {
            crate::canon::insert(&mut out, "skipped", Value::Int(counts.skipped as i64));
            let shown = if !skipped_names.is_empty() {
                let listed: Vec<Value> = skipped_names
                    .iter()
                    .take(crate::testfail::MAX_SKIPPED_TESTS)
                    .cloned()
                    .map(Value::String)
                    .collect();
                let n = listed.len() as u64;
                crate::canon::insert(&mut out, "skipped_tests", Value::Array(listed));
                n
            } else {
                0
            };
            let total_skipped = counts.skipped.max(skipped_names.len() as u64);
            if shown > 0 && total_skipped > shown {
                crate::canon::insert(
                    &mut out,
                    "skipped_more",
                    Value::Int((total_skipped - shown) as i64),
                );
            }
        }
        crate::canon::insert(&mut out, "test_counts", counts.value());
    } else if ran_to_exit {
        crate::canon::insert(
            &mut out,
            "test_counts_note",
            Value::string("no test counts recognised"),
        );
    }
    if let Some(reason) = count_error {
        crate::canon::insert(&mut out, "test_count_error", Value::string(reason));
    }
    if let Some(warning) = worktree_warning {
        crate::canon::insert(&mut out, "worktree_warning", Value::string(warning));
    }
    if let Some(id) = commit {
        crate::canon::insert(&mut out, "commit", Value::string(id));
        if let Some(name) = &request.git_ref {
            crate::canon::insert(&mut out, "ref", Value::string(name.clone()));
        }
    }
    if let Some(warning) = path_warning {
        crate::canon::insert(&mut out, "path_warning", Value::string(warning));
    }
    if !failed.is_empty() {
        let total = failed.len();
        let listed: Vec<Value> = failed
            .into_iter()
            .take(crate::testfail::MAX_TESTS)
            .map(|(name, excerpt)| {
                crate::canon::obj(vec![
                    ("name", Value::string(name)),
                    ("excerpt", Value::string(excerpt)),
                ])
            })
            .collect();
        crate::canon::insert(&mut out, "failed_tests", Value::Array(listed));
        if total > crate::testfail::MAX_TESTS {
            crate::canon::insert(
                &mut out,
                "failed_tests_more",
                Value::Int((total - crate::testfail::MAX_TESTS) as i64),
            );
        }
    }
    if outcome.timed_out {
        crate::canon::insert(&mut out, "timed_out", Value::Bool(true));
        crate::canon::insert(&mut out, "hint", Value::string(format!(
            "The test command ran past timeout_s ({}s) and was stopped. Call verify_step again with a larger timeout_s (up to {MAX_TIMEOUT_S}), or set verify_timeout_s in .trammel.json. The copy and its build cache are kept, so the next run starts where this one stopped.",
            request.timeout.as_secs()
        )));
    }
    if outcome.cancelled {
        crate::canon::insert(&mut out, "cancelled", Value::Bool(true));
    }
    out
}

struct Ran {
    success: bool,
    output: String,
    trace: String,
    timed_out: bool,
    cancelled: bool,
    not_installed: bool,
    unsupported_env: Option<String>,
}

/// Finds `name` on `path` the way a Windows shell does: every `PATHEXT` suffix in
/// order, so `npm` finds `npm.cmd`. A hit under `Microsoft\WindowsApps` is only a
/// fallback, because `python3.exe` there is usually the Store installer stub that
/// exits 49 without running anything. Returns the path and whether it is that alias.
/// Names with a directory or an extension are left to `Command`.
pub fn find_program(
    name: &str,
    path: Option<&std::ffi::OsStr>,
    pathext: &str,
) -> Option<(PathBuf, bool)> {
    let as_path = Path::new(name);
    if as_path.components().count() != 1 || as_path.extension().is_some() {
        return None;
    }
    let mut alias = None;
    for dir in std::env::split_paths(path?) {
        let is_alias = dir.ends_with(Path::new("Microsoft").join("WindowsApps"));
        for ext in pathext.split(';').filter(|e| !e.is_empty()) {
            let candidate = dir.join(format!("{name}{}", ext.to_ascii_lowercase()));
            // Store aliases are reparse points that `is_file` cannot follow.
            if std::fs::symlink_metadata(&candidate).is_err() {
                continue;
            }
            if !is_alias {
                return Some((candidate, false));
            }
            alias.get_or_insert((candidate, true));
        }
    }
    alias
}

fn windows_lookup(name: &str) -> Option<(PathBuf, bool)> {
    let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    find_program(name, std::env::var_os("PATH").as_deref(), &pathext)
}

/// The program `Command` should start. On Windows a bare `npm` or `npx` is a
/// `.cmd` shim that `Command::new` does not search for, so resolve it first.
pub(crate) fn program(name: &str) -> PathBuf {
    if cfg!(windows) {
        if let Some((found, _)) = windows_lookup(name) {
            return found;
        }
    }
    PathBuf::from(name)
}

/// The Python launcher for the default test command. Elsewhere `python3`. On
/// Windows the first real `python3` or `python`, then the `py -3` launcher,
/// skipping Store aliases while any real install exists.
pub fn python_cmd() -> Vec<String> {
    if !cfg!(windows) {
        return vec!["python3".into()];
    }
    // Searching PATH x PATHEXT costs tens of milliseconds on Windows; the
    // answer does not change while the server runs.
    static CHOICE: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    CHOICE
        .get_or_init(|| {
            let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
            windows_python(std::env::var_os("PATH").as_deref(), &pathext)
        })
        .clone()
}

/// The Windows choice behind `python_cmd`, for a given PATH and PATHEXT.
fn windows_python(path: Option<&std::ffi::OsStr>, pathext: &str) -> Vec<String> {
    for name in ["python3", "python"] {
        if let Some((_, false)) = find_program(name, path, pathext) {
            return vec![name.into()];
        }
    }
    if find_program("py", path, pathext).is_some() {
        return vec!["py".into(), "-3".into()];
    }
    vec!["python3".into()]
}

/// A command that succeeds and does nothing, for languages without a runner.
pub fn no_op_cmd() -> Vec<String> {
    if cfg!(windows) {
        vec!["cmd".into(), "/C".into(), "exit 0".into()]
    } else {
        vec!["true".into()]
    }
}

/// Read a pipe into a shared buffer while the command runs, so a timeout can
/// still report what was printed.
pub(crate) fn drain<R: Read + Send + 'static>(
    pipe: Option<R>,
) -> (Arc<Mutex<Vec<u8>>>, std::thread::JoinHandle<()>) {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&buffer);
    let handle = std::thread::spawn(move || {
        let Some(mut pipe) = pipe else { return };
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Ok(mut held) = sink.lock() {
                        held.extend_from_slice(&chunk[..n]);
                    }
                }
            }
        }
    });
    (buffer, handle)
}

pub(crate) fn text_of(buffer: &Arc<Mutex<Vec<u8>>>) -> String {
    buffer
        .lock()
        .map(|held| String::from_utf8_lossy(&held).into_owned())
        .unwrap_or_default()
}

fn run_cmd(
    cwd: &Path,
    cmd: &[String],
    timeout: Duration,
    env: &[(&str, PathBuf)],
    cancel: Option<&AtomicBool>,
) -> Ran {
    let failed = |trace: String, not_installed: bool, unsupported_env: Option<String>| Ran {
        success: false,
        output: String::new(),
        trace,
        timed_out: false,
        cancelled: false,
        not_installed,
        unsupported_env,
    };
    if cmd.is_empty() {
        return failed("empty test command".into(), false, None);
    }
    let mut command = Command::new(program(&cmd[0]));
    command
        .args(&cmd[1..])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in env {
        command.env(key, value);
    }
    crate::killtree::prepare(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            let not_installed = err.kind() == ErrorKind::NotFound;
            let unsupported = matches!(
                err.kind(),
                ErrorKind::PermissionDenied | ErrorKind::Unsupported
            )
            .then(|| format!("could not execute {}: {err}", cmd[0]));
            return failed(
                format!(
                    "could not start {}: {err}. Pass test_cmd or set it in .trammel.json",
                    cmd[0]
                ),
                not_installed,
                unsupported,
            );
        }
    };
    // Everything the command starts is in one group, stopped with it below:
    // no process outlives the run, whether it ends, times out or is cancelled.
    let tree = crate::killtree::Tree::adopt(&child);
    // Read both pipes while the test runs. Reading after exit deadlocks once
    // the output fills the pipe buffer, and the run then looks like a timeout.
    let (stdout, out_reader) = drain(child.stdout.take());
    let (stderr, err_reader) = drain(child.stderr.take());
    let start = Instant::now();
    loop {
        let cancelled = cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false);
        if cancelled || start.elapsed() > timeout {
            tree.stop();
            let _ = child.kill();
            let _ = child.wait();
            join_briefly(out_reader, err_reader);
            let why = if cancelled {
                "cancelled by cancel_job".to_string()
            } else {
                format!(
                    "test command exceeded {}s and was stopped with every process it started",
                    timeout.as_secs()
                )
            };
            let trace = format!("{why}\n{}", text_of(&stderr));
            return Ran {
                success: false,
                output: text_of(&stdout),
                trace,
                timed_out: !cancelled,
                cancelled,
                not_installed: false,
                unsupported_env: None,
            };
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                // A process the command left running in the background would
                // hold the pipes open (and the readers with them): stop it.
                tree.stop();
                join_briefly(out_reader, err_reader);
                return Ran {
                    success: status.success(),
                    output: text_of(&stdout),
                    trace: text_of(&stderr),
                    timed_out: false,
                    cancelled: false,
                    not_installed: false,
                    unsupported_env: None,
                };
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(err) => {
                tree.stop();
                return failed(err.to_string(), false, None);
            }
        }
    }
}

/// Wait up to two seconds for the pipe readers; a process outside the
/// group that still holds a pipe must not hang the reply.
pub(crate) fn join_briefly(out: std::thread::JoinHandle<()>, err: std::thread::JoinHandle<()>) {
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until && !(out.is_finished() && err.is_finished()) {
        std::thread::sleep(Duration::from_millis(5));
    }
    if out.is_finished() {
        let _ = out.join();
    }
    if err.is_finished() {
        let _ = err.join();
    }
}

fn cap_text(text: &str, cap: usize, full: bool) -> (String, bool) {
    if full || text.len() <= cap {
        return (text.to_string(), false);
    }
    let head = cap / 2;
    let tail = cap - head;
    let mut out = text.chars().take(head).collect::<String>();
    out.push_str("\n…\n");
    let chars: Vec<char> = text.chars().collect();
    if chars.len() > tail {
        out.extend(chars[chars.len() - tail..].iter());
    }
    (out, true)
}

/// True when every edit passes the bracket check.
pub fn preflight_ok(edits: &[(String, String)]) -> bool {
    edits.iter().all(|(path, content)| {
        bracket_errors(path.rsplit('.').next().unwrap_or(""), content).is_empty()
    })
}

fn preflight(edits: &[(String, String)]) -> Value {
    let mut issues = Vec::new();
    for (path, content) in edits {
        let ext = path.rsplit('.').next().unwrap_or("");
        for err in bracket_errors(ext, content) {
            issues.push(format!("{path}: {err}"));
        }
    }
    crate::canon::obj(vec![
        ("ok", Value::Bool(issues.is_empty())),
        (
            "issues",
            Value::Array(issues.into_iter().map(Value::String).collect()),
        ),
    ])
}

fn static_analysis(edits: &[(String, String)]) -> Value {
    let mut warnings = Vec::new();
    let mut score: f64 = 1.0;
    for (path, content) in edits {
        let markers = content.matches("TODO").count() + content.matches("FIXME").count();
        if markers > 2 {
            warnings.push(format!("{path}: contains {markers} TODO/FIXME markers"));
            score -= 0.05;
        }
        if content.contains('\t') && content.contains("    ") {
            warnings.push(format!("{path}: mixed indentation (tabs and spaces)"));
            score -= 0.05;
        }
    }
    crate::canon::obj(vec![
        (
            "confidence",
            Value::Float((score.max(0.0) * 100.0).round() / 100.0),
        ),
        (
            "warnings",
            Value::Array(warnings.into_iter().map(Value::String).collect()),
        ),
        (
            "edited_files",
            Value::Array(
                edits
                    .iter()
                    .map(|(p, _)| Value::string(p.clone()))
                    .collect(),
            ),
        ),
    ])
}

fn fail(message: &str, static_analysis: Value, preflight: Value) -> Value {
    let ledger_entries = vec![LedgerEntry::new(
        "trammel_verify",
        LedgerStatus::Fail,
        message,
    )];
    crate::canon::obj(vec![
        ("success", Value::Bool(false)),
        ("score", Value::Float(0.0)),
        ("trace", Value::string(message)),
        ("truncated", Value::Bool(false)),
        ("static_analysis", static_analysis),
        ("preflight", preflight),
        ("tool_ledger", ledger::to_value(&ledger_entries)),
    ])
}

pub fn default_cap() -> usize {
    DEFAULT_CAP
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("trammel-harness-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_preflight_failure_is_not_a_success() {
        let dir = scratch("preflight");
        std::fs::write(dir.join("ok.py"), "x = 1\n").unwrap();
        let broken = vec![("ok.py".to_string(), "def f(:\n    pass\n".to_string())];
        let verdict = verify(&VerifyRequest {
            edits: broken,
            ..VerifyRequest::new(dir.clone(), no_op_cmd(), Duration::from_secs(20))
        });
        assert_eq!(
            crate::canon::get(&verdict, "success").and_then(crate::canon::as_bool),
            Some(false),
            "{}",
            crate::canon::stable(&verdict)
        );
        assert!(
            crate::canon::stable(crate::canon::get(&verdict, "preflight").unwrap())
                .contains("ok.py: line 1: '(' is never closed")
        );
        // The same command passes once the edit is fixed.
        let fixed = vec![("ok.py".to_string(), "def f():\n    pass\n".to_string())];
        let verdict = verify(&VerifyRequest {
            edits: fixed,
            ..VerifyRequest::new(dir.clone(), no_op_cmd(), Duration::from_secs(20))
        });
        assert_eq!(
            crate::canon::get(&verdict, "success").and_then(crate::canon::as_bool),
            Some(true),
            "{}",
            crate::canon::stable(&verdict)
        );
        crate::workspace::forget(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    fn write(root: &Path, rel: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, rel).unwrap();
    }

    fn listed(root: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.push(crate::walk::rel_slash(&path, root));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn verify_copies_what_git_would_commit_and_skips_ignored_files() {
        let src = scratch("gitcopy-src");
        let run = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(&src)
                    .args(args)
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "git {args:?}"
            )
        };
        run(&["init", "-q"]);
        fs::write(src.join(".gitignore"), "gallery-full/\n*.log\n").unwrap();
        for rel in [
            "src/lib.rs",
            "gallery-full/shot_001.png",
            "run.log",
            "notes/new_untracked.md",
            ".trammel/store",
        ] {
            write(&src, rel);
        }
        run(&["add", ".gitignore", "src/lib.rs"]);
        let files = crate::workspace::git_files(&src).expect("a git work tree");
        assert_eq!(
            files,
            vec![
                ".gitignore",
                ".trammel/store",
                "notes/new_untracked.md",
                "src/lib.rs"
            ]
        );
        let dst = scratch("gitcopy-dst");
        crate::workspace::copy_files(&src, &dst, &crate::workspace::project_files(&src)).unwrap();
        assert_eq!(
            listed(&dst),
            vec![".gitignore", "notes/new_untracked.md", "src/lib.rs"],
            "ignored files, .git and the store stay behind"
        );
        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&dst);
    }

    #[test]
    fn outside_git_the_whole_tree_is_copied_minus_generated_dirs() {
        let src = scratch("walkcopy-src");
        for rel in [
            "src/lib.rs",
            "target/debug/big.bin",
            "node_modules/x/index.js",
            "data/table.csv",
            ".trammel/store",
        ] {
            write(&src, rel);
        }
        let dst = scratch("walkcopy-dst");
        crate::workspace::copy_files(&src, &dst, &crate::workspace::project_files(&src)).unwrap();
        assert_eq!(listed(&dst), vec!["data/table.csv", "src/lib.rs"]);
        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&dst);
    }

    #[test]
    fn find_program_uses_pathext_and_skips_store_aliases() {
        let dir = scratch("path");
        let store = dir.join("Microsoft").join("WindowsApps");
        let real = dir.join("Python313");
        let node = dir.join("nodejs");
        for d in [&store, &real, &node] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(store.join("python3.exe"), b"").unwrap();
        fs::write(store.join("python.exe"), b"").unwrap();
        fs::write(real.join("python.exe"), b"").unwrap();
        fs::write(node.join("npm.cmd"), b"").unwrap();
        let path = std::env::join_paths([&store, &real, &node]).unwrap();
        let ext = ".COM;.EXE;.BAT;.CMD";
        assert_eq!(
            find_program("npm", Some(&path), ext),
            Some((node.join("npm.cmd"), false))
        );
        // A real install later on PATH wins over the alias earlier on PATH.
        assert_eq!(
            find_program("python", Some(&path), ext),
            Some((real.join("python.exe"), false))
        );
        // Only the alias exists: it is returned and marked.
        assert_eq!(
            find_program("python3", Some(&path), ext),
            Some((store.join("python3.exe"), true))
        );
        assert_eq!(find_program("cargo", Some(&path), ext), None);
        assert_eq!(find_program("npm.cmd", Some(&path), ext), None);
        assert_eq!(find_program("bin/npm", Some(&path), ext), None);
        crate::workspace::forget(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn large_test_output_does_not_stall_until_the_timeout() {
        let dir = scratch("big");
        fs::write(dir.join("big.txt"), "x".repeat(2 << 20)).unwrap();
        let cat: Vec<String> = if cfg!(windows) {
            vec!["cmd".into(), "/C".into(), "type big.txt".into()]
        } else {
            vec!["cat".into(), "big.txt".into()]
        };
        let started = Instant::now();
        let verdict = verify(&VerifyRequest::new(
            dir.clone(),
            cat,
            Duration::from_secs(20),
        ));
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "verify stalled for {:?}",
            started.elapsed()
        );
        assert_eq!(
            crate::canon::get(&verdict, "success").and_then(crate::canon::as_bool),
            Some(true),
            "{}",
            crate::canon::stable(&verdict)
        );
        assert_eq!(
            crate::canon::get(&verdict, "truncated").and_then(crate::canon::as_bool),
            Some(true)
        );
        crate::workspace::forget(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_commands_start_on_this_os() {
        let dir = scratch("noop");
        let verdict = verify(&VerifyRequest::new(
            dir.clone(),
            no_op_cmd(),
            Duration::from_secs(20),
        ));
        assert_eq!(
            crate::canon::get(&verdict, "success").and_then(crate::canon::as_bool),
            Some(true),
            "{}",
            crate::canon::stable(&verdict)
        );
        crate::workspace::forget(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_python_prefers_a_real_install_over_the_store_alias() {
        let dir = scratch("pychoice");
        let store = dir.join("Microsoft").join("WindowsApps");
        let real = dir.join("Python313");
        let launcher = dir.join("Windows");
        for d in [&store, &real, &launcher] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(store.join("python3.exe"), b"").unwrap();
        fs::write(store.join("python.exe"), b"").unwrap();
        let ext = ".COM;.EXE;.BAT;.CMD";
        let only_alias = std::env::join_paths([&store]).unwrap();
        assert_eq!(windows_python(Some(&only_alias), ext), vec!["python3"]);
        fs::write(launcher.join("py.exe"), b"").unwrap();
        let alias_and_launcher = std::env::join_paths([&store, &launcher]).unwrap();
        assert_eq!(
            windows_python(Some(&alias_and_launcher), ext),
            vec!["py", "-3"]
        );
        fs::write(real.join("python.exe"), b"").unwrap();
        let everything = std::env::join_paths([&store, &launcher, &real]).unwrap();
        assert_eq!(windows_python(Some(&everything), ext), vec!["python"]);
        crate::workspace::forget(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A command that prints a line, then sleeps for about `secs` seconds without needing network access.
    fn slow(secs: u32) -> Vec<String> {
        if cfg!(windows) {
            vec!["cmd".into(), "/C".into(), format!("echo started & powershell -NoProfile -NonInteractive -Command Start-Sleep -Seconds {secs}")]
        } else {
            vec![
                "sh".into(),
                "-c".into(),
                format!("echo started; sleep {secs}"),
            ]
        }
    }

    #[test]
    fn a_timeout_says_so_with_the_time_and_how_to_raise_it() {
        let dir = scratch("timeout");
        let started = Instant::now();
        let verdict = verify(&VerifyRequest::new(
            dir.clone(),
            slow(20),
            Duration::from_secs(1),
        ));
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "{:?}",
            started.elapsed()
        );
        let get = |k: &str| crate::canon::get(&verdict, k).cloned();
        assert_eq!(
            get("success").and_then(|v| crate::canon::as_bool(&v)),
            Some(false)
        );
        assert_eq!(
            get("timed_out").and_then(|v| crate::canon::as_bool(&v)),
            Some(true),
            "{}",
            crate::canon::stable(&verdict)
        );
        assert_eq!(
            get("timeout_s").and_then(|v| crate::canon::as_i64(&v)),
            Some(1)
        );
        assert!(
            get("elapsed_s")
                .and_then(|v| crate::canon::as_f64(&v))
                .unwrap()
                >= 1.0
        );
        let hint = get("hint")
            .and_then(|v| crate::canon::as_str(&v).map(String::from))
            .unwrap();
        assert!(
            hint.contains("timeout_s")
                && hint.contains("verify_timeout_s")
                && hint.contains("21600"),
            "{hint}"
        );
        assert!(
            get("output")
                .and_then(|v| crate::canon::as_str(&v).map(String::from))
                .unwrap()
                .contains("started"),
            "output printed before the timeout is kept"
        );
        crate::workspace::forget(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A command that starts a 60-second sleeper, writes its pid to `pid`,
    /// and then either waits for it (`stay`) or exits at once.
    fn spawner(pid: &Path, stay: bool) -> Vec<String> {
        if cfg!(windows) {
            let wait = if stay { "; Start-Sleep 60" } else { "" };
            vec!["powershell".into(), "-NoProfile".into(), "-NonInteractive".into(), "-Command".into(),
                format!("$p = Start-Process -FilePath powershell -ArgumentList '-NoProfile','-NonInteractive','-Command','Start-Sleep 60' -WindowStyle Hidden -PassThru; Set-Content -Path '{}' -Value $p.Id{wait}", pid.display())]
        } else {
            let wait = if stay { "; wait" } else { "" };
            vec![
                "sh".into(),
                "-c".into(),
                format!("sleep 60 & echo $! > '{}'{wait}", pid.display()),
            ]
        }
    }

    fn gone_soon(pid_file: &Path) -> bool {
        let pid: u32 = fs::read_to_string(pid_file)
            .unwrap_or_default()
            .trim()
            .parse()
            .unwrap_or_else(|_| panic!("no pid in {}", pid_file.display()));
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if !crate::killtree::alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn no_process_outlives_a_run_that_ends_times_out_or_is_cancelled() {
        let dir = scratch("tree");
        // Times out: the sleeper the command started is stopped too. The
        // limit leaves a cold PowerShell on a CI runner time to start it.
        let pid = dir.join("timeout.pid");
        let verdict = verify(&VerifyRequest::new(
            dir.clone(),
            spawner(&pid, true),
            Duration::from_secs(if cfg!(windows) { 25 } else { 4 }),
        ));
        assert_eq!(
            crate::canon::get(&verdict, "timed_out").and_then(crate::canon::as_bool),
            Some(true),
            "{}",
            crate::canon::stable(&verdict)
        );
        assert!(
            gone_soon(&pid),
            "the timed-out command's child is still running"
        );
        // Cancelled.
        let pid = dir.join("cancel.pid");
        let flag = Arc::new(AtomicBool::new(false));
        let request = VerifyRequest {
            cancel: Some(Arc::clone(&flag)),
            ..VerifyRequest::new(dir.clone(), spawner(&pid, true), Duration::from_secs(60))
        };
        let file = pid.clone();
        let setter = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(50);
            while !file.is_file() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(50));
            }
            std::thread::sleep(Duration::from_millis(300));
            flag.store(true, Ordering::Relaxed);
        });
        let verdict = verify(&request);
        setter.join().unwrap();
        assert_eq!(
            crate::canon::get(&verdict, "cancelled").and_then(crate::canon::as_bool),
            Some(true),
            "{}",
            crate::canon::stable(&verdict)
        );
        assert!(
            gone_soon(&pid),
            "the cancelled command's child is still running"
        );
        // Ends at once but leaves a process in the background: the run
        // answers without waiting for it, and the process is stopped.
        let pid = dir.join("left.pid");
        let started = Instant::now();
        let verdict = verify(&VerifyRequest::new(
            dir.clone(),
            spawner(&pid, false),
            Duration::from_secs(60),
        ));
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            crate::canon::get(&verdict, "success").and_then(crate::canon::as_bool),
            Some(true),
            "{}",
            crate::canon::stable(&verdict)
        );
        assert!(
            gone_soon(&pid),
            "a process the command left behind is still running"
        );
        crate::workspace::forget(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancel_flag_stops_the_command() {
        let dir = scratch("cancel");
        let flag = Arc::new(AtomicBool::new(false));
        let request = VerifyRequest {
            cancel: Some(Arc::clone(&flag)),
            ..VerifyRequest::new(dir.clone(), slow(20), Duration::from_secs(60))
        };
        let setter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            flag.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let verdict = verify(&request);
        setter.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(15));
        assert_eq!(
            crate::canon::get(&verdict, "cancelled").and_then(crate::canon::as_bool),
            Some(true),
            "{}",
            crate::canon::stable(&verdict)
        );
        assert!(crate::canon::get(&verdict, "timed_out").is_none());
        crate::workspace::forget(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cargo_builds_in_a_reused_target_dir() {
        let dir = scratch("target");
        fs::write(dir.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        let show: Vec<String> = if cfg!(windows) {
            vec!["cmd".into(), "/C".into(), "echo %CARGO_TARGET_DIR%".into()]
        } else {
            vec!["sh".into(), "-c".into(), "echo $CARGO_TARGET_DIR".into()]
        };
        let first = verify(&VerifyRequest::new(
            dir.clone(),
            show.clone(),
            Duration::from_secs(20),
        ));
        let second = verify(&VerifyRequest::new(
            dir.clone(),
            show,
            Duration::from_secs(20),
        ));
        let target = |v: &Value| {
            crate::canon::get(v, "output")
                .and_then(crate::canon::as_str)
                .unwrap()
                .trim()
                .to_string()
        };
        assert!(
            target(&first).ends_with('b'),
            "{}",
            crate::canon::stable(&first)
        );
        assert_eq!(
            target(&first),
            target(&second),
            "the same target dir both times"
        );
        let copy = crate::canon::get(&second, "copy").unwrap();
        assert_eq!(
            crate::canon::get(copy, "files_written").and_then(crate::canon::as_i64),
            Some(0)
        );
        assert_eq!(
            crate::canon::get(copy, "reused").and_then(crate::canon::as_bool),
            Some(true)
        );
        // The reply says where the copy is and how deep a build goes in it.
        let path = crate::canon::get(copy, "path")
            .and_then(crate::canon::as_str)
            .unwrap();
        assert_eq!(
            crate::canon::get(copy, "target").and_then(crate::canon::as_str),
            Some(target(&second).as_str())
        );
        let longest = crate::canon::get(copy, "longest_path")
            .and_then(crate::canon::as_i64)
            .unwrap() as usize;
        let incremental = crate::pathlen::chars(Path::new(&target(&second))) + "/debug/incremental/x-xxxxxxxxxxxxx/s-xxxxxxxxxx-xxxxxxx-xxxxxxxxxxxxxxxxxxxxxxxxx/xxxxxxxxxxxxxxxxxxxxxxxxx.pre-lto.bc".len();
        assert_eq!(
            longest, incremental,
            "a cargo project counts cargo's incremental files ({path})"
        );
        assert_eq!(
            crate::canon::stable(crate::canon::get(&second, "left_behind").unwrap()),
            r#"{"created":0,"deleted":0,"modified":0}"#
        );
        assert_eq!(
            crate::canon::get(&second, "source").and_then(crate::canon::as_str),
            Some("working_tree")
        );
        crate::workspace::forget(&dir);
        let _ = fs::remove_dir_all(&dir);
    }
}
