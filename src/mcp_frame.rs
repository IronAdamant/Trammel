//! Bounded JSON-RPC stdio line framing, oversized-line primitive `"id"`
//! extraction (`C2-CB-1`), and JSON-RPC 2.0 §4.1 `id` validation (`C2-CB-7`).

use crate::json::{self, Value};
use std::io::{self, BufRead};

pub const MAX_MCP_LINE_BYTES: usize = 4 * 1024 * 1024;
const OVERSIZED_PREFIX_BYTES: usize = 8 * 1024;

pub(crate) enum RawLine {
    Eof,
    TooLong(Vec<u8>),
    Bytes(Vec<u8>),
}

/// Read one newline-delimited JSON-RPC line bounded to `cap` bytes.
/// When a line exceeds `cap`, drains the remainder of the line to `\n`/EOF while
/// keeping up to `8 KiB` of the line prefix so a primitive top-level `"id"` can
/// still be echoed in the `-32600` error reply instead of hanging callers.
pub(crate) fn read_bounded_line(reader: &mut impl BufRead, cap: usize) -> io::Result<RawLine> {
    let (mut buf, mut over) = (Vec::new(), false);
    loop {
        let avail = match reader.fill_buf() {
            Ok([]) => {
                return Ok(if over {
                    RawLine::TooLong(buf)
                } else if buf.is_empty() {
                    RawLine::Eof
                } else {
                    RawLine::Bytes(buf)
                });
            }
            Ok(chunk) => chunk,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let (take, done) = avail
            .iter()
            .position(|b| *b == b'\n')
            .map_or((avail.len(), false), |p| (p + 1, true));
        if !over {
            if buf.len() + take > cap {
                if buf.len() < OVERSIZED_PREFIX_BYTES {
                    let want = (OVERSIZED_PREFIX_BYTES - buf.len()).min(take);
                    buf.extend_from_slice(&avail[..want]);
                } else {
                    buf.truncate(OVERSIZED_PREFIX_BYTES);
                }
                over = true;
            } else {
                buf.extend_from_slice(&avail[..take]);
            }
        } else if buf.len() < OVERSIZED_PREFIX_BYTES {
            let want = (OVERSIZED_PREFIX_BYTES - buf.len()).min(take);
            buf.extend_from_slice(&avail[..want]);
        }
        reader.consume(take);
        if done {
            return Ok(if over {
                RawLine::TooLong(buf)
            } else {
                RawLine::Bytes(buf)
            });
        }
    }
}

/// JSON-RPC 2.0 §4.1: `id` MUST be a string, a finite number, or null.
/// Objects, arrays, booleans, and non-finite numbers are invalid requests (`-32600`).
pub fn is_valid_rpc_id(id: &Value) -> bool {
    matches!(id, Value::String(_) | Value::Int(_) | Value::Null)
        || matches!(id, Value::Float(f) if f.is_finite())
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

fn scan_json_string(b: &[u8], start: usize) -> Option<usize> {
    if b.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => {
                if i + 1 >= b.len() {
                    return None;
                }
                i += 2;
            }
            b'"' => return Some(i + 1),
            0x00..=0x1f => return None,
            _ => i += 1,
        }
    }
    None
}

/// Extract a primitive top-level JSON-RPC `"id"` (string or finite number — NEVER
/// an object, array, boolean, null, or nested `"id"` inside `params`) from a
/// truncated oversized line prefix.
pub fn extract_primitive_id(prefix: &[u8]) -> Option<Value> {
    let b = prefix.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(prefix);
    let mut i = skip_ws(b, 0);
    if b.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    let (mut depth, mut expect_key) = (1usize, true);
    while i < b.len() {
        i = skip_ws(b, i);
        if i >= b.len() {
            break;
        }
        if depth == 1 && expect_key {
            if b[i] == b'}' {
                break;
            }
            let key_end = scan_json_string(b, i)?;
            let key_str = std::str::from_utf8(&b[i..key_end]).ok()?;
            let is_id_key = matches!(json::parse(key_str), Ok(Value::String(ref k)) if k == "id");
            i = skip_ws(b, key_end);
            if b.get(i) != Some(&b':') {
                return None;
            }
            i = skip_ws(b, i + 1);
            if i >= b.len() {
                return None;
            }
            if is_id_key {
                if b[i] == b'"' {
                    let val_end = scan_json_string(b, i)?;
                    let raw = std::str::from_utf8(&b[i..val_end]).ok()?;
                    return match json::parse(raw) {
                        Ok(v @ Value::String(_)) => Some(v),
                        _ => None,
                    };
                }
                if b[i] == b'-' || b[i].is_ascii_digit() {
                    let start = i;
                    while i < b.len()
                        && (b[i].is_ascii_digit()
                            || matches!(b[i], b'-' | b'+' | b'.' | b'e' | b'E'))
                    {
                        i += 1;
                    }
                    // Require an explicit JSON delimiter so truncated numbers at prefix end are ignored.
                    if i >= b.len()
                        || !matches!(b[i], b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}' | b']')
                    {
                        return None;
                    }
                    let raw = std::str::from_utf8(&b[start..i]).ok()?;
                    return match json::parse(raw) {
                        Ok(v @ Value::Int(_)) => Some(v),
                        Ok(Value::Float(f)) if f.is_finite() => Some(Value::Float(f)),
                        _ => None,
                    };
                }
                // Non-primitive (`{`, `[`), boolean (`t`, `f`), or `null` -> return None (`id: null`).
                return None;
            }
            expect_key = false;
            continue;
        }
        match b[i] {
            b'"' => {
                i = scan_json_string(b, i)?;
            }
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                if depth <= 1 {
                    break;
                }
                depth -= 1;
                i += 1;
            }
            b',' if depth == 1 => {
                expect_key = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}
