//! Idea 1.8 (Law G7 — Host-Side Ground-Truth Receipts).
//!
//! First principles:
//! - Guest-emitted pass markers (e.g. `{"passed": true}`) are untrusted
//!   telemetry and NEVER prove success on their own (`guest_summary_trusted_alone: false`).
//! - The host inspects service socket reachability before and after execution,
//!   wire provenance against expected upstream peers, raw stderr cleanliness,
//!   executed/expected/skipped test target counts, and raw output artifact
//!   byte entropy. Any failed host check fails the run closed.
//! - Receipts follow Schema v2 while preserving `"role": "receipt"` so
//!   downstream consumers (`Praxis`, `Adsertio`) remain compatible.

use crate::canon;
use crate::json::Value;
use crate::velum::crypto::sha256_hex;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

pub use crate::spec_lock::{verify_spec_lock, SpecLockReport};

/// Schema version emitted on all v2 host-oracle receipts.
pub const RECEIPT_SCHEMA_VERSION: i64 = 2;

/// Receipt kind string for Law G7 host-side ground-truth receipts.
pub const RECEIPT_KIND_HOST_ORACLE: &str = "host_oracle";

/// Optional host-side oracle configuration parsed from `verify_step` arguments.
#[derive(Clone, Debug, Default)]
pub struct HostOracleSpec {
    pub explicit: bool,
    pub service_addr: Option<String>,
    pub service_timeout_ms: u64,
    pub expected_upstream_addr: Option<String>,
    pub observed_wire_peer: Option<String>,
    pub wire_capture_path: Option<String>,
    pub expected_target_count: Option<u64>,
    pub forbid_skips: bool,
    pub require_stderr_clean: bool,
    pub artifact_paths: Vec<String>,
    pub min_artifact_bytes: usize,
    pub min_artifact_entropy: f64,
}

