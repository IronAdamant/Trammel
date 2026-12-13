//! Uniform 5-state honest tool ledger (`IDEA-14`, Contract 1).
//!
//! Every verification reply and stored receipt carries a `tool_ledger` array
//! whose entries obey the suite-wide schema shared with Chisel, Probatio,
//! Adsertio, and Mem-Harness:
//! `[{ "tool": "<name>", "status": "PASS|FAIL|NOT_INSTALLED|UNSUPPORTED_ENV|NOT_RUN", "evidence": "<single-line proof>" }]`.

use crate::canon;
use crate::json::Value;

pub const MAX_TOOL_CHARS: usize = 120;
pub const MAX_EVIDENCE_CHARS: usize = 300;

/// Exact 5-state uppercase status vocabulary (Contract 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedgerStatus {
    Pass,
    Fail,
    NotInstalled,
    UnsupportedEnv,
    NotRun,
}

impl LedgerStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            LedgerStatus::Pass => "PASS",
            LedgerStatus::Fail => "FAIL",
            LedgerStatus::NotInstalled => "NOT_INSTALLED",
            LedgerStatus::UnsupportedEnv => "UNSUPPORTED_ENV",
            LedgerStatus::NotRun => "NOT_RUN",
        }
    }

    pub fn parse(raw: &str) -> Option<LedgerStatus> {
        match raw {
            "PASS" => Some(LedgerStatus::Pass),
            "FAIL" => Some(LedgerStatus::Fail),
            "NOT_INSTALLED" => Some(LedgerStatus::NotInstalled),
            "UNSUPPORTED_ENV" => Some(LedgerStatus::UnsupportedEnv),
            "NOT_RUN" => Some(LedgerStatus::NotRun),
            _ => None,
        }
    }
}

/// One validated `tool_ledger` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerEntry {
    pub tool: String,
    pub status: LedgerStatus,
    pub evidence: String,
}

impl LedgerEntry {
    /// Construct a single-line, length-capped ledger entry.
    pub fn new(
        tool: impl AsRef<str>,
        status: LedgerStatus,
        evidence: impl AsRef<str>,
    ) -> LedgerEntry {
        let tool = sanitize_line(tool.as_ref(), MAX_TOOL_CHARS, "unknown");
        let evidence = sanitize_line(evidence.as_ref(), MAX_EVIDENCE_CHARS, status.as_str());
        LedgerEntry {
            tool,
            status,
            evidence,
        }
    }

    pub fn value(&self) -> Value {
        canon::obj(vec![
            ("tool", Value::string(self.tool.clone())),
            ("status", Value::string(self.status.as_str())),
            ("evidence", Value::string(self.evidence.clone())),
        ])
    }
}

/// Serialize ledger entries into the JSON array placed at top-level `"tool_ledger"`.
pub fn to_value(entries: &[LedgerEntry]) -> Value {
    Value::Array(entries.iter().map(LedgerEntry::value).collect())
}

/// Validate a JSON `"tool_ledger"` array against Contract 1 invariants.
pub fn validate(value: &Value) -> Result<(), String> {
    let items =
        canon::as_array(value).ok_or_else(|| "tool_ledger must be a JSON array".to_string())?;
    for (idx, item) in items.iter().enumerate() {
        let tool = canon::get(item, "tool")
            .and_then(canon::as_str)
            .ok_or_else(|| format!("tool_ledger[{idx}].tool must be a string"))?;
        if tool.trim().is_empty()
            || tool.contains('\n')
            || tool.contains('\r')
            || tool.chars().count() > MAX_TOOL_CHARS
        {
            return Err(format!("tool_ledger[{idx}].tool violates single-line non-empty <= {MAX_TOOL_CHARS} char rule"));
        }
        let status = canon::get(item, "status")
            .and_then(canon::as_str)
            .ok_or_else(|| format!("tool_ledger[{idx}].status must be a string"))?;
        if LedgerStatus::parse(status).is_none() {
            return Err(format!("tool_ledger[{idx}].status {status:?} is not one of PASS|FAIL|NOT_INSTALLED|UNSUPPORTED_ENV|NOT_RUN"));
        }
        let evidence = canon::get(item, "evidence")
            .and_then(canon::as_str)
            .ok_or_else(|| format!("tool_ledger[{idx}].evidence must be a string"))?;
        if evidence.trim().is_empty()
            || evidence.contains('\n')
            || evidence.contains('\r')
            || evidence.chars().count() > MAX_EVIDENCE_CHARS
        {
            return Err(format!("tool_ledger[{idx}].evidence violates single-line non-empty <= {MAX_EVIDENCE_CHARS} char rule"));
        }
    }
    Ok(())
}

