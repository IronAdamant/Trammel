//! Pre-attempt file snapshots and serialization.
//!
//! Rollback execution lives in `crate::snapshot_rollback` and git index queries
//! live in `crate::snapshot_git`.

use crate::canon;
use crate::contract::Failure;
use crate::hash::sha256_hex;
use crate::json::Value;
use crate::snapshot_git::{git_in_repo, git_index_entries};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub use crate::snapshot_git::{git_head_blob_sha256, git_head_files, IndexEntry};
pub use crate::snapshot_rollback::{apply_rollback, apply_rollback_with_options, RollbackOptions};

/// Snapshot metadata for one declared path at the start of an attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub path: String,
    pub kind: String,
    pub sha256: Option<String>,
    pub copy: Option<String>,
    pub mode: Option<u32>,
    pub index: Option<IndexEntry>,
    pub dirty_vs_head: bool,
}

/// Full start snapshot captured by `record_attempt` (`phase: "start"`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartSnapshot {
    pub declared_files: Vec<String>,
    pub in_git: bool,
    pub tracked_in_head: Vec<String>,
    pub existing_untracked: Vec<String>,
    pub hashes: BTreeMap<String, String>,
    pub entries: Vec<SnapshotEntry>,
}

/// Outcome of rolling back against a start snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RollbackOutcome {
    pub dry_run: bool,
    pub declared_files: Vec<String>,
    pub restored: Vec<String>,
    pub restored_tracked: Vec<String>,
    pub removed_created: Vec<String>,
    pub unchanged: Vec<String>,
    pub preserved_pre_existing: Vec<String>,
    pub index_restored: Vec<String>,
    pub left_alone: Vec<(String, String)>,
    pub user_hunks_preserved: Vec<String>,
    pub user_hunk_conflicts: Vec<(String, String)>,
}

/// Validate a project-relative path staying strictly inside `project_root`.
pub fn validate_rel_path(raw: &str) -> Result<String, String> {
    if raw.contains('\n') || raw.contains('\r') || raw.contains('\0') || raw.trim().is_empty() {
        return Err(format!(
            "path {raw:?} must be a non-empty single-line relative path"
        ));
    }
    if Path::new(raw).is_absolute()
        || raw.contains(':')
        || raw.starts_with('/')
        || raw.starts_with('\\')
    {
        return Err(format!("path {raw:?} must be relative to project_root"));
    }
    let slash = raw.replace('\\', "/");
    if slash.split('/').any(|seg| {
        seg == ".."
            || seg.eq_ignore_ascii_case(".git")
            || seg.eq_ignore_ascii_case(".trammel")
            || crate::compact_io::is_reserved_dos_device_component(seg)
            || (cfg!(windows) && ((seg != "." && seg.ends_with('.')) || seg.ends_with(' ')))
    }) {
        return Err(format!(
            "path {raw:?} must stay inside project_root and never target .git, .trammel, or reserved DOS devices"
        ));
    }
    let clean = crate::walk::norm_slash(&slash);
    if clean.is_empty() {
        return Err(format!("path {raw:?} normalized to an empty path"));
    }
    Ok(clean)
}

pub fn normalize_scope(files: &[String]) -> Result<Vec<String>, Failure> {
    if files.is_empty() {
        return Err(Failure::new(
            "empty_scope",
            "declared files list is empty",
            "Pass at least one project-relative file path",
        ));
    }
    let mut out = Vec::new();
    for raw in files {
        let clean = validate_rel_path(raw).map_err(|msg| {
            Failure::new(
                "bad_path",
                msg,
                "Use project-relative paths without .., .git, or .trammel",
            )
        })?;
        if !out.contains(&clean) {
            out.push(clean);
        }
    }
    out.sort();
    Ok(out)
}

#[cfg(windows)]
pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

