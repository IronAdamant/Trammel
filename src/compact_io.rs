//! Shared Standalone Conventions for Trammel:
//! - Per-call `project_root` validation refusing `$HOME` and filesystem roots
//!   via `velum::root::validate_root_candidate` unless `allow_home_root: true`.
//! - Compact-by-default MCP payload shaping (`<= 3584` bytes, opt-in
//!   `verbose: true` / `full: true` / `full_output: true`) via `velum::compact`.

use crate::canon;
use crate::contract::Failure;
use crate::json::Value;
use crate::velum::compact::{self, CompactConfig};
use crate::velum::json::JsonValue;
use crate::velum::root;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Component, Path, PathBuf};

/// Default serialized JSON byte ceiling for compact MCP responses (<= 4 KB).
pub const DEFAULT_COMPACT_MAX_BYTES: usize = 3584;

/// Minimum allowed caller-specified `max_bytes` ceiling.
pub const MIN_COMPACT_MAX_BYTES: usize = 256;

/// Resolve and validate a project root candidate, refusing `$HOME` and
/// filesystem roots unless `allow_home_root` is explicitly true.
pub fn resolve_validated_root(
    raw_root: Option<&Path>,
    cwd: &Path,
    allow_home_root: bool,
) -> Result<PathBuf, Failure> {
    let candidate = match raw_root {
        Some(p) if p.is_absolute() => p.to_path_buf(),
        Some(p) => cwd.join(p),
        None => crate::root::find_root(cwd),
    };
    validate_root_path(&candidate, allow_home_root)
}

/// Validate a concrete project root candidate via `velum::root`.
pub fn validate_root_path(candidate: &Path, allow_home_root: bool) -> Result<PathBuf, Failure> {
    root::validate_root_path(candidate, allow_home_root).map_err(|err| {
        Failure::new(
            "refused_project_root",
            err.to_string(),
            "Pass a concrete repository directory as project_root (or allow_home_root: true / --allow-home-root if intentionally running at $HOME)",
        )
    })
}

/// Returns `true` if a path component targets a reserved Windows DOS device
/// (`CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `CLOCK$`, `COM1`-`COM9`,
/// `LPT1`-`LPT9`), including suffixed forms like `CON.txt`, `NUL.json`, or `COM1 `.
pub(crate) fn is_reserved_dos_device_component(seg: &str) -> bool {
    let base = seg
        .split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches([' ', '.']);
    let stem = base.split('.').next().unwrap_or("").trim_end_matches(' ');
    let b = stem.as_bytes();
    (matches!(b.len(), 3 | 6 | 7)
        && ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$"]
            .iter()
            .any(|d| stem.eq_ignore_ascii_case(d)))
        || (b.len() == 4
            && (b[..3].eq_ignore_ascii_case(b"COM") || b[..3].eq_ignore_ascii_case(b"LPT"))
            && matches!(b[3], b'1'..=b'9'))
}

