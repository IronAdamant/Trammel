//! Extract skipped or ignored test names in output order across recognised
//! test runners (Cargo/libtest, Go, Python unittest and pytest, Jest/Vitest, TAP).

/// Maximum skipped test names listed in a reply.
pub const MAX_SKIPPED_TESTS: usize = 10;

/// Skipped or ignored test names in output order, deduplicated.
pub fn skipped_tests(output: &str) -> Vec<String> {
    let clean = crate::testfail::strip_ansi(output).replace("\r\n", "\n");
    let lines: Vec<&str> = clean.lines().collect();
    let mut out: Vec<String> = Vec::new();
    let push_unique = |list: &mut Vec<String>, name: String| {
        let name = name.trim().to_string();
        if !name.is_empty() && !list.contains(&name) {
            list.push(name);
        }
    };
    for line in &lines {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("test ") {
            if let Some(name) = rest.strip_suffix(" ... ignored") {
                push_unique(&mut out, name.to_string());
                continue;
            }
            if let Some((name, _)) = rest.split_once(" ... ignored,") {
                push_unique(&mut out, name.to_string());
                continue;
            }
        }
        if let Some(rest) = t.strip_prefix("--- SKIP: ") {
            if let Some(name) = rest.split_whitespace().next() {
                push_unique(&mut out, name.to_string());
                continue;
            }
        }
        if let Some((left, _)) = t.split_once(" ... skipped") {
            if !left.starts_with("test ") {
                push_unique(&mut out, left.to_string());
                continue;
            }
        }
        if let Some((left, _)) = t.split_once(" SKIPPED") {
            let tok = left.trim();
            if !tok.is_empty() && (tok.contains("::") || tok.ends_with(".py")) {
                push_unique(&mut out, tok.to_string());
                continue;
            }
        }
        if let Some(rest) = t.strip_prefix("○ skipped ") {
            push_unique(&mut out, rest.to_string());
            continue;
        }
        if let Some(rest) = t.strip_prefix("↓ ") {
            let name = rest.strip_suffix(" [skipped]").unwrap_or(rest);
            push_unique(&mut out, name.to_string());
            continue;
        }
        if let Some(rest) = t.strip_prefix("✎ todo ") {
            push_unique(&mut out, rest.to_string());
            continue;
        }
        if let Some(rest) = t.strip_prefix("ok ") {
            let lower = rest.to_ascii_lowercase();
            if let Some(pos) = lower.find("# skip") {
                let before = rest[..pos].trim();
                let mut parts = before.splitn(2, char::is_whitespace);
                let num = parts.next().unwrap_or("");
                if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                    let desc = parts
                        .next()
                        .unwrap_or("")
                        .trim()
                        .trim_start_matches('-')
                        .trim();
                    push_unique(
                        &mut out,
                        if desc.is_empty() {
                            format!("test #{num}")
                        } else {
                            desc.to_string()
                        },
                    );
                    continue;
                }
            }
        }
    }
    if out.is_empty() {
        for line in &lines {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("SKIPPED ") {
                let after = if let Some(r) = rest.strip_prefix('[') {
                    r.split_once(']')
                        .map(|(_, tail)| tail.trim())
                        .unwrap_or(rest)
                } else {
                    rest
                };
                if let Some(tok) = after.split_whitespace().next() {
                    push_unique(&mut out, tok.trim_end_matches(':').to_string());
                }
            }
        }
    }
    out
}
