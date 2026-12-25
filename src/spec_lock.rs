//! Idea 1.1: Optional `sigillum spec-lock verify` gate inside `verify_step`.
//!
//! First principles:
//! - Never invoke bare `"sigillum"` off untrusted caller `PATH`; resolve
//!   `sigillum` strictly from sibling `current_exe().parent()` / canonical
//!   `~/.cargo/bin` (and `ssh-keygen` strictly from trusted OS locations).
//! - Validate `# repo-id:` from `.sigillum/spec-lock.manifest` against the real
//!   source `project_root` (`git-root:` / `git-unborn:` / `dir:`, matching
//!   `Sigillum/src/spec_lock_repo.rs`) so Trammel's non-git scratch workspace
//!   (`ws_tree`) passes on real `sigillum spec-lock init` repos while cross-repo
//!   replay still fails closed.
//! - Verify detached `.sig` signatures (when present) via trusted `sigillum` /
//!   `ssh-keygen` and verify every locked path's `sha256-c1` hash against
//!   `ws_tree` (enforcing symlink/reparse confinement in BOTH `project_root` and
//!   `ws_tree`).

use crate::canon;
use crate::git_meta::{detect_git_repo_id, repo_identity};
use crate::json::Value;
use crate::snapshot::is_symlink_or_reparse;
use crate::trust_exec::{verify_detached_spec_lock_sig, SPEC_LOCK_NAMESPACE};
use crate::velum::crypto::sha256_hex;
use crate::velum::stamp::{canonicalise, hash as velum_stamp_hash, Scheme, Stamp};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;

/// Outcome of optional Idea 1.1 `sigillum spec-lock verify` inside `verify_step`.
#[derive(Clone, Debug)]
pub struct SpecLockReport {
    pub verified: bool,
    pub method: String,
    pub manifest: String,
    pub checked_files: usize,
    pub failures: Vec<String>,
}

impl SpecLockReport {
    pub fn to_value(&self) -> Value {
        canon::obj(vec![
            ("verified", Value::Bool(self.verified)),
            ("method", Value::string(&self.method)),
            ("manifest", Value::string(&self.manifest)),
            ("checked_files", Value::Int(self.checked_files as i64)),
            (
                "failures",
                Value::Array(self.failures.iter().cloned().map(Value::String).collect()),
            ),
        ])
    }
}

/// Verify spec-lock integrity via `sigillum spec-lock verify --json` when
/// available, or pure-`std` `sha256-c1` manifest verification directly against
/// `.sigillum/spec-lock.manifest`.
pub fn verify_spec_lock(root: &Path, manifest_override: Option<&str>) -> SpecLockReport {
    verify_spec_lock_in(root, root, manifest_override)
}

/// Sandbox-aware spec-lock verification: enforces path confinement (including
/// symlink/junction checks) against BOTH `project_root` and `ws_tree`, validates
/// `# repo-id:` against `project_root`, verifies `.sig` (when present) via
/// trusted `sigillum` / `ssh-keygen`, and verifies every locked file in `ws_tree`.
pub fn verify_spec_lock_in(
    ws_tree: &Path,
    project_root: &Path,
    manifest_override: Option<&str>,
) -> SpecLockReport {
    verify_spec_lock_with_signers(ws_tree, project_root, manifest_override, None)
}

/// Same as [`verify_spec_lock_in`] with an optional explicit `allowed_signers` path
/// for deterministic signed-manifest testing.
pub fn verify_spec_lock_with_signers(
    ws_tree: &Path,
    project_root: &Path,
    manifest_override: Option<&str>,
    signers_override: Option<&Path>,
) -> SpecLockReport {
    let rel_manifest = manifest_override.unwrap_or(".sigillum/spec-lock.manifest");
    let fail = |msg: String| SpecLockReport {
        verified: false,
        method: "manifest".into(),
        manifest: rel_manifest.into(),
        checked_files: 0,
        failures: vec![msg],
    };
    if let Err(err) = crate::compact_io::confine_path_in_root(project_root, rel_manifest) {
        return fail(format!(
            "spec-lock manifest escapes project_root: {}",
            err.message
        ));
    }
    let manifest_path = match crate::compact_io::confine_path_in_root(ws_tree, rel_manifest) {
        Ok(p) => p,
        Err(err) => {
            return fail(format!(
                "spec-lock manifest escapes project_root: {}",
                err.message
            ));
        }
    };
    let meta = match std::fs::symlink_metadata(&manifest_path) {
        Ok(m) if is_symlink_or_reparse(&m) => {
            return fail(format!(
                "spec-lock manifest is a symbolic link at {}",
                manifest_path.display()
            ));
        }
        Ok(m) if m.is_file() => m,
        _ => {
            return fail(format!(
                "spec-lock manifest not found at {}",
                manifest_path.display()
            ));
        }
    };
    if meta.len() > MAX_MANIFEST_BYTES {
        return fail(format!(
            "spec-lock manifest exceeds maximum size ({} > {MAX_MANIFEST_BYTES})",
            meta.len()
        ));
    }
    verify_manifest_builtin(
        ws_tree,
        project_root,
        &manifest_path,
        rel_manifest,
        manifest_override.is_none(),
        signers_override,
    )
}