impl HostOracleSpec {
    /// Parse optional `host_oracle` configuration object from tool arguments.
    pub fn from_args(args: &Value) -> Self {
        let Some(cfg) = canon::get(args, "host_oracle").filter(|v| !matches!(v, Value::Null))
        else {
            return Self {
                explicit: false,
                service_timeout_ms: 300,
                min_artifact_bytes: 16,
                min_artifact_entropy: 1.0,
                ..Self::default()
            };
        };
        let service_addr = opt_str(cfg, "service_addr").or_else(|| {
            canon::get(cfg, "service_port")
                .and_then(canon::as_i64)
                .filter(|p| *p > 0 && *p <= 65535)
                .map(|p| format!("127.0.0.1:{p}"))
        });
        let service_timeout_ms = canon::get(cfg, "service_timeout_ms")
            .and_then(canon::as_i64)
            .map(|n| n.clamp(50, 10_000) as u64)
            .unwrap_or(300);
        let expected_target_count = canon::get(cfg, "expected_target_count")
            .and_then(canon::as_i64)
            .filter(|n| *n >= 0)
            .map(|n| n as u64);
        let forbid_skips = canon::get(cfg, "forbid_skips")
            .and_then(canon::as_bool)
            .unwrap_or(true);
        let require_stderr_clean = canon::get(cfg, "require_stderr_clean")
            .and_then(canon::as_bool)
            .unwrap_or(false);
        let artifact_paths = canon::get(cfg, "artifact_paths")
            .and_then(canon::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(canon::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        let min_artifact_bytes = canon::get(cfg, "min_artifact_bytes")
            .and_then(canon::as_i64)
            .map(|n| n.max(1) as usize)
            .unwrap_or(16);
        let min_artifact_entropy = canon::get(cfg, "min_artifact_entropy")
            .and_then(canon::as_f64)
            .map(|v| v.clamp(0.0, 8.0))
            .unwrap_or(1.0);
        Self {
            explicit: true,
            service_addr,
            service_timeout_ms,
            expected_upstream_addr: opt_str(cfg, "expected_upstream_addr"),
            observed_wire_peer: opt_str(cfg, "observed_wire_peer"),
            wire_capture_path: opt_str(cfg, "wire_capture_path"),
            expected_target_count,
            forbid_skips,
            require_stderr_clean,
            artifact_paths,
            min_artifact_bytes,
            min_artifact_entropy,
        }
    }

    /// True when host checks inspect live runtime/host state outside the git tree
    /// hash (live service socket, wire capture, or host/gitignored artifacts), so
    /// receipt caching must be bypassed.
    pub fn needs_live_probe(&self) -> bool {
        self.service_addr.is_some()
            || self.wire_capture_path.is_some()
            || !self.artifact_paths.is_empty()
    }

    /// Deterministic salt appended to the receipt cache key so runs with
    /// distinct host-oracle configurations never collide in the cache.
    pub fn cache_salt(&self) -> String {
        if !self.explicit {
            return String::new();
        }
        let raw = format!(
            "ho:{:?}:{:?}:{:?}:{:?}:{:?}:{}:{}:{:?}:{}:{:.4}",
            self.service_addr,
            self.expected_upstream_addr,
            self.observed_wire_peer,
            self.wire_capture_path,
            self.expected_target_count,
            self.forbid_skips,
            self.require_stderr_clean,
            self.artifact_paths,
            self.min_artifact_bytes,
            self.min_artifact_entropy,
        );
        sha256_hex(raw.as_bytes())[..16].to_string()
    }
}

/// Host-measured ground-truth checks recorded on every Schema v2 receipt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostChecks {
    pub service_health_before: String,
    pub service_health_after: String,
    pub wire_provenance: String,
    pub stderr_clean: bool,
    pub executed_target_count: u64,
    pub expected_target_count: u64,
    pub skipped_target_count: u64,
    pub raw_artifact_entropy_ok: bool,
}

impl HostChecks {
    pub fn to_value(&self) -> Value {
        canon::obj(vec![
            (
                "service_health_before",
                Value::string(&self.service_health_before),
            ),
            (
                "service_health_after",
                Value::string(&self.service_health_after),
            ),
            ("wire_provenance", Value::string(&self.wire_provenance)),
            ("stderr_clean", Value::Bool(self.stderr_clean)),
            (
                "executed_target_count",
                Value::Int(self.executed_target_count as i64),
            ),
            (
                "expected_target_count",
                Value::Int(self.expected_target_count as i64),
            ),
            (
                "skipped_target_count",
                Value::Int(self.skipped_target_count as i64),
            ),
            (
                "raw_artifact_entropy_ok",
                Value::Bool(self.raw_artifact_entropy_ok),
            ),
        ])
    }
}

/// Result of evaluating all host-side Law G7 checks.
#[derive(Clone, Debug)]
pub struct HostOracleReport {
    pub checks: HostChecks,
    pub passed: bool,
    pub reasons: Vec<String>,
    pub guest_claimed_pass: bool,
}

/// Probe TCP reachability of the configured service endpoint.
pub fn probe_service_health(spec: &HostOracleSpec) -> String {
    let Some(addr) = spec.service_addr.as_deref() else {
        return "NOT_APPLICABLE".to_string();
    };
    let timeout = Duration::from_millis(spec.service_timeout_ms.max(50));
    let Ok(addrs) = addr.to_socket_addrs() else {
        return "DOWN".to_string();
    };
    for sock in addrs {
        if TcpStream::connect_timeout(&sock, timeout).is_ok() {
            return "RUNNING".to_string();
        }
    }
    "DOWN".to_string()
}

/// Evaluate all Law G7 host checks after the command finishes, while the
/// sandbox workspace is still present on disk.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_host_checks(
    spec: &HostOracleSpec,
    ws_tree: &Path,
    project_root: &Path,
    service_before: String,
    service_after: String,
    raw_stdout: &str,
    raw_stderr: &str,
    cmd_success: bool,
    executed_targets: u64,
    skipped_targets: u64,
    strict_skips: bool,
) -> HostOracleReport {
    let mut reasons = Vec::new();
    let guest_claimed_pass = guest_emitted_pass_marker(raw_stdout);

    if service_before == "DOWN" {
        reasons.push("service_health_before is DOWN".into());
    }
    if service_after == "DOWN" {
        reasons.push("service_health_after is DOWN".into());
    }

    let wire_provenance = evaluate_wire_provenance(spec, ws_tree, project_root);
    if wire_provenance == "loopback_impostor_detected" {
        reasons.push("wire_provenance detected loopback impostor or mismatched upstream".into());
    } else if wire_provenance == "wire_capture_outside_root" {
        reasons.push("wire_capture_path escapes workspace/project_root".into());
    }

    let stderr_clean = evaluate_stderr_clean(raw_stderr, cmd_success, spec.require_stderr_clean);
    if (spec.explicit || spec.require_stderr_clean) && !stderr_clean {
        reasons.push("stderr_clean is false (host captured error or dirty stderr)".into());
    }

    let expected_targets = spec.expected_target_count.unwrap_or(executed_targets);
    if let Some(expected) = spec.expected_target_count {
        if executed_targets != expected {
            reasons.push(format!(
                "executed_target_count ({executed_targets}) != expected_target_count ({expected})"
            ));
        }
    }
    if (strict_skips || (spec.explicit && spec.forbid_skips)) && skipped_targets > 0 {
        reasons.push(format!(
            "skipped_target_count ({skipped_targets}) > 0 under host oracle policy"
        ));
    }

    let (raw_artifact_entropy_ok, artifact_issues) =
        evaluate_artifacts(spec, ws_tree, project_root);
    reasons.extend(artifact_issues);

    if !reasons.is_empty() && guest_claimed_pass {
        reasons.push(
            "guest emitted passed=true summary, but host oracle checks failed closed (guest_summary_trusted_alone=false)".into(),
        );
    }

    let checks = HostChecks {
        service_health_before: service_before,
        service_health_after: service_after,
        wire_provenance,
        stderr_clean,
        executed_target_count: executed_targets,
        expected_target_count: expected_targets,
        skipped_target_count: skipped_targets,
        raw_artifact_entropy_ok,
    };
    HostOracleReport {
        checks,
        passed: reasons.is_empty(),
        reasons,
        guest_claimed_pass,
    }
}

