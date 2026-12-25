//! Pure-Rust git metadata helpers:
//! - Repository identity binding (`git-root:` / `git-unborn:` / `dir:`) matching
//!   `Sigillum/src/spec_lock_repo.rs` byte-for-byte.
//! - Windows `core.autocrlf` lookup respecting local `.git/config` (and linked
//!   worktree `commondir` / `config.worktree`) before falling back to trusted
//!   `<GitInstallDir>/etc/gitconfig` (`C2-E2E-1`).

use crate::snapshot::is_symlink_or_reparse;
use crate::velum::{crypto, root as velum_root};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const MAX_GITCONFIG_BYTES: u64 = 256 * 1024;
const MAX_GITFILE_BYTES: u64 = 4096;

fn canonical_dir_digest(root: &Path) -> String {
    let canon = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut norm = velum_root::normalize_separators(&canon);
    if cfg!(windows) {
        norm.make_ascii_lowercase();
    }
    crypto::sha256_hex(norm.as_bytes())
}

/// Compute `git-root:<sorted-root-commit-oids>` or `git-unborn:<sha256>` when `project_root`
/// is inside a git repository, matching `Sigillum/src/spec_lock_repo.rs` byte-for-byte.
pub fn detect_git_repo_id(project_root: &Path) -> Option<String> {
    let git_root = if velum_root::has_git_marker(project_root) {
        project_root.to_path_buf()
    } else {
        velum_root::discover_git_root(project_root, true).ok()?
    };
    let out = crate::gitref::git_cmd(&git_root)
        .args(["rev-list", "--max-parents=0", "HEAD"])
        .stderr(Stdio::null())
        .output()
        .ok();
    if let Some(o) = out.filter(|o| o.status.success()) {
        if let Ok(text) = std::str::from_utf8(&o.stdout) {
            let mut oids: Vec<&str> = text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            if !oids.is_empty() {
                oids.sort();
                oids.dedup();
                return Some(format!("git-root:{}", oids.join(",")));
            }
        }
    }
    Some(format!("git-unborn:{}", canonical_dir_digest(&git_root)))
}

/// Stable repository identity matching `Sigillum/src/spec_lock_repo.rs::repo_identity`.
pub fn repo_identity(project_root: &Path) -> String {
    detect_git_repo_id(project_root)
        .unwrap_or_else(|| format!("dir:{}", canonical_dir_digest(project_root)))
}

fn read_non_symlink_capped(path: &Path, max_bytes: u64) -> Option<String> {
    let m = fs::symlink_metadata(path).ok()?;
    if !m.is_file() || is_symlink_or_reparse(&m) || m.len() > max_bytes {
        return None;
    }
    let mut buf = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(max_bytes + 1)
        .read_to_end(&mut buf)
        .ok()?;
    (buf.len() as u64 <= max_bytes)
        .then(|| String::from_utf8(buf).ok())
        .flatten()
}

fn strip_gitconfig_comment(raw: &str) -> &str {
    let (mut in_q, mut esc) = (false, false);
    for (i, &b) in raw.as_bytes().iter().enumerate() {
        if esc {
            esc = false;
        } else if in_q && b == b'\\' {
            esc = true;
        } else if b == b'"' {
            in_q = !in_q;
        } else if !in_q && matches!(b, b'#' | b';') {
            return &raw[..i];
        }
    }
    raw
}