/// Parse `sigillum spec-lock verify --json` output fail-closed.
///
/// Supports Sigillum's canonical schema (`{"schema_version": 1, "status": "ok"|"not_configured"|...,
/// "signature_verified": bool, "locked_count": N, "violations": [...]}`) as well as legacy
/// `verified`/`ok`/`checked`/`checked_files` shapes. Never defaults to `verified: true` on
/// missing fields, `"not_configured"`, non-empty `violations`, or malformed JSON.
pub fn parse_sigillum_cli_output(
    exit_ok: bool,
    stdout: &str,
    stderr: &str,
    rel_manifest: &str,
) -> SpecLockReport {
    let parsed = match crate::json::parse(stdout.trim()) {
        Ok(v) if matches!(v, Value::Object(_)) => v,
        _ => {
            let detail = if !stderr.is_empty() {
                stderr.to_string()
            } else if !stdout.is_empty() {
                format!("malformed sigillum JSON output: {stdout}")
            } else {
                "sigillum spec-lock verify emitted empty output".into()
            };
            return SpecLockReport {
                verified: false,
                method: "sigillum_cli".into(),
                manifest: rel_manifest.into(),
                checked_files: 0,
                failures: vec![detail],
            };
        }
    };
    let status = canon::get(&parsed, "status").and_then(canon::as_str);
    let verified_bool = canon::get(&parsed, "verified").and_then(canon::as_bool);
    let ok_bool = canon::get(&parsed, "ok").and_then(canon::as_bool);
    let violations = canon::get(&parsed, "violations").and_then(canon::as_array);
    let has_violations = violations.is_some_and(|arr| !arr.is_empty());

    let explicit_positive = status.is_some_and(|s| s.eq_ignore_ascii_case("ok"))
        || verified_bool == Some(true)
        || ok_bool == Some(true);
    let explicit_negative = status.is_some_and(|s| !s.eq_ignore_ascii_case("ok"))
        || verified_bool == Some(false)
        || ok_bool == Some(false)
        || has_violations;
    let verified = exit_ok && explicit_positive && !explicit_negative;

    let checked_files = canon::get(&parsed, "locked_count")
        .or_else(|| canon::get(&parsed, "checked"))
        .or_else(|| canon::get(&parsed, "checked_files"))
        .and_then(canon::as_i64)
        .unwrap_or(0)
        .max(0) as usize;

    let mut failures = Vec::new();
    if !verified {
        if let Some(arr) = violations {
            for item in arr {
                if let Some(s) = canon::as_str(item) {
                    failures.push(s.to_string());
                } else {
                    failures.push(canon::stable(item));
                }
            }
        }
        if failures.is_empty() {
            if let Some(st) = status.filter(|s| !s.eq_ignore_ascii_case("ok")) {
                failures.push(format!("sigillum spec-lock verify status={st}"));
            } else if !stderr.is_empty() {
                failures.push(stderr.to_string());
            } else if !exit_ok {
                failures.push("sigillum spec-lock verify exited non-zero".into());
            } else {
                failures.push(
                    "sigillum spec-lock verify lacked explicit positive status/verified confirmation".into(),
                );
            }
        }
    }
    SpecLockReport {
        verified,
        method: "sigillum_cli".into(),
        manifest: rel_manifest.into(),
        checked_files,
        failures,
    }
}

struct ParsedManifest {
    entries: BTreeMap<String, String>,
    repo_id: Option<String>,
}

fn read_capped_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("could not read manifest: {e}"))?;
    let mut buf = Vec::new();
    f.take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("could not read manifest: {e}"))?;
    if buf.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(format!(
            "spec-lock manifest exceeds maximum size ({MAX_MANIFEST_BYTES})"
        ));
    }
    Ok(buf)
}

