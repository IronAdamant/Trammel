//! Trusted OS binary resolution (`sigillum`, `ssh-keygen`), OS account/system
//! directory lookup, and detached Spec-Lock `.sig` verification.

use crate::canon;
use crate::snapshot::is_symlink_or_reparse;
use crate::velum::{root as velum_root, stamp};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const MAX_SIG_BYTES: u64 = 64 * 1024;
const MAX_SIGNERS_BYTES: u64 = 1024 * 1024;
const MAX_CAPTURE_BYTES: u64 = 64 * 1024;
const VERIFY_TIMEOUT: Duration = Duration::from_secs(10);
pub const SPEC_LOCK_NAMESPACE: &str = "sigillum-spec-lock";

fn check_abs_no_symlinks(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let mut cur = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => cur.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => return false,
            Component::Normal(seg) => {
                cur.push(seg);
                #[cfg(target_os = "macos")]
                if matches!(cur.to_str(), Some("/var" | "/tmp" | "/etc")) {
                    continue;
                }
                match fs::symlink_metadata(&cur) {
                    Ok(m) if is_symlink_or_reparse(&m) => return false,
                    Ok(_) => {}
                    Err(_) => return false,
                }
            }
        }
    }
    true
}

/// Validate a trusted absolute binary path: regular file, non-symlink ancestors & leaf,
/// executable and non-group/world-writable on Unix (and root-owned when `require_root_unix`).
pub fn is_trusted_binary(path: &Path, require_root_unix: bool) -> bool {
    if !check_abs_no_symlinks(path) {
        return false;
    }
    let Ok(m) = fs::symlink_metadata(path) else {
        return false;
    };
    if !m.is_file() || is_symlink_or_reparse(&m) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (m.mode() & 0o111) == 0 || (m.mode() & 0o022) != 0 {
            return false;
        }
        if require_root_unix && m.uid() != 0 {
            return false;
        }
    }
    #[cfg(not(unix))]
    let _ = require_root_unix;
    true
}

#[cfg(windows)]
pub(crate) fn windows_system_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buf: *mut u16, size: u32) -> u32;
    }
    // SAFETY: NULL/0 queries required UTF-16 buffer length including NUL.
    let need = unsafe { GetSystemDirectoryW(std::ptr::null_mut(), 0) };
    if need == 0 {
        return None;
    }
    let mut buf = vec![0u16; need as usize];
    // SAFETY: `buf` has capacity `need` matching `size`.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), need) };
    (n > 0 && n < need).then(|| PathBuf::from(OsString::from_wide(&buf[..n as usize])))
}

#[cfg(windows)]
fn windows_program_data(sys_dir: &Path) -> PathBuf {
    let mut root = PathBuf::new();
    for c in sys_dir.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => root.push(c.as_os_str()),
            _ => break,
        }
    }
    root.join("ProgramData")
}

#[cfg(windows)]
pub(crate) fn os_home_dir() -> Option<PathBuf> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStringExt;
    const TOKEN_QUERY: u32 = 0x0008;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(h: *mut c_void) -> i32;
    }
    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(proc: *mut c_void, access: u32, tok: *mut *mut c_void) -> i32;
    }
    #[link(name = "userenv")]
    extern "system" {
        fn GetUserProfileDirectoryW(tok: *mut c_void, buf: *mut u16, size: *mut u32) -> i32;
    }
    let mut tok: *mut c_void = std::ptr::null_mut();
    // SAFETY: `GetCurrentProcess` pseudo-handle and stack `tok` pointer are valid.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) } == 0 || tok.is_null()
    {
        return None;
    }
    let mut size = 0u32;
    // SAFETY: NULL query determines required UTF-16 length; handle closed below.
    unsafe { GetUserProfileDirectoryW(tok, std::ptr::null_mut(), &mut size) };
    let res = if size > 0 {
        let mut buf = vec![0u16; size as usize];
        // SAFETY: `buf` holds `size` UTF-16 units for open token handle `tok`.
        let ok = unsafe { GetUserProfileDirectoryW(tok, buf.as_mut_ptr(), &mut size) } != 0;
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        (ok && end > 0).then(|| {
            velum_root::strip_verbatim_prefix(&PathBuf::from(OsString::from_wide(&buf[..end])))
        })
    } else {
        None
    };
    // SAFETY: `tok` was returned by `OpenProcessToken` and is closed once here.
    unsafe { CloseHandle(tok) };
    res
}

