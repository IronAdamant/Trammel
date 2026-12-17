//! Executed, passed, failed, and skipped test counts plus skipped test names,
//! parsed from recognised test-runner output (Cargo/libtest, Python unittest
//! and pytest, Go `go test`, Jest/Vitest, and TAP).
//!
//! First principles:
//! - A passing test suite with skipped or ignored tests is still a pass unless
//!   the caller opts into `strict_skips` (`--strict-skips`).
//! - A recognised test runner that executed 0 tests always fails: an empty
//!   suite proves nothing.
//! - Output that does not match a recognised test runner returns `None` so the
//!   command's exit code decides and the reply states "no test counts recognised".

use crate::canon;
use crate::json::Value;

pub use crate::testskip::{skipped_tests, MAX_SKIPPED_TESTS};

/// Test counts parsed from recognised test-runner output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestCounts {
    pub runner: &'static str,
    pub executed: u64,
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
}

impl TestCounts {
    fn zero(runner: &'static str) -> Self {
        Self {
            runner,
            executed: 0,
            passed: 0,
            failed: 0,
            skipped: 0,
        }
    }

    pub fn value(&self) -> Value {
        canon::obj(vec![
            ("runner", Value::string(self.runner)),
            ("executed", Value::Int(self.executed as i64)),
            ("passed", Value::Int(self.passed as i64)),
            ("failed", Value::Int(self.failed as i64)),
            ("skipped", Value::Int(self.skipped as i64)),
        ])
    }

    /// Check whether recognised counts reject an exit-0 run:
    /// - 0 tests executed always fails.
    /// - Skipped tests fail only when `strict_skips` is enabled.
    pub fn count_error(&self, strict_skips: bool) -> Option<String> {
        if self.executed == 0 {
            return Some(format!(
                "0 tests executed ({}: {} skipped); at least one test must run",
                self.runner, self.skipped
            ));
        }
        if strict_skips && self.skipped > 0 {
            return Some(format!(
                "{}: {} skipped test(s) failed because strict_skips is enabled ({} executed, {} passed, {} failed)",
                self.runner, self.skipped, self.executed, self.passed, self.failed
            ));
        }
        None
    }

    /// Concise single-line summary for `tool_ledger.evidence`.
    pub fn evidence_line(&self) -> String {
        format!(
            "{} executed ({} passed, {} failed, {} skipped; {})",
            self.executed, self.passed, self.failed, self.skipped, self.runner
        )
    }
}

/// Parse `executed` / `passed` / `failed` / `skipped` counts across Cargo/libtest,
/// unittest, pytest, Go `go test`, Jest/Vitest, and TAP. Returns `None` when
/// the output does not come from a recognised test runner.
pub fn parse_counts(output: &str) -> Option<TestCounts> {
    let clean = crate::testfail::strip_ansi(output).replace("\r\n", "\n");
    let lines: Vec<&str> = clean.lines().collect();
    if let Some(c) = counts_libtest(&lines) {
        return Some(c);
    }
    if let Some(c) = counts_unittest(&lines) {
        return Some(c);
    }
    if let Some(c) = counts_pytest(&lines) {
        return Some(c);
    }
    if let Some(c) = counts_go(&lines) {
        return Some(c);
    }
    if let Some(c) = counts_jest(&lines) {
        return Some(c);
    }
    counts_tap(&lines)
}

/// Extract integer right before `keyword` inside a comma/semicolon-separated clause.
pub(crate) fn count_before(segment: &str, keywords: &[&str]) -> Option<u64> {
    let words: Vec<&str> = segment
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    for pair in words.windows(2) {
        if keywords.iter().any(|k| pair[1].eq_ignore_ascii_case(k)) {
            if let Ok(n) = pair[0].parse::<u64>() {
                return Some(n);
            }
        }
    }
    None
}

