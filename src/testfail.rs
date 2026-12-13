//! Each failed test's own message and executed/passed/skipped test counts,
//! read from the test output, so a failure can be understood without running
//! the tests again and zero-test / unexpected-skip runs fail closed (`IDEA-12` C2).
//! Knows cargo's libtest, Python's unittest and pytest, `go test`, Jest/Vitest, and TAP.

use crate::canon;
use crate::json::Value;

/// Characters kept per test.
pub const EXCERPT_CHARS: usize = 400;
/// Tests listed per reply.
pub const MAX_TESTS: usize = 8;

/// Denominator-honesty counts parsed from recognized test-runner output (`IDEA-12` C2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestCounts {
    pub runner: &'static str,
    pub executed: u64,
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
}

impl TestCounts {
    pub fn value(&self) -> Value {
        canon::obj(vec![
            ("runner", Value::string(self.runner)),
            ("executed", Value::Int(self.executed as i64)),
            ("passed", Value::Int(self.passed as i64)),
            ("failed", Value::Int(self.failed as i64)),
            ("skipped", Value::Int(self.skipped as i64)),
        ])
    }

    /// Fail-closed denominator honesty check: `executed == 0` or `skipped > 0`.
    pub fn denominator_error(&self) -> Option<String> {
        if self.executed == 0 {
            return Some(format!(
                "denominator honesty failed ({}): 0 tests executed ({} skipped)",
                self.runner, self.skipped
            ));
        }
        if self.skipped > 0 {
            return Some(format!(
                "denominator honesty failed ({}): {} unexpected skipped test(s) ({} executed, {} passed, {} failed)",
                self.runner, self.skipped, self.executed, self.passed, self.failed
            ));
        }
        None
    }

    /// Concise single-line proof string for Contract 1 `tool_ledger.evidence`.
    pub fn evidence_line(&self) -> String {
        format!(
            "{} executed ({} passed, {} failed, {} skipped; {})",
            self.executed, self.passed, self.failed, self.skipped, self.runner
        )
    }
}

/// Parse `executed` / `passed` / `failed` / `skipped` counts across Cargo/libtest,
/// unittest, pytest, Go `go test`, Jest/Vitest, and TAP. Returns `None` for
/// non-runner shell commands (e.g. `true`, custom scripts) so they are unaffected.
pub fn parse_counts(output: &str) -> Option<TestCounts> {
    let clean = strip_ansi(output).replace("\r\n", "\n");
    let lines: Vec<&str> = clean.lines().collect();
    if let Some(c) = counts_libtest(&lines) { return Some(c); }
    if let Some(c) = counts_unittest(&lines) { return Some(c); }
    if let Some(c) = counts_pytest(&lines) { return Some(c); }
    if let Some(c) = counts_go(&lines) { return Some(c); }
    if let Some(c) = counts_jest(&lines) { return Some(c); }
    counts_tap(&lines)
}

/// (test name, excerpt of its message), in output order, one entry per name.
pub fn failed_tests(output: &str) -> Vec<(String, String)> {
    let clean = strip_ansi(output).replace("\r\n", "\n");
    let lines: Vec<&str> = clean.lines().collect();
    let mut found: Vec<(String, String)> = Vec::new();
    let mut push = |name: String, body: String| {
        if name.is_empty() { return; }
        match found.iter_mut().find(|(n, _)| *n == name) {
            Some(entry) => { if entry.1.is_empty() { entry.1 = body; } }
            None => found.push((name, body)),
        }
    };
    for (name, body) in libtest(&lines) { push(name, head(&body)); }
    for (name, body) in unittest(&lines) { push(name, tail(&body)); }
    for (name, body) in pytest(&lines) { push(name, body); }
    for (name, body) in go(&lines) { push(name, head(&body)); }
    for (name, body) in jest(&lines) { push(name, head(&body)); }
    found
}

