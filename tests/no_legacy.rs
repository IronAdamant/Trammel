//! The old Python implementation must not come back into the checks.
//!
//! Trammel 4.x is the Rust binary. Nothing in the workflows, tests, examples,
//! scripts, installers or recorded benchmarks may fetch, install or start the
//! Python package, or name the branch or tag it once lived on. Product
//! features that involve Python (the parser fixtures under `parity/fixtures`,
//! the sample projects under `tests/archetypes`, the default Python test
//! command in `src/harness.rs`) are not walked: they are input the tool
//! analyses, not the old implementation.

use std::fs;
use std::path::{Path, PathBuf};

/// Folders and files that carry checks. `src/` and the fixture folders are left out on purpose.
const WALKED: [&str; 8] = [
    ".github",
    "tests",
    "examples",
    "scripts",
    "bench",
    "install.sh",
    "install.ps1",
    "Cargo.toml",
];

/// Folders under a walked one that hold sample projects, goldens and fixtures.
const SKIPPED: [&str; 3] = ["archetypes", "goldens", "fixtures"];

/// Text that fetches, installs or starts the old implementation, or names where it lived.
fn forbidden() -> Vec<String> {
    [
        "python-legacy",
        "pre-rust",
        "setup-python",
        "pip install",
        "pip3 install",
        "PYTHONPATH",
        "python -m trammel",
        "python3 -m trammel",
        "py -m trammel",
        "uv run",
        "pipx",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn collect(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_file() {
        out.push(path.to_path_buf());
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if p.is_dir() && SKIPPED.contains(&name.as_str()) {
            continue;
        }
        collect(&p, out);
    }
}

/// Every `file:line` that holds forbidden text, except in this file.
fn hits(root: &Path) -> Vec<String> {
    let me = root.join("tests").join("no_legacy.rs");
    let mut files = Vec::new();
    for name in WALKED {
        collect(&root.join(name), &mut files);
    }
    let words = forbidden();
    let mut found = Vec::new();
    for file in files {
        if file == me {
            continue;
        }
        let Ok(bytes) = fs::read(&file) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        for (n, line) in text.lines().enumerate() {
            let lower = line.to_lowercase();
            if let Some(w) = words.iter().find(|w| lower.contains(&w.to_lowercase())) {
                found.push(format!(
                    "{}:{}: `{}`",
                    file.strip_prefix(root).unwrap_or(&file).display(),
                    n + 1,
                    w
                ));
            }
        }
    }
    found
}

#[test]
fn no_check_starts_or_names_the_old_python_implementation() {
    let found = hits(Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(
        found.is_empty(),
        "the old Python implementation is gone; remove these:\n{}",
        found.join("\n")
    );
}

#[test]
fn the_guard_sees_a_planted_use() {
    let dir = std::env::temp_dir().join(format!("trammel-no-legacy-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join(".github").join("workflows")).unwrap();
    fs::create_dir_all(dir.join("tests").join("archetypes")).unwrap();
    fs::write(
        dir.join(".github").join("workflows").join("x.yml"),
        "steps:\n  - uses: actions/setup-python@v5\n",
    )
    .unwrap();
    fs::write(
        dir.join("tests").join("archetypes").join("sample.py"),
        "# pip install nothing\n",
    )
    .unwrap();
    let found = hits(&dir);
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("setup-python"), "{found:?}");
}

/// Documents that tell a reader where to go must not send them to a branch or tag that is gone.
/// `CHANGELOG.md` is history and keeps its wording.
#[test]
fn no_document_points_at_the_deleted_branch_or_tag() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for name in [
        "README.md",
        "AGENTS.md",
        "CLAUDE.md",
        "MIGRATION.md",
        "SYSTEM_PROMPT.md",
        "GROK_CONNECTORS.md",
        "COMPLETE_PROJECT_DOCUMENTATION.md",
        "LLM_Development.md",
        "llms.txt",
        "docs",
        "wiki-local",
    ] {
        collect(&root.join(name), &mut files);
    }
    let mut found = Vec::new();
    for file in files {
        let Ok(bytes) = fs::read(&file) else { continue };
        let text = String::from_utf8_lossy(&bytes).to_lowercase();
        for name in ["python-legacy", "pre-rust"] {
            if text.contains(name) {
                found.push(format!(
                    "{}: `{}`",
                    file.strip_prefix(root).unwrap_or(&file).display(),
                    name
                ));
            }
        }
    }
    assert!(
        found.is_empty(),
        "these documents name a branch or tag that no longer exists:\n{}",
        found.join("\n")
    );
}
