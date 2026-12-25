//! Receipts: what a verify_step run proved, kept so it need not run again.
//!
//! Every run of a test command leaves a receipt in the store, with or
//! without a plan. A receipt is keyed by the exact tree that was tested, the
//! command, and the environment that can change a build:
//!
//! - the tree: `commit:<id>` for a `ref` run, or for a working tree that has
//!   no change against HEAD and no untracked file; otherwise
//!   `commit:<HEAD>+dirty:<hash>`, the hash covering `git diff HEAD` and every
//!   untracked, not ignored file's content; outside git `files:<hash>` of
//!   every copied file's content. Edits passed to the call add `+edits:<hash>`.
//! - the command, as run.
//! - the environment: the OS, the CPU and the variables in `ENV_VARS` (plus
//!   any named in `TRAMMEL_RECEIPT_ENV`), as one hash. Only the names that
//!   were set are kept, never their values.
//!
//! The same key asked again is answered from the receipt (`stored`), unless
//! `rerun: true`. Receipts are steps of one standing plan (`kind:
//! "receipts"`), so the evidence pointer `trammel:.trammel/store#plan-<p>/step-<s>`
//! resolves in Adsertio as any verified plan step does.

use crate::canon;
use crate::hash::sha256_hex;
use crate::json::Value;
use std::path::Path;
use std::process::Stdio;

/// Receipts kept; the oldest go first past this.
pub const KEEP: usize = 400;

/// Environment variables that change what a build or test run does.
pub const ENV_VARS: &[&str] = &[
    "RUSTFLAGS",
    "RUSTDOCFLAGS",
    "CARGO_BUILD_TARGET",
    "CARGO_PROFILE",
    "CARGO_FEATURES",
    "PYTHONPATH",
    "VIRTUAL_ENV",
    "NODE_ENV",
    "NODE_OPTIONS",
    "GOFLAGS",
    "GOOS",
    "GOARCH",
    "CGO_ENABLED",
    "CC",
    "CXX",
    "CFLAGS",
    "CXXFLAGS",
    "JAVA_HOME",
    "CI",
];

/// The exact tree a run tests.
#[derive(Clone, Debug, PartialEq)]
pub struct Tree {
    /// The receipt key's tree part.
    pub id: String,
    /// Set when the tree is exactly this commit.
    pub commit: Option<String>,
    /// Exact lowercase 40/64-hex `<commit>^{tree}` OID when verified against a clean commit.
    pub git_tree: Option<String>,
    /// The commit the working tree is on.
    pub head: Option<String>,
    /// Hash of the uncommitted state, when there is any.
    pub dirty: Option<String>,
    /// For people: "commit 1a2b3c4d5e6f (clean)".
    pub label: String,
}

/// Resolve the exact 40/64-hex lowercase git tree hash (`<commit>^{tree}`) for `commit`.
pub fn tree_hash(root: &Path, commit: &str) -> Option<String> {
    let spec = format!("{commit}^{{tree}}");
    let raw = git(root, &["rev-parse", "--verify", "-q", &spec])?;
    let s = String::from_utf8_lossy(&raw).trim().to_ascii_lowercase();
    ((s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())).then_some(s)
}