/// A one-line summary for a plan step: the first failed test and its
/// message, else the first compiler error lines, else the end of the text.
pub fn summary(output: &str, max: usize) -> String {
    let tests = failed_tests(output);
    let line = if let Some((name, excerpt)) = tests.first() {
        let more = if tests.len() > 1 { format!(" (+{} more failed)", tests.len() - 1) } else { String::new() };
        format!("{name}: {}{more}", excerpt.replace('\n', " | "))
    } else {
        let clean = strip_ansi(output).replace("\r\n", "\n");
        let errors: Vec<&str> = clean.lines().map(str::trim).filter(|l| l.starts_with("error") || l.starts_with("--> ")).take(4).collect();
        if errors.is_empty() { tail(clean.trim()).replace('\n', " | ") } else { errors.join(" | ") }
    };
    cut_head(&line, max)
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for d in chars.by_ref() { if d.is_ascii_alphabetic() { break; } }
            continue;
        }
        out.push(c);
    }
    out
}

/// Drop noise lines and blank runs.
fn tidy(lines: &[&str]) -> String {
    let kept: Vec<&str> = lines.iter().copied()
        .filter(|l| !l.starts_with("note: run with `RUST_BACKTRACE=1`"))
        .filter(|l| !l.trim().is_empty())
        .collect();
    kept.join("\n")
}

fn cut_head(text: &str, max: usize) -> String {
    if text.chars().count() <= max { return text.to_string(); }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn head(text: &str) -> String { cut_head(text, EXCERPT_CHARS) }

/// A traceback ends with the error, so keep its end.
fn tail(text: &str) -> String {
    let n = text.chars().count();
    if n <= EXCERPT_CHARS { return text.to_string(); }
    let mut out = String::from("…");
    out.extend(text.chars().skip(n - (EXCERPT_CHARS - 1)));
    out
}

/// `---- name stdout ----` sections, and `test name ... FAILED` lines for
/// failures that printed nothing.
fn libtest(lines: &[&str]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if let Some(name) = line.strip_prefix("test ").and_then(|l| l.strip_suffix(" ... FAILED")) {
            out.push((name.to_string(), String::new()));
        } else if let Some(name) = line.strip_prefix("---- ").and_then(|l| l.strip_suffix(" stdout ----").or_else(|| l.strip_suffix(" stderr ----"))) {
            let start = i + 1;
            let mut end = start;
            while end < lines.len() && !lines[end].starts_with("---- ") && lines[end] != "failures:" && lines[end] != "successes:" { end += 1; }
            out.push((name.to_string(), tidy(&lines[start..end])));
            i = end;
            continue;
        }
        i += 1;
    }
    // The sections come after the FAILED lines: keep one entry per name.
    let mut merged: Vec<(String, String)> = Vec::new();
    for (name, body) in out {
        match merged.iter_mut().find(|(n, _)| *n == name) {
            Some(entry) => { if entry.1.is_empty() { entry.1 = body; } }
            None => merged.push((name, body)),
        }
    }
    merged
}

