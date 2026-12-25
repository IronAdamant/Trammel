//! Apply a safe rollback from saved pre-attempt bytes and git index metadata.
//!
//! Never asks git to write to the working tree; writes saved bytes directly,
//! removes only regular files that did not exist at the start, leaves
//! directories and symlinks alone, never falls back to HEAD, and runs a
//! pre-rollback user-hunk safety check (Idea 1.12) so pre-existing or
//! post-attempt user-authored uncommitted hunks are never destroyed.

use crate::canon;
use crate::contract::Failure;
use crate::hash::sha256_hex;
use crate::json::Value;
use crate::snapshot::{
    apply_file_mode, entries_from_value, file_mode, has_symlink_parent, is_safe_copy_name,
    is_symlink_or_reparse, normalize_scope, write_file_retry, RollbackOutcome, SnapshotEntry,
};
use crate::snapshot_git::{git_head_blob_sha256, git_index_entries, restore_git_index, IndexEntry};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Controls pre-rollback user-hunk safety enforcement.
#[derive(Clone, Debug, Default)]
pub struct RollbackOptions {
    /// When true, refuses to overwrite any tracked file that already had
    /// pre-existing uncommitted user-authored hunks vs `HEAD` before the
    /// attempt started.
    pub protect_user_hunks: bool,
    /// Optional map of expected post-attempt worker SHA-256 digests; if a file
    /// on disk matches neither the pre-attempt snapshot nor the worker's
    /// recorded post-attempt digest, it holds concurrent/post-attempt user
    /// hunks and is left untouched.
    pub expected_worker_hashes: BTreeMap<String, String>,
}

/// Apply rollback strictly from saved pre-attempt bytes and git index metadata.
pub fn apply_rollback(
    root: &Path,
    store_dir: &Path,
    snapshot_row: &Value,
    requested_files: Option<&[String]>,
    dry_run: bool,
) -> Result<RollbackOutcome, Failure> {
    apply_rollback_with_options(
        root,
        store_dir,
        snapshot_row,
        requested_files,
        dry_run,
        &RollbackOptions::default(),
    )
}

