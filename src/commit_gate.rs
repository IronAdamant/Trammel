//! Idea 1.12 Phase 1 Commit Verification Helpers.
//!
//! First principles:
//! - Before sealing a wave commit into `HEAD`, verify exact staged-set parity
//!   against the declared `write_set` (aborting on `staged_set_parity_mismatch`),
//!   run a zero-exemption staged secret scan (`velum::privacy` strict mode),
//!   and run `git diff --cached --check`.
//! - Never execute redundant pre-flight `gpg-agent` probes; instead perform
//!   direct commit-time `git verify-commit HEAD` verification.
//! - If signing fails or times out during commit execution, leave `.git/index`
//!   and the commit message file completely intact so the operator can finish
//!   signing without losing staged state.
//! - Every git command goes through `crate::gitref::git_cmd` so
//!   `--no-optional-locks` and `GIT_OPTIONAL_LOCKS=0` are always enforced.

use crate::canon;
use crate::contract::Failure;
use crate::gitref::git_cmd;
use crate::json::Value;
use crate::velum::privacy::{self, PrivacyMode};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// Options for Phase 1 commit verification and optional commit execution.
#[derive(Clone, Debug, Default)]
pub struct CommitPhase1Options {
    pub write_set: Vec<String>,
    pub verify_head_signature: bool,
    pub execute_commit: bool,
    pub commit_msg_file: Option<PathBuf>,
    pub commit_message: Option<String>,
    pub sign_timeout_s: u64,
    pub gpg_sign: Option<bool>,
}