/// Detect host/OS/environment incompatibility errors from command stderr/stdout
/// so the ledger reports `UNSUPPORTED_ENV` with the live probe reason.
pub fn detect_unsupported_env(output: &str) -> Option<String> {
    let lower = output.to_ascii_lowercase();
    let markers = [
        "sanitizer is not supported",
        "unsupported on windows",
        "unsupported on this platform",
        "unsupported target",
        "cannot execute binary file",
        "is not compatible with the version of windows",
        "not supported on this host",
        "exec format error",
    ];
    for marker in markers {
        if lower.contains(marker) {
            let line = output
                .lines()
                .map(str::trim)
                .find(|l| l.to_ascii_lowercase().contains(marker))
                .unwrap_or(marker);
            return Some(sanitize_line(line, MAX_EVIDENCE_CHARS, marker));
        }
    }
    None
}

fn sanitize_line(raw: &str, max_chars: usize, fallback: &str) -> String {
    let mut collapsed = String::with_capacity(raw.len().min(max_chars));
    let mut prev_space = true;
    for ch in raw.chars() {
        let mapped = if ch == '\n' || ch == '\r' || ch == '\t' {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(mapped);
            prev_space = false;
        }
    }
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return fallback.chars().take(max_chars).collect();
    }
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_five_states_serialize_and_validate() {
        let entries = vec![
            LedgerEntry::new(
                "cargo test",
                LedgerStatus::Pass,
                "12 passed, 0 failed, 0 skipped",
            ),
            LedgerEntry::new(
                "pytest",
                LedgerStatus::Fail,
                "1 failed, 2 passed, 0 skipped",
            ),
            LedgerEntry::new(
                "cargo-llvm-cov",
                LedgerStatus::NotInstalled,
                "not found on PATH",
            ),
            LedgerEntry::new(
                "tsan",
                LedgerStatus::UnsupportedEnv,
                "probe failed: sanitizer is not supported on windows-msvc",
            ),
            LedgerEntry::new(
                "verify_post_fix",
                LedgerStatus::NotRun,
                "skipped after NON_CAUSAL_TEST_FAIL",
            ),
        ];
        let val = to_value(&entries);
        assert!(validate(&val).is_ok());
        let rows = canon::as_array(&val).unwrap();
        let statuses: Vec<&str> = rows
            .iter()
            .map(|r| canon::get(r, "status").and_then(canon::as_str).unwrap())
            .collect();
        assert_eq!(
            statuses,
            vec![
                "PASS",
                "FAIL",
                "NOT_INSTALLED",
                "UNSUPPORTED_ENV",
                "NOT_RUN"
            ]
        );
    }

    #[test]
    fn invalid_status_and_multiline_evidence_fail_validation() {
        let bad_status = Value::Array(vec![canon::obj(vec![
            ("tool", Value::string("cargo test")),
            ("status", Value::string("SKIPPED")),
            ("evidence", Value::string("nope")),
        ])]);
        assert!(validate(&bad_status).is_err());

        let bad_line = Value::Array(vec![canon::obj(vec![
            ("tool", Value::string("cargo test")),
            ("status", Value::string("PASS")),
            ("evidence", Value::string("line1\nline2")),
        ])]);
        assert!(validate(&bad_line).is_err());

        // Constructor normalizes newlines and caps lengths cleanly.
        let clean = LedgerEntry::new(
            "x\n".repeat(100),
            LedgerStatus::Fail,
            "a\nb\rc\t".repeat(200),
        );
        assert!(clean.tool.chars().count() <= MAX_TOOL_CHARS);
        assert!(clean.evidence.chars().count() <= MAX_EVIDENCE_CHARS);
        assert!(!clean.evidence.contains('\n'));
        assert!(validate(&to_value(&[clean])).is_ok());
    }

    #[test]
    fn detects_unsupported_env_probe_messages() {
        let msg = "error: -Z sanitizer=thread: sanitizer is not supported for this target\n";
        let found = detect_unsupported_env(msg).unwrap();
        assert!(found.contains("sanitizer is not supported"));
        assert!(detect_unsupported_env("all 5 tests passed").is_none());
    }
}