/// Apply rollback with explicit Idea 1.12 pre-rollback user-hunk safety checks.
pub fn apply_rollback_with_options(
    root: &Path,
    store_dir: &Path,
    snapshot_row: &Value,
    requested_files: Option<&[String]>,
    dry_run: bool,
    opts: &RollbackOptions,
) -> Result<RollbackOutcome, Failure> {
    let entries = entries_from_value(snapshot_row);
    let in_git = canon::get(snapshot_row, "snapshot_in_git")
        .and_then(canon::as_bool)
        .unwrap_or(false);
    let tracked_in_head: BTreeSet<String> = canon::get(snapshot_row, "pre_tracked")
        .and_then(canon::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(canon::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let entry_map: BTreeMap<String, SnapshotEntry> =
        entries.into_iter().map(|e| (e.path.clone(), e)).collect();
    let declared: Vec<String> = match requested_files {
        Some(list) if !list.is_empty() => normalize_scope(list)?,
        _ => entry_map.keys().cloned().collect(),
    };
    let in_snap: Vec<String> = declared
        .iter()
        .filter(|p| entry_map.contains_key(*p))
        .cloned()
        .collect();
    let current_index = if in_git && !in_snap.is_empty() {
        git_index_entries(root, &in_snap)
    } else {
        BTreeMap::new()
    };

    let snapshots_dir = store_dir.join("snapshots");
    let mut outcome = RollbackOutcome {
        dry_run,
        declared_files: declared.clone(),
        ..RollbackOutcome::default()
    };
    let mut index_changes: Vec<(String, Option<IndexEntry>)> = Vec::new();

    for rel in &declared {
        let Some(entry) = entry_map.get(rel) else {
            let reason = if in_git && has_live_uncommitted_user_hunks(root, rel) {
                let msg =
                    "not in the start snapshot (pre-existing uncommitted user hunks); left alone";
                outcome
                    .user_hunk_conflicts
                    .push((rel.clone(), msg.to_string()));
                msg
            } else {
                "not in the start snapshot; left alone"
            };
            outcome.left_alone.push((rel.clone(), reason.into()));
            continue;
        };
        if has_symlink_parent(root, rel) {
            outcome
                .left_alone
                .push((rel.clone(), "parent path is a symlink; left alone".into()));
            continue;
        }
        let abs = root.join(rel);
        let mut working_ok = true;
        match entry.kind.as_str() {
            "file" => {
                working_ok = rollback_file_entry(
                    root,
                    &abs,
                    rel,
                    entry,
                    &snapshots_dir,
                    in_git,
                    tracked_in_head.contains(rel),
                    dry_run,
                    opts,
                    &mut outcome,
                )?;
            }
            "absent" => rollback_absent_entry(&abs, rel, dry_run, opts, &mut outcome)?,
            "directory" => outcome.left_alone.push((
                rel.clone(),
                "path was a directory at start; left alone".into(),
            )),
            "symlink" => outcome.left_alone.push((
                rel.clone(),
                "path was a symlink at start; left alone".into(),
            )),
            _ => {}
        }
        if in_git && working_ok && current_index.get(rel) != entry.index.as_ref() {
            outcome.index_restored.push(rel.clone());
            index_changes.push((rel.clone(), entry.index.clone()));
        }
    }

    if !dry_run && !index_changes.is_empty() {
        restore_git_index(root, &index_changes)?;
    }

    outcome.restored.sort();
    outcome.restored_tracked.sort();
    outcome.removed_created.sort();
    outcome.unchanged.sort();
    outcome.preserved_pre_existing.sort();
    outcome.index_restored.sort();
    outcome.left_alone.sort();
    outcome.user_hunks_preserved.sort();
    outcome.user_hunk_conflicts.sort();
    Ok(outcome)
}

fn has_live_uncommitted_user_hunks(root: &Path, rel: &str) -> bool {
    let Some(head_sha) = git_head_blob_sha256(root, rel) else {
        return false;
    };
    let Ok(cur) = fs::read(root.join(rel)) else {
        return true;
    };
    sha256_hex(&cur) != head_sha
}

#[allow(clippy::too_many_arguments)]
fn rollback_file_entry(
    root: &Path,
    abs: &Path,
    rel: &str,
    entry: &SnapshotEntry,
    snapshots_dir: &Path,
    in_git: bool,
    is_tracked: bool,
    dry_run: bool,
    opts: &RollbackOptions,
    outcome: &mut RollbackOutcome,
) -> Result<bool, Failure> {
    let expected_hash = entry.sha256.as_deref().unwrap_or("");
    let had_pre_user_hunks = entry.dirty_vs_head
        || (in_git
            && is_tracked
            && git_head_blob_sha256(root, rel).as_deref() != Some(expected_hash));

    let mut cur_hash_opt = None;
    if let Ok(meta) = fs::symlink_metadata(abs) {
        if meta.is_dir() {
            outcome.left_alone.push((
                rel.to_string(),
                "path is now a directory; left alone".into(),
            ));
            return Ok(false);
        }
        if !is_symlink_or_reparse(&meta) && meta.is_file() {
            if let Ok(cur_bytes) = fs::read(abs) {
                let cur_hash = sha256_hex(&cur_bytes);
                let mode_matches = entry
                    .mode
                    .map(|m| file_mode(&meta) == Some(m))
                    .unwrap_or(true);
                if cur_hash == expected_hash && mode_matches {
                    outcome.unchanged.push(rel.to_string());
                    if !is_tracked {
                        outcome.preserved_pre_existing.push(rel.to_string());
                    }
                    if had_pre_user_hunks {
                        outcome.user_hunks_preserved.push(rel.to_string());
                    }
                    return Ok(true);
                }
                cur_hash_opt = Some(cur_hash);
            }
        }
    }

    // Pre-rollback user-hunk safety check #1: if expected post-attempt worker
    // hash was supplied and the file on disk differs from both the snapshot
    // and the worker's output, a user authored post-attempt uncommitted hunks.
    if let (Some(worker_hash), Some(cur_hash)) = (
        opts.expected_worker_hashes.get(rel),
        cur_hash_opt.as_deref(),
    ) {
        if cur_hash != expected_hash && cur_hash != worker_hash.as_str() {
            let why =
                "post-attempt user-authored uncommitted hunks detected; left alone so user work is not destroyed";
            outcome
                .user_hunk_conflicts
                .push((rel.to_string(), why.to_string()));
            outcome.left_alone.push((rel.to_string(), why.to_string()));
            return Ok(false);
        }
    }

    // Pre-rollback user-hunk safety check #2: in strict protect_user_hunks mode,
    // never overwrite a tracked file that already held pre-existing user-authored
    // uncommitted hunks against HEAD before the attempt began.
    if opts.protect_user_hunks && had_pre_user_hunks {
        let why =
            "pre-existing user-authored uncommitted hunks vs HEAD detected; left alone under protect_user_hunks";
        outcome
            .user_hunk_conflicts
            .push((rel.to_string(), why.to_string()));
        outcome.left_alone.push((rel.to_string(), why.to_string()));
        return Ok(false);
    }

    let Some(copy_name) = entry.copy.as_deref().filter(|n| is_safe_copy_name(n)) else {
        let why = if had_pre_user_hunks {
            "saved copy missing for file with pre-existing user hunks; left alone without falling back to HEAD"
        } else {
            "saved copy is missing from snapshot metadata; left alone"
        };
        if had_pre_user_hunks {
            outcome
                .user_hunk_conflicts
                .push((rel.to_string(), why.to_string()));
        }
        outcome.left_alone.push((rel.to_string(), why.to_string()));
        return Ok(false);
    };
    let Ok(saved_bytes) = fs::read(snapshots_dir.join(copy_name)) else {
        let why = "saved copy is missing; left alone without falling back to HEAD";
        if had_pre_user_hunks {
            outcome
                .user_hunk_conflicts
                .push((rel.to_string(), why.to_string()));
        }
        outcome.left_alone.push((rel.to_string(), why.to_string()));
        return Ok(false);
    };
    if sha256_hex(&saved_bytes) != expected_hash {
        let why = "saved copy was altered (checksum mismatch); left alone";
        if had_pre_user_hunks {
            outcome
                .user_hunk_conflicts
                .push((rel.to_string(), why.to_string()));
        }
        outcome.left_alone.push((rel.to_string(), why.to_string()));
        return Ok(false);
    }
    if !dry_run {
        if fs::symlink_metadata(abs)
            .map(|m| is_symlink_or_reparse(&m))
            .unwrap_or(false)
        {
            fs::remove_file(abs).map_err(|e| {
                Failure::new(
                    "rollback_write",
                    format!("could not replace symlink {rel}: {e}"),
                    "Check file permissions",
                )
            })?;
        }
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                Failure::new(
                    "rollback_write",
                    format!("could not create parent directory for {rel}: {e}"),
                    "Check directory permissions",
                )
            })?;
        }
        write_file_retry(abs, &saved_bytes).map_err(|e| {
            Failure::new(
                "rollback_write",
                format!("could not write saved bytes to {rel}: {e}"),
                "Check file permissions",
            )
        })?;
        if let Some(mode) = entry.mode {
            apply_file_mode(abs, mode);
        }
    }
    outcome.restored.push(rel.to_string());
    if is_tracked {
        outcome.restored_tracked.push(rel.to_string());
    }
    if had_pre_user_hunks {
        outcome.user_hunks_preserved.push(rel.to_string());
    }
    Ok(true)
}

