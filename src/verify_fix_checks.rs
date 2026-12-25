//! Helpers for `verify_fix`: base build-error detection, edit merging, and phase summaries.

use crate::canon;
use crate::harness::Refusal;
use crate::json::Value;
use std::path::Path;

/// Detect compile errors, missing dependencies, and import/collection failures
/// that prevented tests from building or loading on the base commit.
pub(crate) fn detect_base_build_error(combined: &str) -> Option<&'static str> {
    let lower = combined.to_ascii_lowercase();
    const PATTERNS: &[(&str, &str)] = &[
        ("error: could not compile", "Rust compile error"),
        ("error[e", "Rust compiler error"),
        ("unresolved import", "unresolved import"),
        ("no matching package named", "missing Cargo dependency"),
        ("failed to select a version", "missing Cargo dependency"),
        ("cannot find crate", "missing Rust crate"),
        ("failed to load manifest", "broken Cargo manifest"),
        ("aborting due to", "compiler aborted build"),
        ("modulenotfounderror:", "missing Python module"),
        ("importerror:", "Python import error"),
        ("syntaxerror:", "syntax error"),
        ("indentationerror:", "Python indentation error"),
        ("error collecting ", "pytest collection error"),
        ("unittest.loader._failedtest", "unittest import error"),
        ("[build failed]", "Go build failed"),
        ("[setup failed]", "Go test setup failed"),
        ("cannot find package", "missing Go package"),
        ("no required module provides package", "missing Go module"),
        ("cannot find module", "missing JS/Node module"),
        ("err_module_not_found", "missing JS/Node module"),
        ("failed to compile", "compilation failed"),
        ("error ts", "TypeScript compile error"),
        ("fatal error:", "C/C++ compiler error"),
        ("undefined reference to", "linker error"),
        ("ld: symbol(s) not found", "linker error"),
        ("cannot find symbol", "Java compile error"),
        ("error cs", "C# compile error"),
        ("compilation failed", "compilation failed"),
        ("build failed", "build failed"),
    ];
    if let Some(label) = PATTERNS
        .iter()
        .find(|(needle, _)| lower.contains(needle))
        .map(|(_, label)| *label)
    {
        return Some(label);
    }
    if combined.lines().any(is_pytest_error_line) || is_pytest_error_summary(combined) {
        return Some("pytest collection error");
    }
    None
}

/// True when `line` is a pytest collection/setup error line or `=== ERRORS ===`
/// header, never matching generic application logs like `ERROR app.db ...`.
pub(crate) fn is_pytest_error_line(line: &str) -> bool {
    let t = line.trim();
    if t.starts_with("==") && t.ends_with("==") && t.contains(" ERRORS ") {
        return true;
    }
    let Some(rest) = t.strip_prefix("ERROR ") else {
        return false;
    };
    let rest = rest.trim_start();
    if rest.starts_with("collecting ") || rest.starts_with("at setup of ") {
        return true;
    }
    let target = rest.split_whitespace().next().unwrap_or("");
    let file_part = target.split("::").next().unwrap_or(target);
    file_part.ends_with(".py")
}

/// True when pytest emitted an error summary line (e.g. `=== 1 error in 0.02s ===`)
/// inside pytest output.
fn is_pytest_error_summary(combined: &str) -> bool {
    let lines: Vec<&str> = combined.lines().collect();
    let has_ctx = lines.iter().any(|l| {
        let t = l.trim();
        (t.starts_with("==") && t.ends_with("=="))
            || t.starts_with("collected ")
            || t.contains("pytest")
            || is_pytest_error_line(t)
    });
    if !has_ctx {
        return false;
    }
    lines.iter().any(|line| {
        let body = line.trim().trim_matches('=').trim();
        let Some((before_in, after_in)) = body.rsplit_once(" in ") else {
            return false;
        };
        crate::testcounts::is_duration(after_in)
            && crate::testcounts::is_pytest_clauses(before_in)
            && crate::testcounts::count_before(before_in, &["error", "errors"]).is_some()
    })
}

pub(crate) fn all_loader_or_import_errors(failed: &[Value]) -> bool {
    !failed.is_empty()
        && failed.iter().all(|entry| {
            let name = canon::get(entry, "name")
                .and_then(canon::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let excerpt = canon::get(entry, "excerpt")
                .and_then(canon::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            name.contains("_failedtest")
                || excerpt.contains("modulenotfounderror:")
                || excerpt.contains("importerror:")
                || excerpt.contains("syntaxerror:")
                || excerpt.contains("error collecting ")
        })
}

pub(crate) fn build_phase1_edits(
    root: &Path,
    test_files: &[String],
    test_edits: &[(String, String)],
) -> Result<Vec<(String, String)>, Refusal> {
    let mut edits = Vec::new();
    for raw in test_files {
        let clean = crate::walk::norm_slash(raw);
        let escapes = Path::new(raw).is_absolute()
            || raw.contains(':')
            || raw.replace('\\', "/").split('/').any(|p| p == "..")
            || clean.is_empty();
        if escapes {
            return Err(Refusal {
                code: "bad_test_file",
                message: format!("test_files entry {raw:?} must stay relative inside project_root"),
                hint: "Pass project-relative paths in test_files".into(),
            });
        }
        let confined = crate::compact_io::confine_path_in_root(root, raw).map_err(|f| Refusal {
            code: "bad_test_file",
            message: format!("test_files entry {raw:?} rejected: {}", f.message),
            hint: "Pass symlink-free project-relative paths in test_files".into(),
        })?;
        let text = std::fs::read_to_string(&confined).map_err(|e| Refusal {
            code: "bad_test_file",
            message: format!("could not read test file {clean}: {e}"),
            hint: "Ensure every path in test_files exists in the working tree or pass test_edits"
                .into(),
        })?;
        edits.push((clean, text));
    }
    Ok(merge_edits(&edits, test_edits))
}

pub(crate) fn merge_edits(
    first: &[(String, String)],
    second: &[(String, String)],
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = first.to_vec();
    for (path, content) in second {
        let clean = crate::walk::norm_slash(path);
        if let Some(existing) = out
            .iter_mut()
            .find(|(p, _)| crate::walk::norm_slash(p) == clean)
        {
            existing.1 = content.clone();
        } else {
            out.push((path.clone(), content.clone()));
        }
    }
    out
}

pub(crate) fn phase_summary(status: &str, reply: &Value) -> Value {
    let mut out = canon::obj(vec![
        ("status", Value::string(status)),
        (
            "success",
            canon::get(reply, "success")
                .cloned()
                .unwrap_or(Value::Bool(false)),
        ),
    ]);
    for key in [
        "commit",
        "ref",
        "source",
        "elapsed_s",
        "test_counts",
        "test_counts_note",
        "skipped",
        "skipped_tests",
        "skipped_more",
        "failed_tests",
        "test_count_error",
    ] {
        if let Some(val) = canon::get(reply, key) {
            canon::insert(&mut out, key, val.clone());
        }
    }
    out
}

pub(crate) fn ledger_has_status(reply: &Value, status: &str) -> bool {
    canon::get(reply, "tool_ledger")
        .and_then(canon::as_array)
        .map(|rows| {
            rows.iter()
                .any(|r| canon::get(r, "status").and_then(canon::as_str) == Some(status))
        })
        .unwrap_or(false)
}

pub(crate) fn first_cmd_evidence(reply: &Value) -> Option<String> {
    let rows = canon::get(reply, "tool_ledger").and_then(canon::as_array)?;
    rows.iter().rev().find_map(|r| {
        canon::get(r, "evidence")
            .and_then(canon::as_str)
            .map(String::from)
    })
}
