//! Project root: nearest ancestor with `.git` or `.trammel.json`.

use crate::contract::Failure;
use std::path::{Component, Path, PathBuf};

fn has_forbidden_store_component(path: &Path) -> bool {
    path.components().any(|comp| match comp {
        Component::Normal(seg) => {
            let s = seg.to_string_lossy();
            let base = s
                .split(':')
                .next()
                .unwrap_or(&s)
                .trim_end_matches(['.', ' ']);
            base.eq_ignore_ascii_case(".git")
                || base.eq_ignore_ascii_case(".sigillum")
                || crate::compact_io::is_reserved_dos_device_component(&s)
        }
        _ => false,
    })
}

/// Validate an operator-supplied `--store` / `TRAMMEL_DB_PATH` override so it
/// may live outside `project_root` while still refusing `.git`, `.sigillum`,
/// symlinks/NTFS reparse points on any existing ancestor, NTFS ADS, or
/// reserved Windows DOS device names.
pub fn validate_store_override(path: &Path) -> Result<(), Failure> {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains(['\0', '\r', '\n'])
        || crate::velum::root::has_ntfs_ads(path)
    {
        return Err(Failure::new(
            "path_outside_root",
            format!("store path {raw:?} is invalid or uses NTFS ADS"),
            "Use a plain directory path outside .git and .sigillum",
        ));
    }
    if has_forbidden_store_component(path) {
        return Err(Failure::new(
            "path_outside_root",
            format!("store path {raw:?} must not target .git, .sigillum, or DOS devices"),
            "Use a plain directory path outside .git and .sigillum",
        ));
    }
    let mut deepest_existing: Option<&Path> = None;
    for anc in path.ancestors() {
        if anc.as_os_str().is_empty() || anc.parent().is_none() {
            continue;
        }
        #[cfg(target_os = "macos")]
        if matches!(anc.to_str(), Some("/tmp" | "/var" | "/etc")) {
            continue;
        }
        if let Ok(meta) = std::fs::symlink_metadata(anc) {
            if crate::snapshot::is_symlink_or_reparse(&meta) {
                return Err(Failure::new(
                    "path_outside_root",
                    format!("store path {raw:?} traverses a symlink/reparse point"),
                    "Use a symlink-free directory path outside .git and .sigillum",
                ));
            }
            if deepest_existing.is_none() {
                deepest_existing = Some(anc);
            }
        }
    }
    if let Some(anc) = deepest_existing {
        let canon = std::fs::canonicalize(anc).map_err(|e| {
            Failure::new(
                "path_outside_root",
                format!("canonicalize store path {raw:?}: {e}"),
                "Use a symlink-free directory path outside .git and .sigillum",
            )
        })?;
        if has_forbidden_store_component(&canon) {
            return Err(Failure::new(
                "path_outside_root",
                format!("store path {raw:?} resolves inside .git, .sigillum, or DOS devices"),
                "Use a symlink-free directory path outside .git and .sigillum",
            ));
        }
    }
    Ok(())
}

pub fn find_root(start: &Path) -> PathBuf {
    let mut current = if start.is_file() {
        start.parent().unwrap_or(start).to_path_buf()
    } else {
        start.to_path_buf()
    };
    loop {
        if current.join(".git").exists() || current.join(".trammel.json").is_file() {
            return current;
        }
        if !current.pop() {
            break;
        }
    }
    if start.is_dir() {
        start.to_path_buf()
    } else {
        start.parent().unwrap_or(start).to_path_buf()
    }
}

/// Resolve and validate the project root via `velum::root`, refusing `$HOME`
/// and filesystem roots unless `allow_home_root` is true.
pub fn find_root_checked(start: &Path, allow_home_root: bool) -> Result<PathBuf, String> {
    let candidate = find_root(start);
    crate::velum::root::validate_root_path(&candidate, allow_home_root).map_err(|e| e.to_string())
}

pub fn store_dir(project: &Path, explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        if path.extension().and_then(|e| e.to_str()) == Some("db") {
            return path.parent().unwrap_or(path).join(".trammel");
        }
        return path.to_path_buf();
    }
    project.join(".trammel")
}

pub fn legacy_db(project: &Path, explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        if path.is_file() && looks_sqlite(path) {
            return Some(path.to_path_buf());
        }
    }
    let candidate = project.join("trammel.db");
    if candidate.is_file() && looks_sqlite(&candidate) {
        Some(candidate)
    } else {
        None
    }
}

fn looks_sqlite(path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    bytes.len() >= 16 && &bytes[..16] == b"SQLite format 3\0"
}