/// Extract integer after `key=` inside parenthesized unittest summaries.
fn count_after_eq(text: &str, key: &str) -> u64 {
    let needle = format!("{key}=");
    let Some(pos) = text.find(&needle) else {
        return 0;
    };
    let rest = &text[pos + needle.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}

/// True if `s` looks like a runner duration: `0.14s`, `1.23s (0:00:01)`, `0.05 seconds`.
pub(crate) fn is_duration(s: &str) -> bool {
    let trimmed = s.trim();
    let head = trimmed.split('(').next().unwrap_or(trimmed).trim();
    let mut parts = head.split_whitespace();
    let Some(first) = parts.next() else {
        return false;
    };
    if let Some(num) = first.strip_suffix('s') {
        if is_number(num) && parts.next().is_none() {
            return true;
        }
    }
    if is_number(first) {
        if let Some(unit) = parts.next() {
            let u = unit.trim_end_matches('.');
            if (u == "s" || u == "sec" || u == "secs" || u == "second" || u == "seconds")
                && parts.next().is_none()
            {
                return true;
            }
        }
    }
    false
}

fn is_number(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut saw_digit = false;
    let mut saw_dot = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            saw_digit = true;
        } else if c == '.' && !saw_dot {
            saw_dot = true;
        } else {
            return false;
        }
    }
    saw_digit
}

pub(crate) fn is_pytest_clauses(before_in: &str) -> bool {
    const WORDS: &[&str] = &[
        "passed",
        "failed",
        "error",
        "errors",
        "skipped",
        "xfailed",
        "xpassed",
        "warning",
        "warnings",
        "deselected",
        "rerun",
        "reruns",
        "subtests",
    ];
    let mut any = false;
    for raw in before_in.split(',') {
        let mut parts = raw.split_whitespace();
        let Some(num) = parts.next().and_then(|n| n.parse::<u64>().ok()) else {
            return false;
        };
        // Pytest omits zero counts from summary lines (0 tests prints "no tests ran").
        if num == 0 {
            return false;
        }
        let Some(word) = parts.next() else {
            return false;
        };
        if !WORDS.iter().any(|w| word.eq_ignore_ascii_case(w)) {
            return false;
        }
        any = true;
    }
    any
}

fn counts_libtest(lines: &[&str]) -> Option<TestCounts> {
    let mut saw_result = false;
    let mut saw_running_zero = false;
    let (mut passed, mut failed, mut skipped) = (0u64, 0u64, 0u64);
    for line in lines {
        let t = line.trim();
        if t == "running 0 tests" {
            saw_running_zero = true;
        }
        if let Some(rest) = t.strip_prefix("test result: ") {
            let after_status = rest.split_once('.').map(|(_, r)| r).unwrap_or(rest);
            if let (Some(p), Some(f)) = (
                count_before(after_status, &["passed"]),
                count_before(after_status, &["failed"]),
            ) {
                saw_result = true;
                passed += p;
                failed += f;
                skipped += count_before(after_status, &["ignored"]).unwrap_or(0);
            }
        }
    }
    if saw_result {
        return Some(TestCounts {
            runner: "cargo",
            executed: passed + failed,
            passed,
            failed,
            skipped,
        });
    }
    if saw_running_zero {
        return Some(TestCounts::zero("cargo"));
    }
    None
}

fn counts_unittest(lines: &[&str]) -> Option<TestCounts> {
    let mut ran: Option<u64> = None;
    let mut idx = 0usize;
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Ran ") {
            let mut parts = rest.split_whitespace();
            if let (Some(num), Some(unit), Some(in_kw), Some(dur)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            {
                if (unit == "test" || unit == "tests") && in_kw == "in" && is_duration(dur) {
                    if let Ok(n) = num.parse::<u64>() {
                        ran = Some(n);
                        idx = i;
                    }
                }
            }
        }
    }
    let total = ran?;
    let mut failed = 0u64;
    let mut skipped = 0u64;
    for line in &lines[idx + 1..] {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if t.starts_with("OK") || t.starts_with("FAILED") {
            failed = count_after_eq(t, "failures") + count_after_eq(t, "errors");
            skipped = count_after_eq(t, "skipped");
            break;
        }
    }
    let executed = total.saturating_sub(skipped);
    let passed = executed.saturating_sub(failed);
    Some(TestCounts {
        runner: "unittest",
        executed,
        passed,
        failed,
        skipped,
    })
}