fn git(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = crate::gitref::git_cmd(root)
        .args(args)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

fn short(id: &str) -> &str {
    &id[..id.len().min(12)]
}

/// The tree a verify of `root` tests: `commit` (a resolved `ref`) or the
/// working tree, plus `edits`.
pub fn tree(root: &Path, commit: Option<&str>, edits: &[(String, String)]) -> Tree {
    let mut tree = match commit {
        Some(id) => Tree {
            id: format!("commit:{id}"),
            commit: Some(id.to_string()),
            git_tree: tree_hash(root, id),
            head: Some(id.to_string()),
            dirty: None,
            label: format!("commit {}", short(id)),
        },
        None => working_tree(root),
    };
    if !edits.is_empty() {
        let mut text = String::new();
        for (path, content) in edits {
            text.push_str(&format!("{path}\0{}\0", sha256_hex(content.as_bytes())));
        }
        tree.id
            .push_str(&format!("+edits:{}", &sha256_hex(text.as_bytes())[..16]));
        tree.commit = None;
        tree.git_tree = None;
        tree.label
            .push_str(&format!(" with {} edit(s) applied", edits.len()));
    }
    tree
}

fn working_tree(root: &Path) -> Tree {
    let head = git(root, &["rev-parse", "--verify", "-q", "HEAD"])
        .map(|b| String::from_utf8_lossy(&b).trim().to_string())
        .filter(|h| !h.is_empty());
    let Some(head) = head else {
        return files_tree(root);
    };
    let prefix = git(root, &["rev-parse", "--show-prefix"])
        .map(|b| {
            String::from_utf8_lossy(&b)
                .trim()
                .trim_end_matches('/')
                .to_string()
        })
        .unwrap_or_default();
    let place = if prefix.is_empty() {
        String::new()
    } else {
        format!(":{prefix}")
    };
    // The Trammel store may sit in the project; its writes are not a change.
    let skip = ":(exclude).trammel";
    let diff = git(
        root,
        &[
            "diff",
            "HEAD",
            "--binary",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "--",
            ".",
            skip,
        ],
    );
    let untracked = git(
        root,
        &[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--",
            ".",
            skip,
        ],
    );
    let (Some(diff), Some(untracked)) = (diff, untracked) else {
        return files_tree(root);
    };
    let others: Vec<String> = String::from_utf8_lossy(&untracked)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect();
    if diff.is_empty() && others.is_empty() {
        return Tree {
            id: format!("commit:{head}{place}"),
            commit: Some(head.clone()),
            git_tree: tree_hash(root, &head),
            label: format!("commit {} (clean)", short(&head)),
            head: Some(head),
            dirty: None,
        };
    }
    let mut bytes = diff;
    for rel in &others {
        let content = std::fs::read(root.join(rel))
            .map(|b| sha256_hex(&b))
            .unwrap_or_default();
        bytes.extend_from_slice(format!("\0{rel}\0{content}").as_bytes());
    }
    let dirty = sha256_hex(&bytes)[..16].to_string();
    let changed = if others.is_empty() {
        "uncommitted changes".to_string()
    } else {
        format!("uncommitted changes, {} untracked file(s)", others.len())
    };
    Tree {
        id: format!("commit:{head}{place}+dirty:{dirty}"),
        commit: None,
        git_tree: None,
        label: format!("working tree on {} with {changed}", short(&head)),
        head: Some(head),
        dirty: Some(dirty),
    }
}

fn files_tree(root: &Path) -> Tree {
    let mut text = String::new();
    for rel in crate::workspace::project_files(root) {
        let content = std::fs::read(root.join(&rel))
            .map(|b| sha256_hex(&b))
            .unwrap_or_default();
        text.push_str(&format!("{rel}\0{content}\0"));
    }
    let id = sha256_hex(text.as_bytes())[..16].to_string();
    Tree {
        id: format!("files:{id}"),
        commit: None,
        git_tree: None,
        head: None,
        dirty: Some(id),
        label: "working tree (not a git commit)".into(),
    }
}

/// The environment part of the key, and the names of the variables that
/// were set.
pub fn environment() -> (String, Vec<String>) {
    let mut names: Vec<String> = ENV_VARS.iter().map(|s| s.to_string()).collect();
    if let Ok(extra) = std::env::var("TRAMMEL_RECEIPT_ENV") {
        names.extend(
            extra
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        );
    }
    let mut text = format!("{} {}\n", std::env::consts::OS, std::env::consts::ARCH);
    let mut set = Vec::new();
    for name in names {
        if let Ok(value) = std::env::var(&name) {
            text.push_str(&format!("{name}={value}\n"));
            set.push(name);
        }
    }
    (sha256_hex(text.as_bytes())[..16].to_string(), set)
}

/// The receipt key for a tree, a command and an environment hash.
pub fn key(tree: &Tree, command: &str, env: &str) -> String {
    sha256_hex(format!("receipt-v1\0{}\0{command}\0{env}", tree.id).as_bytes())
}

/// Receipt key including `strict_skips` when enabled so strict and non-strict
/// skip policies never collide in the receipt cache.
pub fn key_with_options(tree: &Tree, command: &str, env: &str, strict_skips: bool) -> String {
    if strict_skips {
        sha256_hex(format!("receipt-v1\0{}\0{command}\0{env}\0strict_skips=1", tree.id).as_bytes())
    } else {
        key(tree, command, env)
    }
}

/// Receipt key including optional Law G7 host-oracle / spec-lock salt so
/// distinct oracle policies never collide in the cache while default runs keep
/// exact backward-compatible keys.
pub fn key_with_salt(
    tree: &Tree,
    command: &str,
    env: &str,
    strict_skips: bool,
    extra_salt: &str,
) -> String {
    if extra_salt.is_empty() {
        key_with_options(tree, command, env, strict_skips)
    } else {
        sha256_hex(
            format!(
                "receipt-v2\0{}\0{command}\0{env}\0strict_skips={}\0{extra_salt}",
                tree.id,
                u8::from(strict_skips)
            )
            .as_bytes(),
        )
    }
}

/// The pointer Adsertio reads. The path stays `.trammel/store` when the
/// store is moved by `TRAMMEL_DB_PATH` (Adsertio reads that variable too);
/// a store elsewhere inside the project is named by its path.
pub fn evidence(root: &Path, store_dir: &Path, plan: i64, step: i64) -> String {
    let rel = store_dir
        .strip_prefix(root)
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .filter(|p| !p.is_empty() && std::env::var_os("TRAMMEL_DB_PATH").is_none());
    format!(
        "trammel:{}/store#plan-{plan}/step-{step}",
        rel.unwrap_or_else(|| ".trammel".into())
    )
}

/// Seconds since 1970 as `2026-11-29 06:28 UTC`.
pub fn utc(secs: f64) -> String {
    let secs = secs.max(0.0) as i64;
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3600,
        rest % 3600 / 60
    )
}