#[cfg(not(windows))]
pub(crate) fn os_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// Resolve `sigillum` strictly from sibling `current_exe().parent()` or canonical
/// `~/.cargo/bin` (strictly `.exe` on Windows, rejecting symlinks/reparse points —
/// NEVER consulting untrusted caller `PATH`).
pub fn trusted_sigillum_bin() -> Option<PathBuf> {
    let bin_name = if cfg!(windows) {
        "sigillum.exe"
    } else {
        "sigillum"
    };
    if let Ok(exe) = std::env::current_exe() {
        let clean = velum_root::strip_verbatim_prefix(&exe);
        if let Some(dir) = clean.parent() {
            let cand = dir.join(bin_name);
            if is_trusted_binary(&cand, false) {
                return Some(cand);
            }
        }
    }
    let home = os_home_dir()?;
    let cargo_bin = home.join(".cargo").join("bin");
    if !check_abs_no_symlinks(&cargo_bin) {
        return None;
    }
    let canon_bin = velum_root::strip_verbatim_prefix(&fs::canonicalize(&cargo_bin).ok()?);
    let cand = canon_bin.join(bin_name);
    is_trusted_binary(&cand, false).then_some(cand)
}

/// Resolve `ssh-keygen` strictly from trusted OS locations (`GetSystemDirectoryW` ->
/// `<System32>\OpenSSH\ssh-keygen.exe` on Windows; root-owned non-symlink
/// `/usr/bin/ssh-keygen` or `/bin/ssh-keygen` on Unix — NEVER caller `PATH`).
pub fn trusted_ssh_keygen_bin() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let sys_dir = windows_system_dir()?;
        let cand = sys_dir.join("OpenSSH").join("ssh-keygen.exe");
        is_trusted_binary(&cand, true).then_some(cand)
    }
    #[cfg(unix)]
    {
        ["/usr/bin/ssh-keygen", "/bin/ssh-keygen"]
            .into_iter()
            .map(PathBuf::from)
            .find(|p| is_trusted_binary(p, true))
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

fn check_regular_capped(path: &Path, label: &str, max_bytes: u64) -> Result<(), String> {
    if velum_root::is_windows_device_path(&path.to_string_lossy()) {
        return Err(format!("refusing Windows device path {label}"));
    }
    if path.is_absolute() && !check_abs_no_symlinks(path) {
        return Err(format!("{label} traverses a symlink/reparse point"));
    }
    let m = fs::symlink_metadata(path).map_err(|e| format!("cannot read {label}: {e}"))?;
    if is_symlink_or_reparse(&m) {
        return Err(format!("{label} is a symbolic link; refusing to follow it"));
    }
    if !m.is_file() {
        return Err(format!("{label} is not a regular file"));
    }
    if m.len() > max_bytes {
        return Err(format!(
            "{label} exceeds maximum size ({} > {max_bytes})",
            m.len()
        ));
    }
    Ok(())
}

pub(crate) fn resolve_sigillum_allowed_signers(
    signers_override: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(p) = signers_override {
        check_regular_capped(p, "allowed_signers", MAX_SIGNERS_BYTES)?;
        return Ok(velum_root::strip_verbatim_prefix(p));
    }
    let home = os_home_dir()
        .ok_or_else(|| "cannot locate OS account home directory for allowed_signers".to_string())?;
    let mut cur = home;
    for (idx, part) in [".config", "sigillum", "allowed_signers"]
        .iter()
        .enumerate()
    {
        cur.push(part);
        let is_last = idx == 2;
        let m = fs::symlink_metadata(&cur)
            .map_err(|e| format!("allowed_signers unavailable at {}: {e}", cur.display()))?;
        if is_symlink_or_reparse(&m) {
            return Err(format!(
                "{} is a symbolic link; refusing to follow it",
                cur.display()
            ));
        }
        if (!is_last && !m.is_dir()) || (is_last && !m.is_file()) {
            return Err(format!("{} has unexpected file type", cur.display()));
        }
        if is_last && m.len() > MAX_SIGNERS_BYTES {
            return Err(format!(
                "allowed_signers exceeds maximum size ({MAX_SIGNERS_BYTES})"
            ));
        }
    }
    Ok(velum_root::strip_verbatim_prefix(&cur))
}

fn run_trusted_clean(
    bin: &Path,
    args: &[OsString],
    stdin_bytes: Option<Vec<u8>>,
) -> Result<Output, String> {
    let mut cmd = Command::new(bin);
    cmd.env_clear();
    #[cfg(windows)]
    if let Some(sys_dir) = windows_system_dir() {
        if let Some(win_root) = sys_dir.parent() {
            cmd.env("SystemRoot", win_root);
        }
        cmd.env("ProgramData", windows_program_data(&sys_dir));
    }
    let has_in = stdin_bytes.is_some();
    cmd.args(args)
        .stdin(if has_in {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to run {}: {e}", bin.display()))?;
    let spawn_rd = |pipe: Option<std::process::ChildStdout>| {
        thread::spawn(move || {
            let mut b = Vec::new();
            if let Some(p) = pipe {
                let _ = p.take(MAX_CAPTURE_BYTES).read_to_end(&mut b);
            }
            b
        })
    };
    let spawn_err = |pipe: Option<std::process::ChildStderr>| {
        thread::spawn(move || {
            let mut b = Vec::new();
            if let Some(p) = pipe {
                let _ = p.take(MAX_CAPTURE_BYTES).read_to_end(&mut b);
            }
            b
        })
    };
    let out_h = spawn_rd(child.stdout.take());
    let err_h = spawn_err(child.stderr.take());
    let in_h = stdin_bytes.map(|bytes| {
        let mut pipe = child.stdin.take().expect("piped stdin");
        thread::spawn(move || match pipe.write_all(&bytes) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            Err(e) => Err(e),
        })
    });
    let deadline = Instant::now() + VERIFY_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{} timed out after {}s",
                    bin.display(),
                    VERIFY_TIMEOUT.as_secs()
                ));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("wait failed for {}: {e}", bin.display()));
            }
        }
    };
    if let Some(h) = in_h {
        if let Ok(Err(e)) = h.join() {
            return Err(format!("stdin write failed for {}: {e}", bin.display()));
        }
    }
    Ok(Output {
        status,
        stdout: out_h.join().unwrap_or_default(),
        stderr: err_h.join().unwrap_or_default(),
    })
}