fn guest_emitted_pass_marker(stdout: &str) -> bool {
    let compact: String = stdout
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    compact.contains("\"passed\":true") || compact.contains("\"success\":true")
}

fn evaluate_stderr_clean(raw_stderr: &str, cmd_success: bool, strict_empty: bool) -> bool {
    let trimmed = raw_stderr.trim();
    if strict_empty {
        return trimmed.is_empty();
    }
    if trimmed.is_empty() {
        return true;
    }
    if !cmd_success {
        return false;
    }
    let low = trimmed.to_ascii_lowercase();
    for needle in [
        "panicked at",
        "traceback (most recent call last)",
        "segmentation fault",
        "fatal:",
        "error:",
        "exception:",
    ] {
        if low.contains(needle) {
            return false;
        }
    }
    true
}

fn evaluate_wire_provenance(spec: &HostOracleSpec, ws_tree: &Path, project_root: &Path) -> String {
    let observed: Vec<String> = if let Some(peer) = spec.observed_wire_peer.as_deref() {
        vec![peer.to_string()]
    } else if let Some(rel) = spec.wire_capture_path.as_deref() {
        match read_artifact_bytes(rel, ws_tree, project_root) {
            ArtifactRead::Bytes(b) => String::from_utf8_lossy(&b)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect(),
            ArtifactRead::OutsideRoot(_) => return "wire_capture_outside_root".to_string(),
            ArtifactRead::Missing => Vec::new(),
        }
    } else {
        Vec::new()
    };
    match (spec.expected_upstream_addr.as_deref(), observed.is_empty()) {
        (None, true) => "not_applicable".to_string(),
        (Some(_), true) => "loopback_impostor_detected".to_string(),
        (None, false) => {
            if observed.iter().any(|obs| is_loopback_endpoint(obs)) {
                "loopback_impostor_detected".to_string()
            } else {
                "verified_upstream".to_string()
            }
        }
        (Some(exp), false) => {
            if !is_loopback_endpoint(exp) && observed.iter().any(|obs| is_loopback_endpoint(obs)) {
                return "loopback_impostor_detected".to_string();
            }
            if observed
                .iter()
                .all(|obs| normalize_endpoint(exp) == normalize_endpoint(obs))
            {
                "verified_upstream".to_string()
            } else {
                "loopback_impostor_detected".to_string()
            }
        }
    }
}

fn normalize_endpoint(ep: &str) -> String {
    let low = ep.trim().to_ascii_lowercase();
    low.trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .to_string()
}

fn is_loopback_endpoint(ep: &str) -> bool {
    crate::compact_io::is_loopback_endpoint(ep)
}

fn evaluate_artifacts(
    spec: &HostOracleSpec,
    ws_tree: &Path,
    project_root: &Path,
) -> (bool, Vec<String>) {
    if spec.artifact_paths.is_empty() {
        return (true, Vec::new());
    }
    let mut issues = Vec::new();
    for rel in &spec.artifact_paths {
        let bytes = match read_artifact_bytes(rel, ws_tree, project_root) {
            ArtifactRead::Bytes(b) => b,
            ArtifactRead::Missing => {
                issues.push(format!("artifact {rel:?} missing on host disk"));
                continue;
            }
            ArtifactRead::OutsideRoot(reason) => {
                issues.push(format!("artifact {rel:?} escapes project_root: {reason}"));
                continue;
            }
        };
        if bytes.len() < spec.min_artifact_bytes {
            issues.push(format!(
                "artifact {rel:?} too small ({} bytes < min {})",
                bytes.len(),
                spec.min_artifact_bytes
            ));
            continue;
        }
        let entropy = shannon_entropy_bytes(&bytes);
        let all_same = bytes.iter().all(|b| *b == bytes[0]);
        if all_same || entropy < spec.min_artifact_entropy {
            issues.push(format!(
                "artifact {rel:?} failed entropy floor ({entropy:.2} < {:.2} bits/byte)",
                spec.min_artifact_entropy
            ));
        }
    }
    (issues.is_empty(), issues)
}

