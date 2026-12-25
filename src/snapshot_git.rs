//! Git index inspection and safe index-only restoration for pre-attempt snapshots.
//!
//! Never asks git to write to the working tree; uses only read-only queries
//! (`rev-parse`, `ls-tree`, `ls-files`) and `update-index --index-info`.

use crate::contract::Failure;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;

/// Git index entry for a single path at stage 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    pub mode: String,
    pub oid: String,
    pub stage: String,
}

pub fn git_in_repo(root: &Path) -> bool {
    crate::gitref::git_cmd(root)
        .args(["rev-parse", "--is-inside-work-tree"])
        .stderr(Stdio::null())
        .output()
        .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true")
        .unwrap_or(false)
}

pub fn git_head_files(root: &Path, scope: &[String]) -> BTreeSet<String> {
    let mut cmd = crate::gitref::git_cmd(root);
    cmd.args(["ls-tree", "-r", "--name-only", "-z", "HEAD", "--"]);
    for rel in scope {
        cmd.arg(rel);
    }
    let Ok(out) = cmd.stderr(Stdio::null()).output() else {
        return BTreeSet::new();
    };
    if !out.status.success() {
        return BTreeSet::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(crate::walk::norm_slash)
        .collect()
}

/// SHA-256 hex digest of `HEAD:<rel>` when `rel` is committed in `HEAD`.
pub fn git_head_blob_sha256(root: &Path, rel: &str) -> Option<String> {
    let out = crate::gitref::git_cmd(root)
        .args(["show", &format!("HEAD:{rel}")])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| crate::hash::sha256_hex(&out.stdout))
}

pub fn git_index_entries(root: &Path, scope: &[String]) -> BTreeMap<String, IndexEntry> {
    let mut cmd = crate::gitref::git_cmd(root);
    cmd.args(["ls-files", "-s", "-z", "--"]);
    for rel in scope {
        cmd.arg(rel);
    }
    let Ok(out) = cmd.stderr(Stdio::null()).output() else {
        return BTreeMap::new();
    };
    if !out.status.success() {
        return BTreeMap::new();
    }
    let mut map = BTreeMap::new();
    for rec in String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|s| !s.is_empty())
    {
        let Some((meta, path)) = rec.split_once('\t') else {
            continue;
        };
        let parts: Vec<&str> = meta.split_whitespace().collect();
        if parts.len() >= 3 && parts[2] == "0" {
            map.insert(
                crate::walk::norm_slash(path),
                IndexEntry {
                    mode: parts[0].to_string(),
                    oid: parts[1].to_string(),
                    stage: parts[2].to_string(),
                },
            );
        }
    }
    map
}

fn git_zero_oid(root: &Path) -> String {
    let is_sha256 = crate::gitref::git_cmd(root)
        .args(["rev-parse", "--show-object-format"])
        .stderr(Stdio::null())
        .output()
        .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "sha256")
        .unwrap_or(false);
    "0".repeat(if is_sha256 { 64 } else { 40 })
}

fn index_info_path(rel: &str) -> String {
    if rel.starts_with('"') || rel.contains('\t') {
        let escaped = rel
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\t', "\\t");
        format!("\"{escaped}\"")
    } else {
        rel.to_string()
    }
}

pub fn restore_git_index(
    root: &Path,
    changes: &[(String, Option<IndexEntry>)],
) -> Result<(), Failure> {
    let zero_oid = git_zero_oid(root);
    let mut payload = String::new();
    for (rel, entry) in changes {
        let p = index_info_path(rel);
        match entry {
            Some(idx) => {
                payload.push_str(&format!("{} {} {}\t{p}\n", idx.mode, idx.oid, idx.stage))
            }
            None => payload.push_str(&format!("0 {zero_oid}\t{p}\n")),
        }
    }
    let mut child = crate::gitref::git_cmd(root)
        .args(["update-index", "--index-info"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            Failure::new(
                "git_index",
                format!("could not run git update-index: {e}"),
                "Check that git is installed",
            )
        })?;
    if let Some(mut input) = child.stdin.take() {
        input.write_all(payload.as_bytes()).map_err(|e| {
            Failure::new(
                "git_index",
                format!("could not write to git update-index: {e}"),
                "Check git repository state",
            )
        })?;
    }
    let out = child.wait_with_output().map_err(|e| {
        Failure::new(
            "git_index",
            format!("git update-index failed: {e}"),
            "Check git repository state",
        )
    })?;
    if !out.status.success() {
        return Err(Failure::new(
            "git_index",
            format!(
                "git update-index failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
            "Verify the git index is not locked by another process",
        ));
    }
    Ok(())
}