impl CommitPhase1Options {
    pub fn from_value(v: &Value) -> Self {
        let write_set = canon::get(v, "write_set")
            .and_then(canon::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(canon::as_str)
                    .map(normalize_rel)
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let verify_head_signature = canon::get(v, "verify_head_signature")
            .and_then(canon::as_bool)
            .unwrap_or(false);
        let execute_commit = canon::get(v, "execute_commit")
            .and_then(canon::as_bool)
            .unwrap_or(false);
        let commit_msg_file = canon::get(v, "commit_msg_file")
            .and_then(canon::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        let commit_message = canon::get(v, "commit_message")
            .and_then(canon::as_str)
            .map(String::from);
        let sign_timeout_s = canon::get(v, "sign_timeout_s")
            .and_then(canon::as_i64)
            .map(|n| n.clamp(1, 300) as u64)
            .unwrap_or(30);
        let gpg_sign = canon::get(v, "gpg_sign").and_then(canon::as_bool);
        Self {
            write_set,
            verify_head_signature,
            execute_commit,
            commit_msg_file,
            commit_message,
            sign_timeout_s,
            gpg_sign,
        }
    }
}

/// Run Phase 1 commit verification against the git index of `root`.
pub fn verify_commit_phase1(root: &Path, opts: &CommitPhase1Options) -> Result<Value, Failure> {
    let staged = staged_files(root)?;
    let deleted = staged_deleted_files(root)?;

    // 1. Exact staged-set parity against declared write_set.
    let expected: BTreeSet<String> = opts.write_set.iter().map(|s| normalize_rel(s)).collect();
    let actual: BTreeSet<String> = staged.iter().cloned().collect();
    let mut unexpected_staged = Vec::new();
    let mut missing_staged = Vec::new();
    if !expected.is_empty() {
        for p in &actual {
            if !expected.contains(p) {
                unexpected_staged.push(p.clone());
            }
        }
        for p in &expected {
            if !actual.contains(p) {
                missing_staged.push(p.clone());
            }
        }
        if !unexpected_staged.is_empty() || !missing_staged.is_empty() {
            return Ok(canon::obj(vec![
                ("ok", Value::Bool(false)),
                ("error", Value::string("staged_set_parity_mismatch")),
                ("staged_files", str_list(&staged)),
                ("write_set", str_list(&opts.write_set)),
                ("unexpected_staged", str_list(&unexpected_staged)),
                ("missing_staged", str_list(&missing_staged)),
                ("index_preserved", Value::Bool(true)),
                (
                    "hint",
                    Value::string(
                        "Stage ONLY the exact declared write_set paths before Phase 1 commit",
                    ),
                ),
            ]));
        }
    }

    // 2. Zero-exemption staged secret scan via velum::privacy (Strict mode).
    let mut secret_findings = Vec::new();
    for path in &staged {
        if deleted.contains(path) {
            continue;
        }
        let bytes = read_staged_blob(root, path)?;
        let text = String::from_utf8_lossy(&bytes);
        match privacy::redact(&text, PrivacyMode::Strict) {
            Ok(res) if res.rejected || !res.findings.is_empty() => {
                let mut rules: Vec<String> = res.findings.into_iter().map(|f| f.rule).collect();
                rules.sort();
                rules.dedup();
                secret_findings.push(canon::obj(vec![
                    ("path", Value::string(path)),
                    ("rules", str_list(&rules)),
                ]));
            }
            Ok(_) => {}
            Err(err) => {
                secret_findings.push(canon::obj(vec![
                    ("path", Value::string(path)),
                    ("rules", str_list(&[format!("privacy_error:{err}")])),
                ]));
            }
        }
    }
    if !secret_findings.is_empty() {
        return Ok(canon::obj(vec![
            ("ok", Value::Bool(false)),
            ("error", Value::string("staged_secret_detected")),
            ("staged_files", str_list(&staged)),
            ("zero_exemption_secret_scan_passed", Value::Bool(false)),
            ("secret_findings", Value::Array(secret_findings)),
            ("index_preserved", Value::Bool(true)),
            (
                "hint",
                Value::string("Remove or redact secrets from staged blobs before committing"),
            ),
        ]));
    }

    // 3. `git diff --cached --check` (conflict markers & trailing whitespace).
    let check_out = git_cmd(root)
        .args(["diff", "--cached", "--check"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Failure::new("git_failed", format!("git diff --cached --check: {e}"), ""))?;
    if !check_out.status.success() {
        let detail = format!(
            "{}\n{}",
            String::from_utf8_lossy(&check_out.stdout).trim(),
            String::from_utf8_lossy(&check_out.stderr).trim()
        )
        .trim()
        .to_string();
        return Ok(canon::obj(vec![
            ("ok", Value::Bool(false)),
            ("error", Value::string("staged_diff_check_failed")),
            ("staged_files", str_list(&staged)),
            ("zero_exemption_secret_scan_passed", Value::Bool(true)),
            ("diff_check_passed", Value::Bool(false)),
            ("diff_check_output", Value::string(detail)),
            ("index_preserved", Value::Bool(true)),
        ]));
    }

    // 4. Optional direct commit execution (zero pre-flight gpg-agent probes;
    //    preserves .git/index and commit_msg_file intact on signing failure/timeout).
    let mut commit_executed = false;
    let mut head_sha = git_head_sha(root);
    if opts.execute_commit {
        let msg_path = resolve_msg_file(root, opts.commit_msg_file.as_deref())?;
        if let Some(msg) = &opts.commit_message {
            if let Some(parent) = msg_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(&msg_path, msg).map_err(|e| {
                Failure::new(
                    "commit_msg_write",
                    format!("could not write {}: {e}", msg_path.display()),
                    "Check commit message file permissions",
                )
            })?;
        }
        if !msg_path.is_file() {
            return Err(Failure::new(
                "missing_commit_msg",
                format!("commit message file {} does not exist", msg_path.display()),
                "Provide commit_message or an existing commit_msg_file",
            ));
        }
        let mut cmd = git_cmd(root);
        cmd.arg("commit").arg("-F").arg(&msg_path);
        match opts.gpg_sign {
            Some(true) => {
                cmd.arg("-S");
            }
            Some(false) => {
                cmd.arg("--no-gpg-sign");
            }
            None => {}
        }
        let timeout = Duration::from_secs(opts.sign_timeout_s.max(1));
        let run = run_git_bounded(cmd, timeout)?;
        if !run.success {
            // Preserve `.git/index` and `msg_path` completely untouched.
            return Ok(canon::obj(vec![
                ("ok", Value::Bool(false)),
                ("error", Value::string("commit_sign_failed_or_timeout")),
                ("commit_paused", Value::Bool(true)),
                ("timed_out", Value::Bool(run.timed_out)),
                ("index_preserved", Value::Bool(true)),
                ("commit_msg_file_preserved", Value::Bool(msg_path.is_file())),
                (
                    "commit_msg_file",
                    Value::string(msg_path.display().to_string()),
                ),
                ("staged_files", str_list(&staged)),
                ("output", Value::string(run.combined)),
                (
                    "hint",
                    Value::string(
                        "Engage CoordinationHub commit_pause; .git/index and commit_msg_file remain intact for operator signing",
                    ),
                ),
            ]));
        }
        commit_executed = true;
        head_sha = git_head_sha(root);
    }

    // 5. Direct commit-time `git verify-commit HEAD` (zero pre-flight gpg-agent probes).
    let mut signature_verified: Option<bool> = None;
    let mut verify_output = String::new();
    if opts.verify_head_signature {
        let out = git_cmd(root)
            .args(["verify-commit", "HEAD"])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| Failure::new("git_failed", format!("git verify-commit HEAD: {e}"), ""))?;
        verify_output = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        )
        .trim()
        .to_string();
        signature_verified = Some(out.status.success());
        if !out.status.success() {
            return Ok(canon::obj(vec![
                ("ok", Value::Bool(false)),
                ("error", Value::string("head_signature_unverified")),
                ("staged_files", str_list(&staged)),
                ("zero_exemption_secret_scan_passed", Value::Bool(true)),
                ("diff_check_passed", Value::Bool(true)),
                ("commit_executed", Value::Bool(commit_executed)),
                (
                    "head_sha",
                    head_sha.map(Value::String).unwrap_or(Value::Null),
                ),
                ("signature_verified", Value::Bool(false)),
                ("verify_commit_output", Value::string(verify_output)),
                ("preflight_gpg_probes_run", Value::Int(0)),
            ]));
        }
    }

    Ok(canon::obj(vec![
        ("ok", Value::Bool(true)),
        ("staged_files", str_list(&staged)),
        ("staged_parity_ok", Value::Bool(true)),
        ("zero_exemption_secret_scan_passed", Value::Bool(true)),
        ("diff_check_passed", Value::Bool(true)),
        ("commit_executed", Value::Bool(commit_executed)),
        (
            "head_sha",
            head_sha.map(Value::String).unwrap_or(Value::Null),
        ),
        (
            "signature_verified",
            signature_verified.map(Value::Bool).unwrap_or(Value::Null),
        ),
        ("verify_commit_output", Value::string(verify_output)),
        ("preflight_gpg_probes_run", Value::Int(0)),
    ]))
}

struct BoundedGit {
    success: bool,
    timed_out: bool,
    combined: String,
}

fn run_git_bounded(
    mut cmd: std::process::Command,
    timeout: Duration,
) -> Result<BoundedGit, Failure> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::killtree::prepare(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| Failure::new("git_failed", format!("spawn git commit: {e}"), ""))?;
    let tree = crate::killtree::Tree::adopt(&child);
    // Drain stdout/stderr concurrently so hooks emitting >64 KiB never deadlock on full OS pipes.
    let (stdout, out_reader) = crate::harness::drain(child.stdout.take());
    let (stderr, err_reader) = crate::harness::drain(child.stderr.take());
    let start = Instant::now();
    loop {
        if start.elapsed() > timeout {
            tree.stop();
            let _ = child.kill();
            let _ = child.wait();
            crate::harness::join_briefly(out_reader, err_reader);
            return Ok(BoundedGit {
                success: false,
                timed_out: true,
                combined: format!("git commit timed out after {}s", timeout.as_secs()),
            });
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                tree.stop();
                crate::harness::join_briefly(out_reader, err_reader);
                let combined = format!(
                    "{}\n{}",
                    crate::harness::text_of(&stdout).trim(),
                    crate::harness::text_of(&stderr).trim()
                )
                .trim()
                .to_string();
                return Ok(BoundedGit {
                    success: status.success(),
                    timed_out: false,
                    combined,
                });
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(err) => {
                tree.stop();
                crate::harness::join_briefly(out_reader, err_reader);
                return Err(Failure::new("git_failed", err.to_string(), ""));
            }
        }
    }
}