pub(crate) fn has_symlink_parent(root: &Path, rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.len() <= 1 {
        return false;
    }
    let mut cur = root.to_path_buf();
    for seg in &parts[..parts.len() - 1] {
        cur.push(seg);
        if fs::symlink_metadata(&cur)
            .map(|m| is_symlink_or_reparse(&m))
            .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

pub(crate) fn is_safe_copy_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && !name.contains('\\') && !name.contains("..")
}

/// Capture exact pre-attempt bytes, Unix modes, and git index state for every
/// path in `declared_files`, storing copies under `<store_dir>/snapshots/`.
pub fn take_start_snapshot(
    root: &Path,
    store_dir: &Path,
    tag: &str,
    declared_files: &[String],
) -> Result<StartSnapshot, Failure> {
    let normalized = normalize_scope(declared_files)?;
    let in_git = git_in_repo(root);
    let in_head = if in_git {
        git_head_files(root, &normalized)
    } else {
        BTreeSet::new()
    };
    let index_map = if in_git {
        git_index_entries(root, &normalized)
    } else {
        BTreeMap::new()
    };
    let snapshots_dir = store_dir.join("snapshots");
    let mut tracked_in_head = Vec::new();
    let mut existing_untracked = Vec::new();
    let mut hashes = BTreeMap::new();
    let mut entries = Vec::new();

    for (idx, rel) in normalized.iter().enumerate() {
        if has_symlink_parent(root, rel) {
            return Err(Failure::new(
                "bad_path",
                format!("path {rel:?} traverses a symlink inside project_root"),
                "Use real project-relative paths without symlinked parent directories",
            ));
        }
        let abs = root.join(rel);
        let index = index_map.get(rel).cloned();
        let entry = match fs::symlink_metadata(&abs) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => SnapshotEntry {
                path: rel.clone(),
                kind: "absent".into(),
                sha256: None,
                copy: None,
                mode: None,
                index,
                dirty_vs_head: in_head.contains(rel),
            },
            Err(err) => {
                return Err(Failure::new(
                    "snapshot_read",
                    format!("could not inspect {rel}: {err}"),
                    "Check file permissions in project_root",
                ));
            }
            Ok(meta) if is_symlink_or_reparse(&meta) => SnapshotEntry {
                path: rel.clone(),
                kind: "symlink".into(),
                sha256: None,
                copy: None,
                mode: None,
                index,
                dirty_vs_head: false,
            },
            Ok(meta) if meta.is_dir() => SnapshotEntry {
                path: rel.clone(),
                kind: "directory".into(),
                sha256: None,
                copy: None,
                mode: None,
                index,
                dirty_vs_head: false,
            },
            Ok(meta) => {
                let bytes = fs::read(&abs).map_err(|e| {
                    Failure::new(
                        "snapshot_read",
                        format!("could not read {rel} for snapshot: {e}"),
                        "Check file permissions in project_root",
                    )
                })?;
                let hash = sha256_hex(&bytes);
                let dirty_vs_head = in_git
                    && in_head.contains(rel)
                    && git_head_blob_sha256(root, rel).as_deref() != Some(hash.as_str());
                fs::create_dir_all(&snapshots_dir).map_err(|e| {
                    Failure::new(
                        "snapshot_write",
                        format!("could not create snapshots directory: {e}"),
                        "Check that the store directory is writable",
                    )
                })?;
                let copy_name = format!("{tag}-{idx:04}-{}.bin", &hash[..12]);
                write_file_retry(&snapshots_dir.join(&copy_name), &bytes).map_err(|e| {
                    Failure::new(
                        "snapshot_write",
                        format!("could not save snapshot copy for {rel}: {e}"),
                        "Check that the store directory is writable",
                    )
                })?;
                let mode = file_mode(&meta);
                hashes.insert(rel.clone(), hash.clone());
                if !in_head.contains(rel) {
                    existing_untracked.push(rel.clone());
                }
                SnapshotEntry {
                    path: rel.clone(),
                    kind: "file".into(),
                    sha256: Some(hash),
                    copy: Some(copy_name),
                    mode,
                    index,
                    dirty_vs_head,
                }
            }
        };
        if in_head.contains(rel) {
            tracked_in_head.push(rel.clone());
        }
        entries.push(entry);
    }

    Ok(StartSnapshot {
        declared_files: normalized,
        in_git,
        tracked_in_head,
        existing_untracked,
        hashes,
        entries,
    })
}