fn counts_pytest(lines: &[&str]) -> Option<TestCounts> {
    let has_ctx = lines.iter().any(|l| {
        let t = l.trim();
        (t.starts_with("==") && t.ends_with("=="))
            || t.starts_with("collected ")
            || t.starts_with("FAILED ")
            || crate::verify_fix_checks::is_pytest_error_line(t)
            || t.contains("pytest")
    });
    let mut saw_zero = false;
    let mut best: Option<TestCounts> = None;
    for line in lines {
        let t = line.trim();
        let body = t.trim_matches('=').trim();
        let lower = body.to_ascii_lowercase();
        if lower.contains("collected 0 items")
            || lower
                .strip_prefix("no tests ran in ")
                .is_some_and(is_duration)
        {
            saw_zero = true;
        }
        let Some((before_in, after_in)) = body.rsplit_once(" in ") else {
            continue;
        };
        if !is_duration(after_in) || !is_pytest_clauses(before_in) {
            continue;
        }
        let p = count_before(before_in, &["passed"]);
        let f = count_before(before_in, &["failed"]);
        let e = count_before(before_in, &["error", "errors"]);
        let s = count_before(before_in, &["skipped"]);
        if p.is_none() && f.is_none() && s.is_none() && !(e.is_some() && has_ctx) {
            continue;
        }
        if p.is_some() || f.is_some() || e.is_some() || s.is_some() {
            let passed = p.unwrap_or(0);
            let failed = f.unwrap_or(0);
            let skipped = s.unwrap_or(0);
            best = Some(TestCounts {
                runner: "pytest",
                executed: passed + failed,
                passed,
                failed,
                skipped,
            });
        }
    }
    if best.is_some() {
        return best;
    }
    if saw_zero {
        return Some(TestCounts::zero("pytest"));
    }
    None
}

fn counts_go(lines: &[&str]) -> Option<TestCounts> {
    let (mut vpass, mut vfail, mut vskip) = (0u64, 0u64, 0u64);
    let (mut pkg_ok, mut pkg_fail) = (0u64, 0u64);
    let mut saw_no_tests = false;
    let mut warn_pending = false;
    for line in lines {
        let t = line.trim();
        if t.starts_with("--- PASS: ") {
            vpass += 1;
        } else if t.starts_with("--- FAIL: ") {
            vfail += 1;
        } else if t.starts_with("--- SKIP: ") {
            vskip += 1;
        } else if t.contains("[no test files]") || t.contains("testing: warning: no tests to run") {
            saw_no_tests = true;
            if t.contains("no tests to run") {
                warn_pending = true;
            }
        } else if (t.starts_with("ok\t") || t.starts_with("ok  "))
            && (t.contains('\t') || t.ends_with('s') || t.ends_with("(cached)"))
        {
            if warn_pending {
                warn_pending = false;
            } else {
                pkg_ok += 1;
            }
        } else if (t.starts_with("FAIL\t") || t.starts_with("FAIL  "))
            && (t.contains('\t') || t.ends_with('s'))
        {
            pkg_fail += 1;
        }
    }
    if vpass + vfail + vskip > 0 {
        return Some(TestCounts {
            runner: "go",
            executed: vpass + vfail,
            passed: vpass,
            failed: vfail,
            skipped: vskip,
        });
    }
    if pkg_ok + pkg_fail > 0 {
        return Some(TestCounts {
            runner: "go",
            executed: pkg_ok + pkg_fail,
            passed: pkg_ok,
            failed: pkg_fail,
            skipped: 0,
        });
    }
    if saw_no_tests {
        return Some(TestCounts::zero("go"));
    }
    None
}

fn counts_jest(lines: &[&str]) -> Option<TestCounts> {
    let mut saw_zero = false;
    let mut best: Option<TestCounts> = None;
    for line in lines {
        let t = line.trim();
        if t.contains("No tests found") {
            saw_zero = true;
        }
        if let Some(rest) = t
            .strip_prefix("Tests:")
            .or_else(|| t.strip_prefix("Tests  "))
        {
            let p = count_before(rest, &["passed"]);
            let f = count_before(rest, &["failed"]);
            let s = count_before(rest, &["skipped", "todo"]);
            let tot = count_before(rest, &["total"]);
            if p.is_some() || f.is_some() || s.is_some() || tot.is_some() {
                let passed = p.unwrap_or(0);
                let failed = f.unwrap_or(0);
                let skipped = s.unwrap_or(0);
                best = Some(TestCounts {
                    runner: "jest",
                    executed: passed + failed,
                    passed,
                    failed,
                    skipped,
                });
            }
        }
    }
    if best.is_some() {
        return best;
    }
    if saw_zero {
        return Some(TestCounts::zero("jest"));
    }
    None
}