fn rollback_absent_entry(
    abs: &Path,
    rel: &str,
    dry_run: bool,
    opts: &RollbackOptions,
    outcome: &mut RollbackOutcome,
) -> Result<(), Failure> {
    let meta = match fs::symlink_metadata(abs) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(Failure::new(
                "rollback_remove",
                format!("could not inspect {rel}: {err}"),
                "Check file permissions",
            ));
        }
    };
    if meta.is_dir() {
        outcome.left_alone.push((
            rel.to_string(),
            "path is a directory, not a file; left alone".into(),
        ));
        return Ok(());
    }
    if let Some(worker_hash) = opts.expected_worker_hashes.get(rel) {
        if let Ok(cur_bytes) = fs::read(abs) {
            if sha256_hex(&cur_bytes) != worker_hash.as_str() {
                let why =
                    "created file modified by user after attempt; left alone so user work is not deleted";
                outcome
                    .user_hunk_conflicts
                    .push((rel.to_string(), why.to_string()));
                outcome.left_alone.push((rel.to_string(), why.to_string()));
                return Ok(());
            }
        }
    }
    if !dry_run {
        fs::remove_file(abs).map_err(|e| {
            Failure::new(
                "rollback_remove",
                format!("could not remove created file {rel}: {e}"),
                "Check file permissions",
            )
        })?;
    }
    outcome.removed_created.push(rel.to_string());
    Ok(())
}