enum ArtifactRead {
    Bytes(Vec<u8>),
    Missing,
    OutsideRoot(String),
}

fn read_artifact_bytes(rel: &str, ws_tree: &Path, project_root: &Path) -> ArtifactRead {
    let is_abs = Path::new(rel).is_absolute();
    let ws_confined = crate::compact_io::confine_path_in_root(ws_tree, rel);
    let root_confined = crate::compact_io::confine_path_in_root(project_root, rel);
    if is_abs {
        if ws_confined.is_err() && root_confined.is_err() {
            let msg = root_confined
                .err()
                .or_else(|| ws_confined.err())
                .map(|f| f.message)
                .unwrap_or_else(|| "path escapes root".into());
            return ArtifactRead::OutsideRoot(msg);
        }
    } else if let Err(fail) = &root_confined {
        return ArtifactRead::OutsideRoot(fail.message.clone());
    } else if let Err(fail) = &ws_confined {
        return ArtifactRead::OutsideRoot(fail.message.clone());
    }
    if let Ok(p) = ws_confined {
        if let Ok(bytes) = std::fs::read(&p) {
            return ArtifactRead::Bytes(bytes);
        }
    }
    if let Ok(p) = root_confined {
        if let Ok(bytes) = std::fs::read(&p) {
            return ArtifactRead::Bytes(bytes);
        }
    }
    ArtifactRead::Missing
}

/// Shannon entropy in bits per byte over raw bytes (`0.0..=8.0`).
pub fn shannon_entropy_bytes(bytes: &[u8]) -> f64 {
    if bytes.is_empty() {
        return 0.0;
    }
    let mut counts = [0u64; 256];
    for &b in bytes {
        counts[b as usize] += 1;
    }
    let total = bytes.len() as f64;
    let mut h = 0.0f64;
    for &c in &counts {
        if c > 0 {
            let p = (c as f64) / total;
            h -= p * p.log2();
        }
    }
    h
}

/// Returns `true` when `s` is a valid full 40-char SHA-1 or 64-char SHA-256 hex git OID.
pub fn is_valid_git_oid(s: &str) -> bool {
    let t = s.trim();
    (t.len() == 40 || t.len() == 64) && t.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Stamp Schema v2 host-oracle identity, confirmation, and git-tree provenance
/// fields onto a `verify_step` / `verify_fix` JSON receipt reply so downstream
/// verifiers (`Adsertio`'s `trammel:<json>#host-oracle`) verify real receipts
/// cleanly without stripping existing Trammel fields (`success`, `status`, etc.).
pub fn stamp_v2_receipt_fields(
    reply: &mut Value,
    passed: bool,
    git_tree: Option<&str>,
    git_commit: Option<&str>,
) {
    canon::insert(reply, "tool", Value::string("trammel"));
    canon::insert(reply, "schema_version", Value::Int(RECEIPT_SCHEMA_VERSION));
    canon::insert(reply, "passed", Value::Bool(passed));
    if canon::get(reply, "receipt_kind").is_none() {
        canon::insert(
            reply,
            "receipt_kind",
            Value::string(RECEIPT_KIND_HOST_ORACLE),
        );
    }
    if canon::get(reply, "guest_summary_trusted_alone").is_none() {
        canon::insert(reply, "guest_summary_trusted_alone", Value::Bool(false));
    }
    if let Some(tree) = git_tree.map(str::trim).filter(|s| is_valid_git_oid(s)) {
        canon::insert(reply, "git_tree", Value::string(tree.to_ascii_lowercase()));
    }
    if let Some(commit) = git_commit.map(str::trim).filter(|s| is_valid_git_oid(s)) {
        if canon::get(reply, "git_commit").is_none() {
            canon::insert(
                reply,
                "git_commit",
                Value::string(commit.to_ascii_lowercase()),
            );
        }
    }
    if let Value::Object(pairs) = reply {
        const PINNED: &[&str] = &[
            "tool",
            "schema_version",
            "receipt_kind",
            "passed",
            "success",
            "status",
            "guest_summary_trusted_alone",
            "git_tree",
            "git_commit",
            "host_checks",
        ];
        pairs.sort_by_key(|(k, _)| PINNED.iter().position(|p| p == k).unwrap_or(PINNED.len()));
    }
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    canon::get(v, key)
        .and_then(canon::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}
