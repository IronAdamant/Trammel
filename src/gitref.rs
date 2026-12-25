//! A clean checkout of one commit for `verify_step` with `ref`, made the way
//! `git checkout` would make it (line endings and other `.gitattributes`
//! filters applied, with this repository's config) without touching the
//! project's index, HEAD or worktree list: the commit is read into a
//! temporary index file and `git checkout-index` writes its files under a
//! staging directory.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Check that `path` is a regular executable file and not a symlink or Windows reparse point.
fn is_regular_non_reparse(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) == 0
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        !meta.file_type().is_symlink() && (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(any(windows, unix)))]
    {
        !meta.file_type().is_symlink()
    }
}

fn is_untrusted_path_dir(entry: &Path, target_dir: &Path) -> bool {
    if !entry.is_absolute() {
        return true;
    }
    let canon = std::fs::canonicalize(entry).unwrap_or_else(|_| entry.to_path_buf());
    let temp = std::env::temp_dir();
    let temp_c = std::fs::canonicalize(&temp).unwrap_or(temp);
    if canon.starts_with(&temp_c) {
        return true;
    }
    if let Ok(cwd) = std::env::current_dir() {
        let cwd_c = std::fs::canonicalize(&cwd).unwrap_or(cwd);
        if canon.starts_with(&cwd_c) {
            return true;
        }
    }
    let tgt_c = std::fs::canonicalize(target_dir).unwrap_or_else(|_| target_dir.to_path_buf());
    canon.starts_with(&tgt_c)
}

/// Resolve the trusted OS `git` executable strictly from fixed system locations
/// first (never executing `.cmd`/`.bat` shims from `PATH`).
pub(crate) fn trusted_git_bin(target_dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let drive = std::env::var_os("SystemRoot")
            .and_then(|v| {
                let s = v.to_string_lossy();
                let b = s.as_bytes();
                (b.len() >= 3
                    && b[0].is_ascii_alphabetic()
                    && b[1] == b':'
                    && matches!(b[2], b'\\' | b'/'))
                .then(|| s[..2].to_string())
            })
            .unwrap_or_else(|| "C:".to_string());
        let fixed = [
            format!(r"{drive}\Program Files\Git\cmd\git.exe"),
            format!(r"{drive}\Program Files\Git\mingw64\bin\git.exe"),
            format!(r"{drive}\Program Files\Git\bin\git.exe"),
            format!(r"{drive}\Program Files (x86)\Git\cmd\git.exe"),
            format!(r"{drive}\Program Files (x86)\Git\bin\git.exe"),
        ];
        if let Some(found) = fixed
            .into_iter()
            .map(PathBuf::from)
            .find(|p| is_regular_non_reparse(p))
        {
            return found;
        }
        if let Some(path_os) = std::env::var_os("PATH") {
            for entry in std::env::split_paths(&path_os) {
                if is_untrusted_path_dir(&entry, target_dir) {
                    continue;
                }
                let cand = entry.join("git.exe");
                if is_regular_non_reparse(&cand) {
                    return cand;
                }
            }
        }
        PathBuf::from(format!(r"{drive}\Program Files\Git\cmd\git.exe"))
    }
    #[cfg(not(windows))]
    {
        const FIXED: &[&str] = &[
            "/usr/bin/git",
            "/bin/git",
            "/usr/local/bin/git",
            "/opt/homebrew/bin/git",
            "/run/current-system/sw/bin/git",
        ];
        if let Some(found) = FIXED
            .iter()
            .map(PathBuf::from)
            .find(|p| is_regular_non_reparse(p))
        {
            return found;
        }
        if let Some(path_os) = std::env::var_os("PATH") {
            for entry in std::env::split_paths(&path_os) {
                if is_untrusted_path_dir(&entry, target_dir) {
                    continue;
                }
                let cand = entry.join("git");
                if is_regular_non_reparse(&cand) {
                    return cand;
                }
            }
        }
        PathBuf::from("/usr/bin/git")
    }
}

const fn null_device() -> &'static str {
    #[cfg(windows)]
    {
        "NUL"
    }
    #[cfg(not(windows))]
    {
        "/dev/null"
    }
}

/// Build a `git` command targeting `dir` using the trusted OS `git` binary
/// that never takes optional locks, prompts on stdin/terminal, runs fsmonitor
/// hooks, or inherits any caller `GIT_*` environment variable.
pub(crate) fn git_cmd(dir: &Path) -> Command {
    let git_bin = trusted_git_bin(dir);
    let mut cmd = Command::new(&git_bin);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    cmd.arg("--no-optional-locks")
        .args(["-c", "core.fsmonitor=false"]);
    #[cfg(windows)]
    if let Some(val) = crate::git_meta::resolve_windows_autocrlf(&git_bin, dir) {
        cmd.args(["-c", &format!("core.autocrlf={val}")]);
    }
    cmd.arg("-C")
        .arg(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null_device())
        .stdin(Stdio::null());
    cmd
}