/// "12 s", "4 min", "3 h", "2 days".
pub fn age(secs: f64) -> String {
    let s = secs.max(0.0);
    if s < 90.0 {
        format!("{} s", s.round() as i64)
    } else if s < 5400.0 {
        format!("{} min", (s / 60.0).round() as i64)
    } else if s < 172_800.0 {
        format!("{} h", (s / 3600.0).round() as i64)
    } else {
        format!("{} days", (s / 86_400.0).round() as i64)
    }
}

pub fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn cut(text: &str, max: usize) -> String {
    let flat = text.replace('\n', " | ");
    if flat.chars().count() <= max {
        flat
    } else {
        format!("{}...", flat.chars().take(max).collect::<String>())
    }
}

/// One line a builder can paste directly into a hand-back report:
/// `verified: <statement> | evidence: <pointer>`.
pub fn verified_line(
    command: &str,
    label: &str,
    test_counts: Option<&Value>,
    evidence: &str,
) -> String {
    let what = if command.is_empty() {
        String::from("verify_step")
    } else {
        format!("`{}`", cut(command, 80))
    };
    let detail = if let Some(tc) = test_counts {
        let ex = canon::get(tc, "executed")
            .and_then(canon::as_i64)
            .unwrap_or(0);
        let p = canon::get(tc, "passed")
            .and_then(canon::as_i64)
            .unwrap_or(0);
        let f = canon::get(tc, "failed")
            .and_then(canon::as_i64)
            .unwrap_or(0);
        let s = canon::get(tc, "skipped")
            .and_then(canon::as_i64)
            .unwrap_or(0);
        format!(" ({ex} executed, {p} passed, {f} failed, {s} skipped)")
    } else {
        " (exit 0, no test counts recognised)".to_string()
    };
    format!("verified: {what} passed on {label}{detail} | evidence: {evidence}")
}