fn verify_manifest_builtin(
    ws_tree: &Path,
    project_root: &Path,
    manifest_path: &Path,
    rel_manifest: &str,
    strict_sigillum_format: bool,
    signers_override: Option<&Path>,
) -> SpecLockReport {
    let fail = |msg: String, checked: usize| SpecLockReport {
        verified: false,
        method: "builtin_sha256_c1".into(),
        manifest: rel_manifest.into(),
        checked_files: checked,
        failures: vec![msg],
    };
    let raw_bytes = match read_capped_bytes(manifest_path) {
        Ok(b) => b,
        Err(e) => return fail(e, 0),
    };
    let parsed = match parse_manifest(&raw_bytes, strict_sigillum_format) {
        Ok(p) => p,
        Err(e) => return fail(e, 0),
    };
    let entries = parsed.entries;
    if entries.is_empty() {
        return fail("spec-lock manifest has zero entries".into(), 0);
    }

    // Validate `# repo-id:` against the real source `project_root` (matching
    // `Sigillum/src/spec_lock_repo.rs` git-root:/git-unborn:/dir: identity).
    let rel_sig = format!("{rel_manifest}.sig");
    let sig_candidate = ws_tree.join(&rel_sig);
    let sig_meta = std::fs::symlink_metadata(&sig_candidate);
    let sig_exists = sig_meta.is_ok();
    let live_repo_id = repo_identity(project_root);
    if let Some(ref bound_id) = parsed.repo_id {
        if bound_id != &live_repo_id {
            return fail(
                format!(
                    "spec-lock manifest repo-id mismatch: bound to {bound_id}, repository is {live_repo_id}"
                ),
                entries.len(),
            );
        }
    } else if sig_exists && detect_git_repo_id(project_root).is_some() {
        return fail(
            "signed spec-lock manifest in git repository is missing # repo-id binding".into(),
            entries.len(),
        );
    }

    let mut method = "builtin_sha256_c1";
    if sig_exists {
        let confined_sig = match crate::compact_io::confine_path_in_root(ws_tree, &rel_sig) {
            Ok(p) => p,
            Err(e) => {
                return fail(
                    format!("spec-lock signature path rejected: {}", e.message),
                    entries.len(),
                )
            }
        };
        if let Err(e) = verify_detached_spec_lock_sig(
            manifest_path,
            &confined_sig,
            &raw_bytes,
            signers_override,
        ) {
            return fail(e, entries.len());
        }
        method = "sigillum_verified_ws";
    }

    let mut failures = Vec::new();
    for (rel, expected_stamp) in &entries {
        if let Err(fail) = crate::compact_io::confine_path_in_root(project_root, rel) {
            failures.push(format!(
                "locked spec entry escapes project_root ({rel}): {}",
                fail.message
            ));
            continue;
        }
        let target = match crate::compact_io::confine_path_in_root(ws_tree, rel) {
            Ok(p) => p,
            Err(fail) => {
                failures.push(format!(
                    "locked spec entry escapes project_root ({rel}): {}",
                    fail.message
                ));
                continue;
            }
        };
        let Ok(tmeta) = std::fs::symlink_metadata(&target) else {
            failures.push(format!("locked spec file missing: {rel}"));
            continue;
        };
        if is_symlink_or_reparse(&tmeta) || !tmeta.is_file() {
            failures.push(format!("locked spec path is not a regular file: {rel}"));
            continue;
        }
        let Ok(bytes) = std::fs::read(&target) else {
            failures.push(format!("locked spec file unreadable: {rel}"));
            continue;
        };
        let actual = if expected_stamp.starts_with("sha256-c1:") {
            match velum_stamp_hash(&bytes, Scheme::C1) {
                Ok(stamp) if stamp.to_string().eq_ignore_ascii_case(expected_stamp) => continue,
                Ok(stamp) => stamp.to_string(),
                Err(err) => format!("invalid-utf8:{err}"),
            }
        } else if let Some(exp_raw) = expected_stamp.strip_prefix("sha256:") {
            let digest = sha256_hex(&bytes);
            if digest.eq_ignore_ascii_case(exp_raw) {
                continue;
            }
            format!("sha256:{digest}")
        } else {
            let digest = sha256_hex(&bytes);
            if digest.eq_ignore_ascii_case(expected_stamp) {
                continue;
            }
            digest
        };
        failures.push(format!(
            "spec-lock drift on {rel}: expected {expected_stamp}, actual {actual}"
        ));
    }
    SpecLockReport {
        verified: failures.is_empty(),
        method: method.into(),
        manifest: rel_manifest.into(),
        checked_files: entries.len(),
        failures,
    }
}