/// Short human summary of a start snapshot, e.g. `"1 file"` or `"3 files, 2 absent"`.
pub fn summary_text(snap: &StartSnapshot) -> String {
    let files = snap.entries.iter().filter(|e| e.kind == "file").count();
    let absent = snap.entries.iter().filter(|e| e.kind == "absent").count();
    let noun = if files == 1 { "file" } else { "files" };
    if absent > 0 {
        format!("{files} {noun}, {absent} absent")
    } else {
        format!("{files} {noun}")
    }
}

pub fn entries_to_value(entries: &[SnapshotEntry]) -> Value {
    Value::Array(
        entries
            .iter()
            .map(|e| {
                let mut fields = vec![
                    ("path", Value::string(e.path.clone())),
                    ("kind", Value::string(e.kind.clone())),
                ];
                if let Some(h) = &e.sha256 {
                    fields.push(("sha256", Value::string(h.clone())));
                }
                if let Some(c) = &e.copy {
                    fields.push(("copy", Value::string(c.clone())));
                }
                if let Some(m) = e.mode {
                    fields.push(("mode", Value::Int(i64::from(m))));
                }
                if let Some(idx) = &e.index {
                    fields.push(("index_mode", Value::string(idx.mode.clone())));
                    fields.push(("index_oid", Value::string(idx.oid.clone())));
                    fields.push(("index_stage", Value::string(idx.stage.clone())));
                }
                if e.dirty_vs_head {
                    fields.push(("dirty_vs_head", Value::Bool(true)));
                }
                canon::obj(fields)
            })
            .collect(),
    )
}

pub fn entries_from_value(row: &Value) -> Vec<SnapshotEntry> {
    let Some(items) = canon::get(row, "snapshot_entries").and_then(canon::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let path = canon::get(item, "path")
                .and_then(canon::as_str)?
                .to_string();
            let kind = canon::get(item, "kind")
                .and_then(canon::as_str)?
                .to_string();
            let index = match (
                canon::get(item, "index_mode").and_then(canon::as_str),
                canon::get(item, "index_oid").and_then(canon::as_str),
            ) {
                (Some(mode), Some(oid)) => Some(IndexEntry {
                    mode: mode.to_string(),
                    oid: oid.to_string(),
                    stage: canon::get(item, "index_stage")
                        .and_then(canon::as_str)
                        .unwrap_or("0")
                        .to_string(),
                }),
                _ => None,
            };
            Some(SnapshotEntry {
                path,
                kind,
                sha256: canon::get(item, "sha256")
                    .and_then(canon::as_str)
                    .map(String::from),
                copy: canon::get(item, "copy")
                    .and_then(canon::as_str)
                    .map(String::from),
                mode: canon::get(item, "mode")
                    .and_then(canon::as_i64)
                    .and_then(|m| u32::try_from(m).ok()),
                index,
                dirty_vs_head: canon::get(item, "dirty_vs_head")
                    .and_then(canon::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

/// Delete all saved copy files belonging to a snapshot record.
pub fn delete_saved_copies(store_dir: &Path, row: &Value) {
    let snapshots_dir = store_dir.join("snapshots");
    for entry in entries_from_value(row) {
        if let Some(copy_name) = entry.copy.filter(|n| is_safe_copy_name(n)) {
            let _ = fs::remove_file(snapshots_dir.join(copy_name));
        }
    }
}

pub(crate) fn write_file_retry(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    for attempt in 0..5 {
        match fs::write(path, bytes) {
            Ok(()) => return Ok(()),
            Err(err)
                if attempt < 4 && matches!(err.kind(), std::io::ErrorKind::PermissionDenied) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(25 * (attempt + 1)));
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!()
}

#[cfg(unix)]
pub(crate) fn file_mode(meta: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(meta.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
pub(crate) fn file_mode(_meta: &fs::Metadata) -> Option<u32> {
    None
}

#[cfg(unix)]
pub(crate) fn apply_file_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
pub(crate) fn apply_file_mode(_path: &Path, _mode: u32) {}

pub fn snapshots_dir(store_dir: &Path) -> PathBuf {
    store_dir.join("snapshots")
}