/// One line for a verify outcome: PASS / FAIL / CANCELLED, the command, the
/// tree, and for a failure the first cause and the next call.
pub fn summary(reply: &Value, command: &str, label: &str) -> String {
    let flag = |k: &str| canon::get(reply, k).and_then(canon::as_bool) == Some(true);
    let elapsed = canon::get(reply, "elapsed_s")
        .and_then(canon::as_f64)
        .map(|s| format!(", {s} s"))
        .unwrap_or_default();
    let what = if command.is_empty() {
        String::from("no test command")
    } else {
        format!("`{}`", cut(command, 60))
    };
    if flag("success") {
        if let Some(sk) = canon::get(reply, "skipped")
            .and_then(canon::as_i64)
            .filter(|n| *n > 0)
        {
            return format!("PASS {what} on {label}{elapsed} ({sk} skipped)");
        }
        if canon::get(reply, "test_counts_note").is_some() {
            return format!("PASS {what} on {label}{elapsed} (no test counts recognised)");
        }
        return format!("PASS {what} on {label}{elapsed}");
    }
    if flag("cancelled") {
        return format!("CANCELLED {what} on {label}{elapsed}");
    }
    if flag("timed_out") {
        let limit = canon::get(reply, "timeout_s")
            .and_then(canon::as_i64)
            .unwrap_or(0);
        return format!("FAIL {what} on {label}: timed out after {limit} s. Call verify_step again with a larger timeout_s");
    }
    if let Some(Value::Array(tests)) = canon::get(reply, "failed_tests") {
        if let Some(first) = tests.first() {
            let name = canon::get(first, "name")
                .and_then(canon::as_str)
                .unwrap_or("");
            let excerpt = canon::get(first, "excerpt")
                .and_then(canon::as_str)
                .unwrap_or("");
            let count = tests.len() as i64
                + canon::get(reply, "failed_tests_more")
                    .and_then(canon::as_i64)
                    .unwrap_or(0);
            return format!(
                "FAIL {what} on {label}{elapsed}: {count} test(s) failed, first {name}: {}",
                cut(excerpt, 120)
            );
        }
    }
    if let Some(code) = canon::get(reply, "refused").and_then(canon::as_str) {
        return format!(
            "FAIL {what}: not run ({code}). {}",
            canon::get(reply, "hint")
                .and_then(canon::as_str)
                .unwrap_or("")
        );
    }
    let trace = canon::get(reply, "trace")
        .and_then(canon::as_str)
        .unwrap_or("");
    let first = trace
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("the command exited with an error");
    format!("FAIL {what} on {label}{elapsed}: {}", cut(first, 140))
}

/// The C6 job state of a verify reply.
pub fn status_of(reply: &Value) -> &'static str {
    let flag = |k: &str| canon::get(reply, k).and_then(canon::as_bool) == Some(true);
    if flag("success") {
        "completed"
    } else if flag("cancelled") {
        "cancelled"
    } else {
        "failed"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_and_age_read_like_a_clock() {
        assert_eq!(utc(0.0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(1_764_397_680.0), "2025-11-29 06:28 UTC");
        assert_eq!(utc(951_782_400.0), "2000-02-29 00:00 UTC");
        assert_eq!(age(30.0), "30 s");
        assert_eq!(age(600.0), "10 min");
        assert_eq!(age(7200.0), "2 h");
        assert_eq!(age(3.0 * 86_400.0), "3 days");
    }

    #[test]
    fn the_key_changes_with_the_tree_the_command_and_the_environment() {
        let tree = Tree {
            id: "commit:abc".into(),
            commit: Some("abc".into()),
            git_tree: None,
            head: Some("abc".into()),
            dirty: None,
            label: "commit abc".into(),
        };
        let other = Tree {
            id: "commit:abd".into(),
            ..tree.clone()
        };
        assert_eq!(
            key(&tree, "cargo test", "e1"),
            key(&tree, "cargo test", "e1")
        );
        assert_ne!(
            key(&tree, "cargo test", "e1"),
            key(&other, "cargo test", "e1")
        );
        assert_ne!(
            key(&tree, "cargo test", "e1"),
            key(&tree, "cargo test -q", "e1")
        );
        assert_ne!(
            key(&tree, "cargo test", "e1"),
            key(&tree, "cargo test", "e2")
        );
    }

    #[test]
    fn the_evidence_pointer_names_the_logical_store() {
        let root = Path::new("/p");
        if std::env::var_os("TRAMMEL_DB_PATH").is_none() {
            assert_eq!(
                evidence(root, &root.join(".trammel"), 3, 17),
                "trammel:.trammel/store#plan-3/step-17"
            );
            assert_eq!(
                evidence(root, &root.join("state/tr"), 3, 17),
                "trammel:state/tr/store#plan-3/step-17"
            );
        }
        assert_eq!(
            evidence(
                root,
                Path::new("/home/u/.mem-harness/projects/x/trammel"),
                1,
                2
            ),
            "trammel:.trammel/store#plan-1/step-2"
        );
    }
}