/// Confine a caller-supplied relative or absolute path strictly inside `root`,
/// rejecting empty/control characters, `..` traversal, absolute paths outside
/// `root`, and any symlink/reparse component or canonical target escaping `root`.
pub fn confine_path_in_root(root: &Path, raw: &str) -> Result<PathBuf, Failure> {
    let err = |msg: String| {
        Failure::new(
            "path_outside_root",
            msg,
            "Use a symlink-free path confined strictly inside project_root",
        )
    };
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.contains('\r')
        || trimmed.contains('\n')
    {
        return Err(err(format!(
            "path {raw:?} must be a non-empty single-line path"
        )));
    }
    let p = Path::new(trimmed);
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(err(format!(
            "path {raw:?} contains '..' parent traversal outside project_root"
        )));
    }
    let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let rel: PathBuf = if p.is_absolute() {
        strip_root_prefix(root, &canon_root, p)
            .ok_or_else(|| err(format!("absolute path {raw:?} escapes project_root")))?
    } else {
        #[cfg(not(windows))]
        {
            let b = trimmed.as_bytes();
            if trimmed.starts_with('\\')
                || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
            {
                return Err(err(format!(
                    "path {raw:?} looks like an outside drive/UNC path"
                )));
            }
        }
        if trimmed.starts_with('/') || trimmed.starts_with('\\') {
            return Err(err(format!(
                "path {raw:?} must be relative to project_root"
            )));
        }
        p.to_path_buf()
    };
    let mut clean_rel = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                let seg_s = seg.to_string_lossy();
                if seg_s.ends_with('.') || seg_s.ends_with(' ') || seg_s.contains(':') {
                    return Err(err(format!(
                        "path {raw:?} has disallowed NTFS trailing dot/space or ADS in component {seg_s:?}"
                    )));
                }
                if is_reserved_dos_device_component(&seg_s) {
                    return Err(err(format!(
                        "path {raw:?} targets reserved Windows DOS device name {seg_s:?}"
                    )));
                }
                clean_rel.push(seg);
            }
            Component::CurDir => {}
            _ => {
                return Err(err(format!(
                    "path {raw:?} contains disallowed component outside project_root"
                )))
            }
        }
    }
    if clean_rel.as_os_str().is_empty() {
        return Err(err(format!("path {raw:?} resolves to project_root itself")));
    }
    // Walk every existing segment under `canon_root` and reject symlinks/reparse points.
    let mut cur = canon_root.clone();
    for seg in clean_rel.components() {
        if let Component::Normal(part) = seg {
            cur.push(part);
            if let Ok(meta) = std::fs::symlink_metadata(&cur) {
                if crate::snapshot::is_symlink_or_reparse(&meta) {
                    return Err(err(format!(
                        "path {raw:?} traverses a symlink/reparse point"
                    )));
                }
            }
        }
    }
    // Verify canonical containment of the target (or nearest existing ancestor).
    let mut probe = cur.as_path();
    while !probe.exists() {
        let Some(parent) = probe.parent() else {
            break;
        };
        probe = parent;
    }
    if probe.exists() {
        let canon_probe =
            std::fs::canonicalize(probe).map_err(|e| err(format!("canonicalize {raw:?}: {e}")))?;
        if !canon_probe.starts_with(&canon_root) {
            return Err(err(format!("path {raw:?} resolves outside project_root")));
        }
    }
    Ok(root.join(clean_rel))
}

/// Confine a writable output path strictly inside `root` and refuse any path
/// traversing reserved directories (such as `.git` or `.trammel`), including
/// Windows NTFS trailing-dot/space/ADS aliasing variants.
pub fn confine_writable_path_in_root(
    root: &Path,
    raw: &str,
    forbidden_dirs: &[&str],
) -> Result<PathBuf, Failure> {
    let confined = confine_path_in_root(root, raw)?;
    let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let hits_forbidden = |rel: &Path| {
        rel.components().any(|c| {
            let s = c.as_os_str().to_string_lossy();
            let base = s
                .split(':')
                .next()
                .unwrap_or(&s)
                .trim_end_matches(['.', ' ']);
            forbidden_dirs
                .iter()
                .any(|forb| base.eq_ignore_ascii_case(forb))
        })
    };
    if let Ok(rel) = confined.strip_prefix(root) {
        if hits_forbidden(rel) {
            return Err(Failure::new(
                "path_outside_root",
                format!(
                    "path {raw:?} must not write inside protected directories ({})",
                    forbidden_dirs.join(", ")
                ),
                format!(
                    "Use a project-relative path inside project_root outside {}",
                    forbidden_dirs.join(", ")
                ),
            ));
        }
    }
    let mut probe = confined.as_path();
    while !probe.exists() {
        let Some(parent) = probe.parent() else {
            break;
        };
        probe = parent;
    }
    if let Ok(canon_probe) = std::fs::canonicalize(probe) {
        if let Ok(rel) = canon_probe.strip_prefix(&canon_root) {
            if hits_forbidden(rel) {
                return Err(Failure::new(
                    "path_outside_root",
                    format!(
                        "path {raw:?} resolves inside protected directories ({})",
                        forbidden_dirs.join(", ")
                    ),
                    format!(
                        "Use a project-relative path inside project_root outside {}",
                        forbidden_dirs.join(", ")
                    ),
                ));
            }
        }
    }
    Ok(confined)
}

fn strip_root_prefix(root: &Path, canon_root: &Path, p: &Path) -> Option<PathBuf> {
    if let Ok(rel) = p.strip_prefix(root) {
        return Some(rel.to_path_buf());
    }
    if let Ok(rel) = p.strip_prefix(canon_root) {
        return Some(rel.to_path_buf());
    }
    let mut tail = Vec::new();
    let mut cur = p;
    while !cur.exists() {
        let name = cur.file_name()?.to_os_string();
        tail.push(name);
        cur = cur.parent()?;
    }
    let canon_anc = std::fs::canonicalize(cur).ok()?;
    let mut rel = canon_anc.strip_prefix(canon_root).ok()?.to_path_buf();
    for part in tail.into_iter().rev() {
        rel.push(part);
    }
    Some(rel)
}