fn git(dir: &Path) -> Command {
    git_cmd(dir)
}

/// Snapshot of a repository's worktree/HEAD posture for uncommitted-diff
/// preflight checks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeState {
    pub in_git: bool,
    pub detached_head: bool,
    pub linked_worktree: bool,
    pub dirty: bool,
}

/// Inspect whether `root` is inside a git worktree, on a detached HEAD,
/// inside a linked worktree (`git worktree add`), and/or has uncommitted changes.
pub fn worktree_state(root: &Path) -> WorktreeState {
    let inside = git(root)
        .args(["rev-parse", "--is-inside-work-tree"])
        .stderr(Stdio::null())
        .output()
        .map(|o| o.status.success() && text(&o) == "true")
        .unwrap_or(false);
    if !inside {
        return WorktreeState::default();
    }
    let has_head = git(root)
        .args(["rev-parse", "--verify", "--quiet", "HEAD"])
        .stderr(Stdio::null())
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let on_branch = git(root)
        .args(["symbolic-ref", "--quiet", "HEAD"])
        .stderr(Stdio::null())
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let detached_head = has_head && !on_branch;
    let git_dir = git(root)
        .args(["rev-parse", "--git-dir"])
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| text(&o));
    let common_dir = git(root)
        .args(["rev-parse", "--git-common-dir"])
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| text(&o));
    let linked_worktree = match (git_dir, common_dir) {
        (Some(gd), Some(cd)) => {
            let resolve_rel = |p: String| {
                let pb = PathBuf::from(&p);
                let abs = if pb.is_absolute() { pb } else { root.join(pb) };
                std::fs::canonicalize(&abs).unwrap_or(abs)
            };
            resolve_rel(gd) != resolve_rel(cd)
        }
        _ => false,
    };
    let dirty = git(root)
        .args(["status", "--porcelain=v1", "--", ".", ":(exclude).trammel"])
        .stderr(Stdio::null())
        .output()
        .map(|o| o.status.success() && !o.stdout.is_empty())
        .unwrap_or(false);
    WorktreeState {
        in_git: true,
        detached_head,
        linked_worktree,
        dirty,
    }
}

/// Resolve the longest existing ancestor of `path` via `canonicalize`, then
/// re-attach any trailing non-existent components.
fn soft_canonicalize(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return c;
    }
    let mut head = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while let (Some(parent), Some(name)) = (head.parent(), head.file_name()) {
        tail.push(name.to_os_string());
        head = parent.to_path_buf();
        if let Ok(mut found) = std::fs::canonicalize(&head) {
            for part in tail.iter().rev() {
                found.push(part);
            }
            return found;
        }
    }
    path.to_path_buf()
}

/// When a store directory sits inside a git worktree (e.g. `<root>/.trammel`),
/// add it to the repository's local `info/exclude` (shared across linked
/// worktrees) so auto-creating the store leaves `git status` clean.
pub fn ensure_store_excluded(root: &Path, store_path: &Path) {
    let rel_buf = match store_path.strip_prefix(root) {
        Ok(r) => r.to_path_buf(),
        Err(_) => {
            let real_root = soft_canonicalize(root);
            let real_store = soft_canonicalize(store_path);
            let Ok(r) = real_store.strip_prefix(&real_root) else {
                return;
            };
            r.to_path_buf()
        }
    };
    let rel = crate::walk::to_slash(&rel_buf)
        .trim_matches('/')
        .to_string();
    if rel.is_empty() {
        return;
    }
    let Ok(out) = git(root)
        .args(["rev-parse", "--git-path", "info/exclude"])
        .stderr(Stdio::null())
        .output()
    else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let raw = text(&out);
    if raw.is_empty() {
        return;
    }
    let pb = PathBuf::from(&raw);
    let exclude = if pb.is_absolute() { pb } else { root.join(pb) };
    let entry = format!("{rel}/");
    let existing = std::fs::read_to_string(&exclude).unwrap_or_default();
    if existing.lines().any(|l| {
        let t = l.trim().trim_start_matches('/');
        t == rel || t == entry
    }) {
        return;
    }
    if let Some(parent) = exclude.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(&entry);
    updated.push('\n');
    let _ = std::fs::write(&exclude, updated);
}