fn staged_files(root: &Path) -> Result<Vec<String>, Failure> {
    let out = git_cmd(root)
        .args(["diff", "--cached", "--name-only", "-z"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Failure::new("git_failed", format!("git diff --cached: {e}"), ""))?;
    if !out.status.success() {
        return Err(Failure::new(
            "git_failed",
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
            "Run commit-verify inside a git repository",
        ));
    }
    let mut list: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .map(normalize_rel)
        .filter(|s| !s.is_empty())
        .collect();
    list.sort();
    list.dedup();
    Ok(list)
}

fn staged_deleted_files(root: &Path) -> Result<BTreeSet<String>, Failure> {
    let out = git_cmd(root)
        .args(["diff", "--cached", "--diff-filter=D", "--name-only", "-z"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Failure::new("git_failed", format!("git diff --cached -D: {e}"), ""))?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .map(normalize_rel)
        .filter(|s| !s.is_empty())
        .collect())
}

fn read_staged_blob(root: &Path, rel: &str) -> Result<Vec<u8>, Failure> {
    let out = git_cmd(root)
        .args(["show", &format!(":{rel}")])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Failure::new("git_failed", format!("git show :{rel}: {e}"), ""))?;
    if !out.status.success() {
        return Err(Failure::new(
            "git_failed",
            format!(
                "could not read staged blob :{rel}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
            "",
        ));
    }
    Ok(out.stdout)
}

fn git_head_sha(root: &Path) -> Option<String> {
    let out = git_cmd(root)
        .args(["rev-parse", "--verify", "-q", "HEAD"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

fn resolve_msg_file(root: &Path, explicit: Option<&Path>) -> Result<PathBuf, Failure> {
    let raw = match explicit {
        Some(p) => p.to_string_lossy().into_owned(),
        None => ".swarmwork/commit_msg.txt".to_string(),
    };
    crate::compact_io::confine_writable_path_in_root(root, &raw, &[".git", ".trammel", ".sigillum"])
}

/// Parse CLI flags for `trammel commit-verify` into [`CommitPhase1Options`].
pub fn options_from_cli(
    args: &[String],
    flag_val: impl Fn(&[String], &str) -> Option<String>,
) -> CommitPhase1Options {
    let write_set = flag_val(args, "--write-set")
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let gpg_sign = if args.iter().any(|a| a == "--gpg-sign") {
        Some(true)
    } else if args.iter().any(|a| a == "--no-gpg-sign") {
        Some(false)
    } else {
        None
    };
    CommitPhase1Options {
        write_set,
        verify_head_signature: args.iter().any(|a| a == "--verify-head-signature"),
        execute_commit: args.iter().any(|a| a == "--execute-commit"),
        commit_msg_file: flag_val(args, "--commit-msg-file").map(PathBuf::from),
        commit_message: flag_val(args, "--commit-message"),
        sign_timeout_s: flag_val(args, "--sign-timeout-s")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(30),
        gpg_sign,
    }
}

fn normalize_rel(raw: &str) -> String {
    crate::walk::norm_slash(&raw.trim().replace('\\', "/"))
}

fn str_list(items: &[String]) -> Value {
    Value::Array(items.iter().cloned().map(Value::String).collect())
}