/// True when the caller explicitly opts out of compact shaping.
pub fn wants_verbose(args: &Value) -> bool {
    canon::get(args, "verbose").and_then(canon::as_bool) == Some(true)
        || canon::get(args, "full").and_then(canon::as_bool) == Some(true)
        || canon::get(args, "full_output").and_then(canon::as_bool) == Some(true)
}

/// Optional caller-supplied byte ceiling (`max_bytes`), defaulting to
/// [`DEFAULT_COMPACT_MAX_BYTES`].
pub fn compact_budget(args: &Value) -> usize {
    canon::get(args, "max_bytes")
        .and_then(canon::as_i64)
        .map(|n| n.max(MIN_COMPACT_MAX_BYTES as i64) as usize)
        .unwrap_or(DEFAULT_COMPACT_MAX_BYTES)
}

/// Shape a Trammel JSON value to stay within the compact byte budget when
/// verbose mode is not requested.
pub fn shape_compact(value: Value, args: &Value) -> Value {
    if wants_verbose(args) {
        return value;
    }
    let max_bytes = compact_budget(args);
    let serialized = canon::stable(&value);
    if serialized.len() <= max_bytes {
        return value;
    }
    let wrapped = match value {
        Value::Object(_) => value,
        other => canon::obj(vec![("items", other)]),
    };
    let cfg = CompactConfig::compact(max_bytes);
    let shaped = compact::shape_json_object(to_velum_json(&wrapped), &cfg);
    from_velum_json(&shaped.value)
}

fn to_velum_json(val: &Value) -> JsonValue {
    match val {
        Value::Null => JsonValue::Null,
        Value::Bool(b) => JsonValue::Bool(*b),
        Value::Int(n) => JsonValue::Int(*n),
        Value::Float(f) => JsonValue::Float(*f),
        Value::String(s) => JsonValue::Str(s.clone()),
        Value::Array(items) => JsonValue::Array(items.iter().map(to_velum_json).collect()),
        Value::Object(pairs) => JsonValue::Object(
            pairs
                .iter()
                .map(|(k, v)| (k.clone(), to_velum_json(v)))
                .collect(),
        ),
    }
}

fn from_velum_json(val: &JsonValue) -> Value {
    match val {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(b) => Value::Bool(*b),
        JsonValue::Int(n) => Value::Int(*n),
        JsonValue::Float(f) => Value::Float(*f),
        JsonValue::Str(s) => Value::String(s.clone()),
        JsonValue::Array(items) => Value::Array(items.iter().map(from_velum_json).collect()),
        JsonValue::Object(pairs) => Value::Object(
            pairs
                .iter()
                .map(|(k, v)| (k.clone(), from_velum_json(v)))
                .collect(),
        ),
    }
}

/// Returns `true` when `ep` resolves lexically to a loopback or unspecified
/// host/address, including IPv4-mapped/translated/compatible/NAT64/6to4 IPv6
/// (`[::ffff:127.0.0.1]:8080`, `[0:0:0:0:0:0:0:1]:8080`), trailing-dot and
/// subdomain `localhost` (`localhost.`, `sub.localhost`), and BSD `inet_aton`
/// decimal/hex/octal/shorthand IPv4 (`2130706433`, `0x7f000001`, `0177.0.0.1`,
/// `127.1`).
pub fn is_loopback_endpoint(ep: &str) -> bool {
    let trimmed = ep.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return true;
    }
    let after_scheme = strip_scheme(trimmed);
    let authority_end = after_scheme
        .find(['/', '?', '#', '\\'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, right)| right);
    if let Ok(sock) = host_port.parse::<SocketAddr>() {
        return is_loopback_or_unspec_ip(sock.ip());
    }
    let raw_host = extract_host(host_port);
    let host = raw_host
        .split('%')
        .next()
        .unwrap_or(raw_host)
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_loopback_or_unspec_ip(ip);
    }
    if let Some(v4) = parse_non_dotted_ipv4(&host) {
        return is_loopback_or_unspec_ipv4(v4);
    }
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "localhost.localdomain"
        || host.ends_with(".localhost.localdomain")
        || host == "ip6-localhost"
        || host == "ip6-loopback"
}

fn strip_scheme(s: &str) -> &str {
    if let Some((scheme, rest)) = s.split_once("://") {
        if !scheme.is_empty()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return rest;
        }
    }
    s
}