fn parse_manifest(bytes: &[u8], strict_sigillum: bool) -> Result<ParsedManifest, String> {
    let canon = canonicalise(bytes, Scheme::C1).map_err(|e| format!("spec-lock manifest: {e}"))?;
    let text =
        String::from_utf8(canon).map_err(|_| "spec-lock manifest is not UTF-8".to_string())?;
    if !strict_sigillum {
        if let Ok(doc) = crate::json::parse(text.trim()) {
            let mut out = BTreeMap::new();
            if let Some(Value::Object(files)) = canon::get(&doc, "files") {
                for (path, stamp) in files {
                    if let Some(s) = canon::as_str(stamp) {
                        out.insert(path.clone(), s.to_string());
                    }
                }
            }
            if let Some(Value::Array(items)) = canon::get(&doc, "entries") {
                for item in items {
                    let p = canon::get(item, "path").and_then(canon::as_str);
                    let s = canon::get(item, "stamp")
                        .or_else(|| canon::get(item, "sha256"))
                        .and_then(canon::as_str);
                    if let (Some(p), Some(s)) = (p, s) {
                        out.insert(p.to_string(), s.to_string());
                    }
                }
            }
            if !out.is_empty() {
                return Ok(ParsedManifest {
                    entries: out,
                    repo_id: None,
                });
            }
        }
    }
    let mut entries = BTreeMap::new();
    let mut repo_id: Option<String> = None;
    for (idx, line) in text.lines().enumerate() {
        let n = idx + 1;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(comment) = trimmed.strip_prefix('#') {
            let body = comment.trim();
            if let Some(ns) = body.strip_prefix("signers-namespace:") {
                let ns = ns.trim();
                if ns != SPEC_LOCK_NAMESPACE {
                    return Err(format!(
                        "spec-lock manifest line {n}: unexpected signers-namespace {ns:?}"
                    ));
                }
            } else if let Some(rid) = body.strip_prefix("repo-id:") {
                let rid = rid.trim();
                if rid.is_empty() || rid.chars().any(char::is_whitespace) {
                    return Err(format!(
                        "spec-lock manifest line {n}: invalid repo-id {rid:?}"
                    ));
                }
                if repo_id.replace(rid.to_string()).is_some() {
                    return Err(format!(
                        "spec-lock manifest line {n}: duplicate repo-id header"
                    ));
                }
            }
            continue;
        }
        if strict_sigillum {
            let Some((stamp_str, path)) = line.split_once("  ") else {
                return Err(format!(
                    "spec-lock manifest line {n}: expected `<stamp>  <path>` (two spaces)"
                ));
            };
            let parsed_stamp =
                Stamp::parse(stamp_str).map_err(|e| format!("spec-lock manifest line {n}: {e}"))?;
            if parsed_stamp.scheme != Scheme::C1 {
                return Err(format!(
                    "spec-lock manifest line {n}: spec-lock requires sha256-c1 stamps"
                ));
            }
            if path.is_empty() || path.contains('\\') || path.trim() != path {
                return Err(format!(
                    "spec-lock manifest line {n}: path {path:?} is not in canonical manifest form"
                ));
            }
            if entries
                .insert(path.to_string(), parsed_stamp.to_string())
                .is_some()
            {
                return Err(format!(
                    "spec-lock manifest line {n}: duplicate path {path}"
                ));
            }
        } else {
            let mut parts = trimmed.splitn(2, char::is_whitespace);
            let Some(stamp_s) = parts.next() else {
                continue;
            };
            let Some(path) = parts.next().map(str::trim).filter(|p| !p.is_empty()) else {
                return Err(format!("spec-lock manifest line {n}: missing path"));
            };
            entries.insert(path.replace('\\', "/"), stamp_s.to_string());
        }
    }
    Ok(ParsedManifest { entries, repo_id })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_sigillum_cli_handles_canonical_schema_fail_closed() {
        let ok = parse_sigillum_cli_output(
            true,
            r#"{"schema_version":1,"status":"ok","signature_verified":true,"locked_count":3,"violations":[]}"#,
            "",
            ".sigillum/spec-lock.manifest",
        );
        assert!(ok.verified);
        assert_eq!(ok.checked_files, 3);
        assert!(ok.failures.is_empty());

        let not_cfg = parse_sigillum_cli_output(
            true,
            r#"{"schema_version":1,"status":"not_configured","signature_verified":false,"locked_count":0,"violations":[]}"#,
            "",
            ".sigillum/spec-lock.manifest",
        );
        assert!(!not_cfg.verified);
        assert_eq!(not_cfg.checked_files, 0);

        let drift = parse_sigillum_cli_output(
            true,
            r#"{"schema_version":1,"status":"drift","signature_verified":true,"locked_count":2,"violations":["specs/core.md drifted"]}"#,
            "",
            ".sigillum/spec-lock.manifest",
        );
        assert!(!drift.verified);
        assert_eq!(drift.checked_files, 2);
        assert_eq!(drift.failures, vec!["specs/core.md drifted"]);

        let malformed =
            parse_sigillum_cli_output(true, "not json", "", ".sigillum/spec-lock.manifest");
        assert!(!malformed.verified);

        let legacy = parse_sigillum_cli_output(
            true,
            r#"{"verified":true,"checked":4}"#,
            "",
            ".sigillum/spec-lock.manifest",
        );
        assert!(legacy.verified);
        assert_eq!(legacy.checked_files, 4);
    }
}