/// Verify detached `<manifest>.sig` over `sha256-c1` canonical manifest bytes using
/// strictly trusted `sigillum` (from `current_exe().parent()` / `~/.cargo/bin`) or
/// strictly trusted OS `ssh-keygen` — NEVER caller `PATH`.
pub(crate) fn verify_detached_spec_lock_sig(
    manifest_path: &Path,
    sig_path: &Path,
    manifest_bytes: &[u8],
    signers_override: Option<&Path>,
) -> Result<(), String> {
    verify_detached_spec_lock_sig_with_bins(
        manifest_path,
        sig_path,
        manifest_bytes,
        signers_override,
        trusted_sigillum_bin().as_deref(),
        trusted_ssh_keygen_bin().as_deref(),
    )
}

pub(crate) fn verify_detached_spec_lock_sig_with_bins(
    manifest_path: &Path,
    sig_path: &Path,
    manifest_bytes: &[u8],
    signers_override: Option<&Path>,
    sigillum_bin: Option<&Path>,
    ssh_keygen_bin: Option<&Path>,
) -> Result<(), String> {
    check_regular_capped(sig_path, "spec-lock.manifest.sig", MAX_SIG_BYTES)?;
    let signers = resolve_sigillum_allowed_signers(signers_override)?;
    let (mp, sp) = (
        velum_root::strip_verbatim_prefix(manifest_path),
        velum_root::strip_verbatim_prefix(sig_path),
    );
    if let Some(bin) = sigillum_bin {
        let args = vec![
            OsString::from("verify-sig"),
            OsString::from("--signers"),
            signers.into_os_string(),
            OsString::from("--sig"),
            sp.into_os_string(),
            OsString::from("--namespace"),
            OsString::from(SPEC_LOCK_NAMESPACE),
            OsString::from("--json"),
            mp.into_os_string(),
        ];
        let out = run_trusted_clean(bin, &args, None)?;
        let so = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let se = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if out.status.success() {
            if let Ok(doc) = crate::json::parse(&so) {
                if canon::get(&doc, "valid").and_then(canon::as_bool) == Some(true) {
                    return Ok(());
                }
            }
        }
        let msg = if !se.is_empty() {
            se
        } else if !so.is_empty() {
            so
        } else {
            "sigillum verify-sig rejected signature".into()
        };
        return Err(format!("spec-lock signature invalid: {msg}"));
    }
    if let Some(bin) = ssh_keygen_bin {
        let c1 = stamp::canonicalise(manifest_bytes, stamp::Scheme::C1)
            .map_err(|e| format!("spec-lock manifest c1 canonicalisation failed: {e}"))?;
        let fp_args = vec![
            OsString::from("-Y"),
            OsString::from("find-principals"),
            OsString::from("-f"),
            signers.as_os_str().to_os_string(),
            OsString::from("-s"),
            sp.as_os_str().to_os_string(),
        ];
        let fp = run_trusted_clean(bin, &fp_args, None)?;
        if !fp.status.success() {
            let err = String::from_utf8_lossy(&fp.stderr).trim().to_string();
            return Err(format!("spec-lock signature rejected by ssh-keygen: {err}"));
        }
        let principals: Vec<String> = String::from_utf8_lossy(&fp.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect();
        if principals.is_empty() {
            return Err(
                "spec-lock signature rejected: no matching principal in allowed_signers".into(),
            );
        }
        let mut last = String::new();
        for pr in principals {
            let v_args = vec![
                OsString::from("-Y"),
                OsString::from("verify"),
                OsString::from("-f"),
                signers.as_os_str().to_os_string(),
                OsString::from("-I"),
                OsString::from(&pr),
                OsString::from("-n"),
                OsString::from(SPEC_LOCK_NAMESPACE),
                OsString::from("-s"),
                sp.as_os_str().to_os_string(),
            ];
            let res = run_trusted_clean(bin, &v_args, Some(c1.clone()))?;
            if res.status.success() {
                return Ok(());
            }
            last = String::from_utf8_lossy(&res.stderr).trim().to_string();
        }
        return Err(format!("spec-lock signature invalid: {last}"));
    }
    Err(
        "cannot verify spec-lock signature: neither trusted sigillum nor trusted ssh-keygen found"
            .into(),
    )
}