fn extract_host(host_port: &str) -> &str {
    if let Some(rest) = host_port.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    let no_zone = host_port.split('%').next().unwrap_or(host_port);
    if no_zone.parse::<Ipv6Addr>().is_ok() {
        return no_zone;
    }
    host_port.split(':').next().unwrap_or(host_port)
}

fn is_loopback_or_unspec_ipv4(v4: Ipv4Addr) -> bool {
    let first = v4.octets()[0];
    first == 127 || first == 0
}

fn ipv4_from_segments(hi: u16, lo: u16) -> Ipv4Addr {
    Ipv4Addr::new(
        (hi >> 8) as u8,
        (hi & 0xff) as u8,
        (lo >> 8) as u8,
        (lo & 0xff) as u8,
    )
}

fn is_loopback_or_unspec_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_loopback_or_unspec_ipv4(v4),
        IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() {
                return true;
            }
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_loopback_or_unspec_ipv4(v4);
            }
            let [s0, s1, s2, s3, s4, s5, s6, s7] = v6.segments();
            if s0 == 0 && s1 == 0 && s2 == 0 && s3 == 0 && s4 == 0xffff && s5 == 0 {
                return is_loopback_or_unspec_ipv4(ipv4_from_segments(s6, s7));
            }
            if s0 == 0 && s1 == 0 && s2 == 0 && s3 == 0 && s4 == 0 && s5 == 0 {
                return is_loopback_or_unspec_ipv4(ipv4_from_segments(s6, s7));
            }
            if s0 == 0x0064 && s1 == 0xff9b && s2 == 0 && s3 == 0 && s4 == 0 && s5 == 0 {
                return is_loopback_or_unspec_ipv4(ipv4_from_segments(s6, s7));
            }
            if s0 == 0x0064 && s1 == 0xff9b && s2 == 0x0001 {
                return is_loopback_or_unspec_ipv4(ipv4_from_segments(s6, s7));
            }
            if s0 == 0x2002 {
                return is_loopback_or_unspec_ipv4(ipv4_from_segments(s1, s2));
            }
            false
        }
    }
}

fn parse_ipv4_part(part: &str) -> Option<u32> {
    if part.is_empty() {
        return None;
    }
    if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
        return (!hex.is_empty())
            .then(|| u32::from_str_radix(hex, 16).ok())
            .flatten();
    }
    if part.len() > 1 && part.starts_with('0') {
        return u32::from_str_radix(part, 8).ok();
    }
    part.parse::<u32>().ok()
}

fn parse_non_dotted_ipv4(host: &str) -> Option<Ipv4Addr> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut vals = [0u32; 4];
    for (idx, part) in parts.iter().enumerate() {
        vals[idx] = parse_ipv4_part(part)?;
    }
    let ip_u32 = match parts.len() {
        1 => vals[0],
        2 if vals[0] <= 0xff && vals[1] <= 0x00ff_ffff => (vals[0] << 24) | vals[1],
        3 if vals[0] <= 0xff && vals[1] <= 0xff && vals[2] <= 0xffff => {
            (vals[0] << 24) | (vals[1] << 16) | vals[2]
        }
        4 if vals.iter().all(|&v| v <= 0xff) => {
            (vals[0] << 24) | (vals[1] << 16) | (vals[2] << 8) | vals[3]
        }
        _ => return None,
    };
    Some(Ipv4Addr::from(ip_u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_compact_bounds_output_and_honors_verbose() {
        let items: Vec<Value> = (0..120)
            .map(|i| Value::string(format!("row-{i:04}-payload-content-for-compaction")))
            .collect();
        let big = canon::obj(vec![("items", Value::Array(items))]);
        assert!(canon::stable(&big).len() > 2048);

        let compact = shape_compact(
            big.clone(),
            &canon::obj(vec![("max_bytes", Value::Int(1024))]),
        );
        assert!(canon::stable(&compact).len() <= 1024);
        assert!(canon::get(&compact, "truncated_count").is_some());

        let verbose = shape_compact(
            big.clone(),
            &canon::obj(vec![
                ("max_bytes", Value::Int(1024)),
                ("verbose", Value::Bool(true)),
            ]),
        );
        assert_eq!(verbose, big);
    }

    #[test]
    fn validate_root_refuses_fs_root_unless_allowed() {
        let fs_root = if cfg!(windows) {
            PathBuf::from(r"C:\")
        } else {
            PathBuf::from("/")
        };
        assert_eq!(
            validate_root_path(&fs_root, false).unwrap_err().code,
            "refused_project_root"
        );
        assert!(validate_root_path(&fs_root, true).is_ok());
    }
}