fn text(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The full commit id `reference` names in the repository holding `root`.
pub fn resolve(root: &Path, reference: &str) -> Result<String, String> {
    if reference.trim().is_empty() || reference.starts_with('-') {
        return Err(format!("ref {reference:?} is not a commit name"));
    }
    let out = git(root)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{reference}^{{commit}}"),
        ])
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    if !out.status.success() {
        let inside = git(root)
            .args(["rev-parse", "--is-inside-work-tree"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !inside {
            return Err(format!(
                "{} is not in a git work tree, so ref {reference:?} cannot be checked out",
                root.display()
            ));
        }
        return Err(format!(
            "ref {reference:?} names no commit in this repository"
        ));
    }
    Ok(text(&out))
}

/// Write the files of `commit` that lie under `root` into `staging`. Returns
/// the directory that corresponds to `root` inside `staging` and the files,
/// relative to it with `/`.
pub fn checkout(
    root: &Path,
    commit: &str,
    staging: &Path,
) -> Result<(PathBuf, Vec<String>), String> {
    let top = git(root)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|e| e.to_string())?;
    if !top.status.success() {
        return Err(format!("{} is not in a git work tree", root.display()));
    }
    let top = PathBuf::from(text(&top));
    let prefix = git(root)
        .args(["rev-parse", "--show-prefix"])
        .output()
        .map(|o| text(&o))
        .unwrap_or_default();
    let _ = std::fs::remove_dir_all(staging);
    std::fs::create_dir_all(staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    let index = staging.with_extension("index");
    let _ = std::fs::remove_file(&index);
    let result = (|| {
        let read = git(&top)
            .env("GIT_INDEX_FILE", &index)
            .args(["read-tree", commit])
            .output()
            .map_err(|e| e.to_string())?;
        if !read.status.success() {
            return Err(format!(
                "git read-tree {commit}: {}",
                String::from_utf8_lossy(&read.stderr).trim()
            ));
        }
        let mut list = git(&top);
        list.env("GIT_INDEX_FILE", &index)
            .args(["ls-files", "-z", "--"]);
        if !prefix.is_empty() {
            list.arg(&prefix);
        }
        let listed = list.output().map_err(|e| e.to_string())?;
        if !listed.status.success() {
            return Err(format!(
                "git ls-files: {}",
                String::from_utf8_lossy(&listed.stderr).trim()
            ));
        }
        let paths: Vec<String> = String::from_utf8_lossy(&listed.stdout)
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(String::from)
            .collect();
        let dest = format!(
            "{}/",
            staging
                .display()
                .to_string()
                .replace('\\', "/")
                .trim_end_matches('/')
        );
        let mut child = git(&top)
            .env("GIT_INDEX_FILE", &index)
            .args(["checkout-index", "-f", "-z", "--stdin"])
            .arg(format!("--prefix={dest}"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        if let Some(mut input) = child.stdin.take() {
            for path in &paths {
                input
                    .write_all(path.as_bytes())
                    .and_then(|_| input.write_all(b"\0"))
                    .map_err(|e| e.to_string())?;
            }
        }
        let done = child.wait_with_output().map_err(|e| e.to_string())?;
        if !done.status.success() {
            return Err(format!(
                "git checkout-index: {}",
                String::from_utf8_lossy(&done.stderr).trim()
            ));
        }
        let files = paths
            .iter()
            .filter_map(|p| p.strip_prefix(prefix.as_str()).map(String::from))
            .collect();
        Ok(files)
    })();
    let _ = std::fs::remove_file(&index);
    let files = result?;
    let origin = if prefix.is_empty() {
        staging.to_path_buf()
    } else {
        staging.join(prefix.trim_end_matches('/'))
    };
    Ok((origin, files))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn a_checkout_applies_gitattributes_and_leaves_the_repository_alone() {
        let dir = std::env::temp_dir().join(format!("trammel-gitref-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        run(&dir, &["init", "-q"]);
        std::fs::write(dir.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
        std::fs::write(dir.join("sub/guard.txt"), "a\nb\n").unwrap();
        std::fs::write(dir.join("top.rs"), "fn main() {}\n").unwrap();
        run(&dir, &["add", "."]);
        run(&dir, &["commit", "-q", "-m", "one"]);
        std::fs::write(dir.join("untracked.rs"), "x").unwrap();
        let index_before = std::fs::read(dir.join(".git/index")).unwrap();
        let commit = resolve(&dir, "HEAD").unwrap();
        assert_eq!(commit.len(), 40);
        assert!(resolve(&dir, "no-such-branch")
            .unwrap_err()
            .contains("names no commit"));
        assert!(resolve(&dir, "--all").is_err(), "an option is not a ref");
        let staging = dir.with_extension("stage");
        let (origin, files) = checkout(&dir, &commit, &staging).unwrap();
        assert_eq!(files, vec![".gitattributes", "sub/guard.txt", "top.rs"]);
        assert_eq!(
            std::fs::read(origin.join("sub/guard.txt")).unwrap(),
            b"a\r\nb\r\n",
            "eol=crlf applied as a checkout would"
        );
        assert_eq!(
            std::fs::read(dir.join("sub/guard.txt")).unwrap(),
            b"a\nb\n",
            "the working tree is untouched"
        );
        assert_eq!(
            std::fs::read(dir.join(".git/index")).unwrap(),
            index_before,
            "the project's index is untouched"
        );
        // From a subdirectory only its files come back, relative to it.
        let (origin, files) = checkout(&dir.join("sub"), &commit, &staging).unwrap();
        assert_eq!(files, vec!["guard.txt"]);
        assert!(origin.join("guard.txt").is_file());
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