fn counts_tap(lines: &[&str]) -> Option<TestCounts> {
    let mut is_tap = false;
    let (mut passed, mut failed, mut skipped) = (0u64, 0u64, 0u64);
    let (mut footer_tests, mut footer_pass, mut footer_fail, mut footer_skip) =
        (None, None, None, None);
    for line in lines {
        let t = line.trim();
        if t.starts_with("TAP version ") {
            is_tap = true;
        }
        if let Some(rest) = t.strip_prefix("1..") {
            let num = rest.split_whitespace().next().unwrap_or("");
            if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                is_tap = true;
            }
        }
        if let Some(rest) = t.strip_prefix("# tests ") {
            if let Ok(n) = rest.trim().parse::<u64>() {
                is_tap = true;
                footer_tests = Some(n);
            }
        } else if let Some(rest) = t.strip_prefix("# pass ") {
            if let Ok(n) = rest.trim().parse::<u64>() {
                footer_pass = Some(n);
            }
        } else if let Some(rest) = t.strip_prefix("# fail ") {
            if let Ok(n) = rest.trim().parse::<u64>() {
                footer_fail = Some(n);
            }
        } else if let Some(rest) = t.strip_prefix("# skip ") {
            if let Ok(n) = rest.trim().parse::<u64>() {
                footer_skip = Some(n);
            }
        } else if t.starts_with("ok ")
            && t[3..]
                .trim_start()
                .chars()
                .next()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false)
        {
            is_tap = true;
            if t.to_ascii_lowercase().contains("# skip") {
                skipped += 1;
            } else {
                passed += 1;
            }
        } else if t.starts_with("not ok ")
            && t[7..]
                .trim_start()
                .chars()
                .next()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false)
        {
            is_tap = true;
            failed += 1;
        }
    }
    if !is_tap {
        return None;
    }
    if passed == 0 && failed == 0 && skipped == 0 {
        if let Some(n) = footer_tests {
            let p = footer_pass.unwrap_or(0);
            let f = footer_fail.unwrap_or(0);
            let s = footer_skip.unwrap_or(0);
            let executed = if p + f > 0 {
                p + f
            } else {
                n.saturating_sub(s)
            };
            return Some(TestCounts {
                runner: "tap",
                executed,
                passed: p,
                failed: f,
                skipped: s,
            });
        }
    }
    Some(TestCounts {
        runner: "tap",
        executed: passed + failed,
        passed,
        failed,
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_parse_all_six_runners_allow_skips_by_default_and_reject_zero_or_strict_skips() {
        let cargo_ok = "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured\nrunning 4 tests\ntest result: ok. 4 passed; 0 failed; 0 ignored; 0 measured\n";
        let c = parse_counts(cargo_ok).unwrap();
        assert_eq!(
            c,
            TestCounts {
                runner: "cargo",
                executed: 4,
                passed: 4,
                failed: 0,
                skipped: 0
            }
        );
        assert!(c.count_error(false).is_none());
        assert!(c.count_error(true).is_none());

        let cargo_zero =
            "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured\n";
        assert!(parse_counts(cargo_zero)
            .unwrap()
            .count_error(false)
            .unwrap()
            .contains("0 tests executed"));

        let cargo_skip = "running 3 tests\ntest a ... ok\ntest b ... ok\ntest c ... ignored, needs network\ntest result: ok. 2 passed; 0 failed; 1 ignored; 0 measured\n";
        let cs = parse_counts(cargo_skip).unwrap();
        assert!(
            cs.count_error(false).is_none(),
            "skips do not fail a pass by default"
        );
        assert!(cs.count_error(true).unwrap().contains("strict_skips"));
        assert_eq!(skipped_tests(cargo_skip), vec!["c"]);

        assert!(
            parse_counts("collected 0 items\n\n=== no tests ran in 0.01s ===\n")
                .unwrap()
                .count_error(false)
                .is_some()
        );
        let py_skip =
            "tests/test_a.py::test_slow SKIPPED (slow)\n=== 5 passed, 2 skipped in 0.14s ===\n";
        let ps = parse_counts(py_skip).unwrap();
        assert_eq!((ps.executed, ps.passed, ps.skipped), (5, 5, 2));
        assert!(ps.count_error(false).is_none());
        assert!(ps.count_error(true).is_some());
        assert_eq!(skipped_tests(py_skip), vec!["tests/test_a.py::test_slow"]);

        assert!(parse_counts("Ran 0 tests in 0.000s\n\nOK\n")
            .unwrap()
            .count_error(false)
            .is_some());
        let uni = parse_counts("test_skip (t.C.test_skip) ... skipped 'win'\nRan 3 tests in 0.002s\n\nOK (skipped=1)\n").unwrap();
        assert_eq!((uni.executed, uni.passed, uni.skipped), (2, 2, 1));
        assert!(uni.count_error(false).is_none());
        assert!(uni.count_error(true).is_some());
        assert_eq!(
            skipped_tests("test_skip (t.C.test_skip) ... skipped 'win'\n"),
            vec!["test_skip (t.C.test_skip)"]
        );

        assert!(parse_counts("?   \texample.com/pkg\t[no test files]\n")
            .unwrap()
            .count_error(false)
            .is_some());
        assert!(parse_counts(
            "testing: warning: no tests to run\nPASS\nok  \texample.com/pkg\t0.002s\n"
        )
        .unwrap()
        .count_error(false)
        .is_some());
        let go_skip = "--- PASS: TestA (0.00s)\n--- SKIP: TestB (0.00s)\nPASS\n";
        assert!(parse_counts(go_skip).unwrap().count_error(false).is_none());
        assert!(parse_counts(go_skip).unwrap().count_error(true).is_some());
        assert_eq!(skipped_tests(go_skip), vec!["TestB"]);

        assert!(parse_counts("No tests found, exiting with code 0\n")
            .unwrap()
            .count_error(false)
            .is_some());
        let jest_skip = "  ○ skipped slow check\nTests:       1 skipped, 4 passed, 5 total\n";
        let js = parse_counts(jest_skip).unwrap();
        assert_eq!((js.executed, js.passed, js.skipped), (4, 4, 1));
        assert!(js.count_error(false).is_none());
        assert!(js.count_error(true).is_some());
        assert_eq!(skipped_tests(jest_skip), vec!["slow check"]);

        assert!(parse_counts("TAP version 13\n1..0\n")
            .unwrap()
            .count_error(false)
            .is_some());
        let tap_skip = "TAP version 13\n1..2\nok 1 - math\nok 2 - flaky check # SKIP flaky\n";
        let ts = parse_counts(tap_skip).unwrap();
        assert_eq!((ts.executed, ts.passed, ts.skipped), (1, 1, 1));
        assert!(ts.count_error(false).is_none());
        assert!(ts.count_error(true).is_some());
        assert_eq!(skipped_tests(tap_skip), vec!["flaky check"]);
    }

    #[test]
    fn non_test_runner_output_is_not_misread_as_pytest() {
        assert!(parse_counts("checked: 0 errors in 12 files\n").is_none());
        assert!(parse_counts("lint finished: 0 errors in 42 modules\n").is_none());
        assert!(parse_counts("all good\n").is_none());
    }

    #[test]
    fn pytest_collection_errors_do_not_count_as_failed_tests_and_bare_error_lines_are_ignored() {
        let c = parse_counts("ERROR test_mod.py\n1 error in 0.02s\n").unwrap();
        assert_eq!(c.runner, "pytest");
        assert_eq!((c.executed, c.passed, c.failed, c.skipped), (0, 0, 0, 0));

        let mixed = parse_counts("ERROR test_mod.py\n2 passed, 1 error in 0.05s\n").unwrap();
        assert_eq!((mixed.executed, mixed.passed, mixed.failed), (2, 2, 0));

        let banner = parse_counts("=== 1 error in 0.02s ===\n").unwrap();
        assert_eq!((banner.executed, banner.passed, banner.failed), (0, 0, 0));

        assert!(parse_counts("0 errors in 1.2s\n").is_none());
        assert!(parse_counts("1 error in 1.2s\n").is_none());
        assert!(parse_counts("ERROR app.db connection refused\n1 error in 1.2s\n").is_none());
    }
}