fn unquote_gitconfig_val(raw: &str) -> String {
    let (mut out, mut q, mut esc) = (String::with_capacity(raw.len()), false, false);
    for ch in raw.trim().chars() {
        if esc {
            out.push(match ch {
                'n' => '\n',
                't' => '\t',
                'b' => '\x08',
                other => other,
            });
            esc = false;
        } else if ch == '\\' && q {
            esc = true;
        } else if ch == '"' {
            q = !q;
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn parse_git_section_val(text: &str, section: &str, key: &str) -> Option<String> {
    let body = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let (mut in_sec, mut val) = (false, None);
    for raw in body.lines() {
        let mut line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            if let Some((hdr, after)) = rest.split_once(']') {
                in_sec = hdr.trim().eq_ignore_ascii_case(section);
                line = after.trim();
            } else {
                in_sec = false;
                continue;
            }
        }
        if !in_sec {
            continue;
        }
        let clean = strip_gitconfig_comment(line).trim();
        if clean.is_empty() {
            continue;
        }
        if let Some((k, v_raw)) = clean.split_once('=') {
            if k.trim().eq_ignore_ascii_case(key) {
                val = Some(unquote_gitconfig_val(v_raw).to_ascii_lowercase());
            }
        } else if clean.eq_ignore_ascii_case(key) {
            val = Some("true".to_string());
        }
    }
    val
}

fn parse_worktree_config_ext(text: &str) -> Option<bool> {
    match parse_git_section_val(text, "extensions", "worktreeconfig")?.as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" | "" => Some(false),
        _ => None,
    }
}

/// Pure-Rust parser extracting safe `core.autocrlf` (`"true"` | `"false"` | `"input"`),
/// stripping UTF-8 BOM and supporting bare boolean `autocrlf` keys under `[core]`.
pub fn parse_git_config_autocrlf(text: &str) -> Option<&'static str> {
    match parse_git_section_val(text, "core", "autocrlf")?.as_str() {
        "true" | "yes" | "on" | "1" => Some("true"),
        "false" | "no" | "off" | "0" => Some("false"),
        "input" => Some("input"),
        _ => None,
    }
}

fn non_symlink_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !is_symlink_or_reparse(&m))
}

fn resolve_local_git_dirs(start: &Path) -> Option<(PathBuf, PathBuf)> {
    for anc in start.ancestors() {
        let dot_git = anc.join(".git");
        let Ok(m) = fs::symlink_metadata(&dot_git) else {
            continue;
        };
        if is_symlink_or_reparse(&m) {
            return None;
        }
        let git_dir = if m.is_dir() {
            dot_git
        } else if m.is_file() {
            let abs = velum_root::read_gitdir_file(&dot_git)?;
            non_symlink_dir(&abs).then_some(abs)?
        } else {
            continue;
        };
        let common_dir = read_non_symlink_capped(&git_dir.join("commondir"), MAX_GITFILE_BYTES)
            .and_then(|t| {
                let b = t.strip_prefix('\u{FEFF}').unwrap_or(&t);
                let p = Path::new(b.lines().map(str::trim).find(|l| !l.is_empty())?);
                let abs = if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    git_dir.join(p)
                };
                non_symlink_dir(&abs).then_some(abs)
            })
            .unwrap_or_else(|| git_dir.clone());
        return Some((git_dir, common_dir));
    }
    None
}

/// Pure-Rust Windows `core.autocrlf` lookup when `GIT_CONFIG_NOSYSTEM=1` is set:
/// respects repo-local `.git/config` (including main/linked worktree `config.worktree`
/// when `extensions.worktreeConfig = true`) first, falling back to trusted
/// `<GitInstallDir>/etc/gitconfig`.
pub fn resolve_windows_autocrlf(git_bin: &Path, dir: &Path) -> Option<&'static str> {
    if let Some((git_dir, common_dir)) = resolve_local_git_dirs(dir) {
        let common_cfg = read_non_symlink_capped(&common_dir.join("config"), MAX_GITCONFIG_BYTES);
        if common_cfg
            .as_deref()
            .and_then(|t| parse_git_section_val(t, "core", "autocrlf"))
            .is_some()
        {
            return None;
        }
        let check_wt = match common_cfg.as_deref().and_then(parse_worktree_config_ext) {
            Some(enabled) => enabled,
            None => git_dir != common_dir,
        };
        if check_wt
            && read_non_symlink_capped(&git_dir.join("config.worktree"), MAX_GITCONFIG_BYTES)
                .and_then(|t| parse_git_section_val(&t, "core", "autocrlf"))
                .is_some()
        {
            return None;
        }
    }
    let bin_dir = git_bin.parent()?;
    for anc in [bin_dir.parent(), bin_dir.parent().and_then(Path::parent)]
        .into_iter()
        .flatten()
        .filter(|a| a.parent().is_some())
    {
        let etc_dir = anc.join("etc");
        if non_symlink_dir(&etc_dir) {
            if let Some(val) =
                read_non_symlink_capped(&etc_dir.join("gitconfig"), MAX_GITCONFIG_BYTES)
                    .and_then(|t| parse_git_config_autocrlf(&t))
            {
                return Some(val);
            }
        }
    }
    None
}