/// `FAIL: test_x (module.Class.test_x)` or `ERROR: ...` between `====` rules.
fn unittest(lines: &[&str]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let rule = |l: &str, c: char| l.len() >= 20 && l.chars().all(|x| x == c);
    let mut i = 0;
    while i + 1 < lines.len() {
        if rule(lines[i], '=') {
            let header = lines[i + 1];
            if let Some(name) = header.strip_prefix("FAIL: ").or_else(|| header.strip_prefix("ERROR: ")) {
                let mut start = i + 2;
                if start < lines.len() && rule(lines[start], '-') { start += 1; }
                let mut end = start;
                while end < lines.len() && !rule(lines[end], '=') && !rule(lines[end], '-') { end += 1; }
                out.push((name.trim().to_string(), tidy(&lines[start..end])));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// `____ test_name ____` sections under `= FAILURES =`; the `E` lines and
/// the closing `file:line: Error` carry the message.
fn pytest(lines: &[&str]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some(start) = lines.iter().position(|l| l.starts_with('=') && l.contains(" FAILURES ")) else { return out };
    let header = |l: &str| -> Option<String> {
        let t = l.trim();
        if t.starts_with("___") && t.ends_with("___") {
            let name = t.trim_matches('_').trim();
            if !name.is_empty() { return Some(name.to_string()); }
        }
        None
    };
    let mut i = start + 1;
    while i < lines.len() && !lines[i].starts_with('=') {
        if let Some(name) = header(lines[i]) {
            let mut end = i + 1;
            while end < lines.len() && header(lines[end]).is_none() && !lines[end].starts_with('=') { end += 1; }
            let body = &lines[i + 1..end];
            let mut picked: Vec<&str> = body.iter().copied().filter(|l| l.starts_with("E ")).collect();
            if let Some(last) = body.iter().rev().find(|l| !l.trim().is_empty()) { if !picked.contains(last) { picked.push(last); } }
            let text = if picked.is_empty() { tail(&tidy(body)) } else { head(&tidy(&picked)) };
            out.push((name, text));
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

/// `--- FAIL: TestX (0.00s)` and the indented lines after it.
fn go(lines: &[&str]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(rest) = line.trim_start().strip_prefix("--- FAIL: ") else { continue };
        let name = rest.split_whitespace().next().unwrap_or("").to_string();
        let indent = line.len() - line.trim_start().len();
        let body: Vec<&str> = lines[i + 1..].iter().copied()
            .take_while(|l| l.len() - l.trim_start().len() > indent && !l.trim_start().starts_with("--- "))
            .map(str::trim)
            .collect();
        let mut text = tidy(&body);
        if text.is_empty() {
            // `go test -v` prints a test's messages before its FAIL line.
            let run = format!("=== RUN   {name}");
            if let Some(from) = lines[..i].iter().rposition(|l| l.trim_start() == run) {
                let before: Vec<&str> = lines[from + 1..i].iter().copied().filter(|l| l.starts_with(' ') || l.starts_with('\t')).map(str::trim).collect();
                text = tidy(&before);
            }
        }
        out.push((name, text));
    }
    out
}

/// `● Suite › test` blocks.
fn jest(lines: &[&str]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if let Some(name) = lines[i].trim_start().strip_prefix("● ") {
            if name.starts_with("Console") { i += 1; continue; }
            let mut end = i + 1;
            while end < lines.len() && !lines[end].trim_start().starts_with("● ") && !lines[end].starts_with("Test Suites:") { end += 1; }
            let body: Vec<&str> = lines[i + 1..end].iter().map(|l| l.trim()).collect();
            out.push((name.trim().to_string(), tidy(&body)));
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

/// Extract integer right before `keyword` inside a comma/semicolon-separated clause.
fn count_before(segment: &str, keywords: &[&str]) -> Option<u64> {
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
    let Some(pos) = text.find(&needle) else { return 0 };
    let rest = &text[pos + needle.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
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
            if let (Some(p), Some(f)) = (count_before(after_status, &["passed"]), count_before(after_status, &["failed"])) {
                saw_result = true;
                passed += p;
                failed += f;
                skipped += count_before(after_status, &["ignored"]).unwrap_or(0);
            }
        }
    }
    if saw_result {
        return Some(TestCounts { runner: "cargo", executed: passed + failed, passed, failed, skipped });
    }
    if saw_running_zero {
        return Some(TestCounts { runner: "cargo", executed: 0, passed: 0, failed: 0, skipped: 0 });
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
            if let (Some(num), Some(unit)) = (parts.next(), parts.next()) {
                if (unit == "test" || unit == "tests") && parts.next() == Some("in") {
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
        if t.is_empty() { continue; }
        if t.starts_with("OK") || t.starts_with("FAILED") {
            failed = count_after_eq(t, "failures") + count_after_eq(t, "errors");
            skipped = count_after_eq(t, "skipped");
            break;
        }
    }
    let executed = total.saturating_sub(skipped);
    let passed = executed.saturating_sub(failed);
    Some(TestCounts { runner: "unittest", executed, passed, failed, skipped })
}

fn counts_pytest(lines: &[&str]) -> Option<TestCounts> {
    let mut saw_zero = false;
    let mut best: Option<TestCounts> = None;
    for line in lines {
        let t = line.trim();
        let lower = t.to_ascii_lowercase();
        if lower.contains("no tests ran") || lower.contains("collected 0 items") {
            saw_zero = true;
        }
        let body = t.trim_matches('=').trim();
        if !body.contains(" in ") { continue; }
        let before_in = body.rsplit_once(" in ").map(|(left, _)| left).unwrap_or(body);
        let p = count_before(before_in, &["passed"]);
        let f = count_before(before_in, &["failed"]);
        let e = count_before(before_in, &["error", "errors"]);
        let s = count_before(before_in, &["skipped"]);
        if p.is_some() || f.is_some() || e.is_some() || s.is_some() {
            let passed = p.unwrap_or(0);
            let failed = f.unwrap_or(0) + e.unwrap_or(0);
            let skipped = s.unwrap_or(0);
            best = Some(TestCounts { runner: "pytest", executed: passed + failed, passed, failed, skipped });
        }
    }
    if best.is_some() { return best; }
    if saw_zero {
        return Some(TestCounts { runner: "pytest", executed: 0, passed: 0, failed: 0, skipped: 0 });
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
        if t.starts_with("--- PASS: ") { vpass += 1; }
        else if t.starts_with("--- FAIL: ") { vfail += 1; }
        else if t.starts_with("--- SKIP: ") { vskip += 1; }
        else if t.contains("[no test files]") || t.contains("no tests to run") {
            saw_no_tests = true;
            if t.contains("no tests to run") { warn_pending = true; }
        } else if t.starts_with("ok\t") || t.starts_with("ok  ") {
            if warn_pending {
                warn_pending = false;
            } else {
                pkg_ok += 1;
            }
        } else if t.starts_with("FAIL\t") || t.starts_with("FAIL  ") {
            pkg_fail += 1;
        }
    }
    if vpass + vfail + vskip > 0 {
        return Some(TestCounts { runner: "go", executed: vpass + vfail, passed: vpass, failed: vfail, skipped: vskip });
    }
    if pkg_ok + pkg_fail > 0 {
        return Some(TestCounts { runner: "go", executed: pkg_ok + pkg_fail, passed: pkg_ok, failed: pkg_fail, skipped: 0 });
    }
    if saw_no_tests {
        return Some(TestCounts { runner: "go", executed: 0, passed: 0, failed: 0, skipped: 0 });
    }
    None
}

fn counts_jest(lines: &[&str]) -> Option<TestCounts> {
    let mut saw_zero = false;
    let mut best: Option<TestCounts> = None;
    for line in lines {
        let t = line.trim();
        if t.contains("No tests found") { saw_zero = true; }
        if let Some(rest) = t.strip_prefix("Tests:").or_else(|| t.strip_prefix("Tests  ")) {
            let p = count_before(rest, &["passed"]);
            let f = count_before(rest, &["failed"]);
            let s = count_before(rest, &["skipped", "todo"]);
            let tot = count_before(rest, &["total"]);
            if p.is_some() || f.is_some() || s.is_some() || tot.is_some() {
                let passed = p.unwrap_or(0);
                let failed = f.unwrap_or(0);
                let skipped = s.unwrap_or(0);
                best = Some(TestCounts { runner: "jest", executed: passed + failed, passed, failed, skipped });
            }
        }
    }
    if best.is_some() { return best; }
    if saw_zero {
        return Some(TestCounts { runner: "jest", executed: 0, passed: 0, failed: 0, skipped: 0 });
    }
    None
}

fn counts_tap(lines: &[&str]) -> Option<TestCounts> {
    let mut is_tap = false;
    let (mut passed, mut failed, mut skipped) = (0u64, 0u64, 0u64);
    let (mut footer_tests, mut footer_pass, mut footer_fail, mut footer_skip) = (None, None, None, None);
    for line in lines {
        let t = line.trim();
        if t.starts_with("TAP version ") { is_tap = true; }
        if let Some(rest) = t.strip_prefix("1..") {
            let num = rest.split_whitespace().next().unwrap_or("");
            if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) { is_tap = true; }
        }
        if let Some(rest) = t.strip_prefix("# tests ") {
            if let Ok(n) = rest.trim().parse::<u64>() { is_tap = true; footer_tests = Some(n); }
        } else if let Some(rest) = t.strip_prefix("# pass ") {
            if let Ok(n) = rest.trim().parse::<u64>() { footer_pass = Some(n); }
        } else if let Some(rest) = t.strip_prefix("# fail ") {
            if let Ok(n) = rest.trim().parse::<u64>() { footer_fail = Some(n); }
        } else if let Some(rest) = t.strip_prefix("# skip ") {
            if let Ok(n) = rest.trim().parse::<u64>() { footer_skip = Some(n); }
        } else if t.starts_with("ok ") && t[3..].trim_start().chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            is_tap = true;
            if t.to_ascii_lowercase().contains("# skip") { skipped += 1; } else { passed += 1; }
        } else if t.starts_with("not ok ") && t[7..].trim_start().chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            is_tap = true;
            failed += 1;
        }
    }
    if !is_tap { return None; }
    if passed == 0 && failed == 0 && skipped == 0 {
        if let Some(n) = footer_tests {
            let p = footer_pass.unwrap_or(0);
            let f = footer_fail.unwrap_or(0);
            let s = footer_skip.unwrap_or(0);
            let executed = if p + f > 0 { p + f } else { n.saturating_sub(s) };
            return Some(TestCounts { runner: "tap", executed, passed: p, failed: f, skipped: s });
        }
    }
    Some(TestCounts { runner: "tap", executed: passed + failed, passed, failed, skipped })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libtest_failures_carry_their_panic_message() {
        let output = "running 3 tests\ntest ok_one ... ok\ntest tests::adds ... FAILED\ntest tests::silent ... FAILED\n\nfailures:\n\n---- tests::adds stdout ----\n\nthread 'tests::adds' panicked at src/lib.rs:9:9:\nassertion `left == right` failed\n  left: 3\n right: 4\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n\n\nfailures:\n    tests::adds\n    tests::silent\n\ntest result: FAILED. 1 passed; 2 failed\n";
        let got = failed_tests(output);
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0].0, "tests::adds");
        assert_eq!(got[0].1, "thread 'tests::adds' panicked at src/lib.rs:9:9:\nassertion `left == right` failed\n  left: 3\n right: 4");
        assert_eq!(got[1], ("tests::silent".to_string(), String::new()));
        let line = summary(output, 80);
        assert!(line.starts_with("tests::adds: thread 'tests::adds' panicked at src/lib.rs:9:9: | assertion") && line.ends_with('…') && line.chars().count() == 80, "{line}");
    }

    #[test]
    fn unittest_pytest_go_and_jest_failures_are_read() {
        let unit = "F.\n======================================================================\nFAIL: test_total (test_cart.CartTest.test_total)\n----------------------------------------------------------------------\nTraceback (most recent call last):\n  File \"test_cart.py\", line 6, in test_total\n    self.assertEqual(total(), 5)\nAssertionError: 4 != 5\n\n----------------------------------------------------------------------\nRan 2 tests in 0.001s\n\nFAILED (failures=1)\n";
        let got = failed_tests(unit);
        assert_eq!(got[0].0, "test_total (test_cart.CartTest.test_total)");
        assert!(got[0].1.ends_with("AssertionError: 4 != 5"), "{:?}", got[0].1);

        let py = "=================================== FAILURES ===================================\n__________________________________ test_total __________________________________\n\n    def test_total():\n>       assert total() == 5\nE       assert 4 == 5\nE        +  where 4 = total()\n\ntest_cart.py:4: AssertionError\n=========================== short test summary info ============================\nFAILED test_cart.py::test_total - assert 4 == 5\n";
        assert_eq!(failed_tests(py), vec![("test_total".to_string(), "E       assert 4 == 5\nE        +  where 4 = total()\ntest_cart.py:4: AssertionError".to_string())]);

        let go_out = "--- FAIL: TestTotal (0.00s)\n    cart_test.go:9: total() = 4, want 5\nFAIL\nexit status 1\n";
        assert_eq!(failed_tests(go_out), vec![("TestTotal".to_string(), "cart_test.go:9: total() = 4, want 5".to_string())]);
        let go_verbose = "=== RUN   TestTotal\n    cart_test.go:9: total() = 4, want 5\n--- FAIL: TestTotal (0.00s)\n=== RUN   TestOther\n--- PASS: TestOther (0.00s)\nFAIL\n";
        assert_eq!(failed_tests(go_verbose), vec![("TestTotal".to_string(), "cart_test.go:9: total() = 4, want 5".to_string())]);

        let jest_out = "FAIL ./cart.test.js\n  \u{1b}[1m● cart › totals\u{1b}[22m\n\n    expect(received).toBe(expected)\n\n    Expected: 5\n    Received: 4\n\nTest Suites: 1 failed, 1 total\n";
        assert_eq!(failed_tests(jest_out), vec![("cart › totals".to_string(), "expect(received).toBe(expected)\nExpected: 5\nReceived: 4".to_string())]);
    }

    #[test]
    fn long_messages_are_capped_and_unknown_output_falls_back() {
        let long = format!("test big ... FAILED\n\nfailures:\n\n---- big stdout ----\n{}\n\nfailures:\n    big\n", "y".repeat(5000));
        let got = failed_tests(&long);
        assert_eq!(got[0].1.chars().count(), EXCERPT_CHARS);
        assert!(failed_tests("all good\n").is_empty());
        assert_eq!(summary("error[E0425]: cannot find value `x`\n  --> src/lib.rs:2:5\nerror: aborting\n", 200), "error[E0425]: cannot find value `x` | --> src/lib.rs:2:5 | error: aborting");
    }

    #[test]
    fn denominator_honesty_parses_all_six_runners_and_catches_zero_and_skips() {
        // Cargo multi-binary sums across suites and catches ignored tests & 0 tests.
        let cargo_ok = "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured\nrunning 4 tests\ntest result: ok. 4 passed; 0 failed; 0 ignored; 0 measured\n";
        let c = parse_counts(cargo_ok).unwrap();
        assert_eq!(c, TestCounts { runner: "cargo", executed: 4, passed: 4, failed: 0, skipped: 0 });
        assert!(c.denominator_error().is_none());

        let cargo_zero = "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured\n";
        assert!(parse_counts(cargo_zero).unwrap().denominator_error().unwrap().contains("0 tests executed"));

        let cargo_skip = "running 3 tests\ntest result: ok. 2 passed; 0 failed; 1 ignored; 0 measured\n";
        assert!(parse_counts(cargo_skip).unwrap().denominator_error().unwrap().contains("1 unexpected skipped"));

        // pytest
        assert!(parse_counts("collected 0 items\n\n=== no tests ran in 0.01s ===\n").unwrap().denominator_error().is_some());
        let py_skip = "=== 5 passed, 2 skipped in 0.14s ===\n";
        let ps = parse_counts(py_skip).unwrap();
        assert_eq!((ps.executed, ps.passed, ps.skipped), (5, 5, 2));
        assert!(ps.denominator_error().is_some());

        // unittest
        assert!(parse_counts("Ran 0 tests in 0.000s\n\nOK\n").unwrap().denominator_error().is_some());
        let uni = parse_counts("Ran 3 tests in 0.002s\n\nOK (skipped=1)\n").unwrap();
        assert_eq!((uni.executed, uni.passed, uni.skipped), (2, 2, 1));
        assert!(uni.denominator_error().is_some());

        // Go
        assert!(parse_counts("?   \texample.com/pkg\t[no test files]\n").unwrap().denominator_error().is_some());
        assert!(parse_counts("testing: warning: no tests to run\nPASS\nok  \texample.com/pkg\t0.002s\n").unwrap().denominator_error().is_some());
        let go_skip = "--- PASS: TestA (0.00s)\n--- SKIP: TestB (0.00s)\nPASS\n";
        assert!(parse_counts(go_skip).unwrap().denominator_error().is_some());

        // Jest
        assert!(parse_counts("No tests found, exiting with code 0\n").unwrap().denominator_error().is_some());
        let jest_skip = "Tests:       1 skipped, 4 passed, 5 total\n";
        let js = parse_counts(jest_skip).unwrap();
        assert_eq!((js.executed, js.passed, js.skipped), (4, 4, 1));
        assert!(js.denominator_error().is_some());

        // TAP
        assert!(parse_counts("TAP version 13\n1..0\n").unwrap().denominator_error().is_some());
        let tap_skip = "TAP version 13\n1..2\nok 1 - math\nok 2 - skipped # SKIP flaky\n";
        let ts = parse_counts(tap_skip).unwrap();
        assert_eq!((ts.executed, ts.passed, ts.skipped), (1, 1, 1));
        assert!(ts.denominator_error().is_some());

        // Non-runner command output returns None (does not falsely reject `true` / shell guards).
        assert!(parse_counts("all good\n").is_none());
    }
}
