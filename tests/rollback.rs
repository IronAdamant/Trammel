//! `rollback_step` never destroys work that was there before the attempt.
//!
//! It returns only the files the attempt changed to their bytes at the
//! attempt's start (kept by `record_attempt` with `phase: "start"`), removes
//! only files that did not exist then, and with no start snapshot it changes
//! nothing and says how to take one. The first two tests are the two cases
//! of a field review that lost work with the released 4.7.0.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use trammel::canon::{as_array, as_bool, as_i64, as_str, get, obj, stable};
use trammel::json::Value;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trammel-rb-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&out.stdout).trim_end().to_string()
}

const HEAD_A: &str = "pub fn a() -> i32 { 1 }\n";

/// A repository with `src/a.rs` and `src/b.rs` committed and the store ignored.
fn repo(tag: &str) -> PathBuf {
    let dir = scratch(tag);
    git(&dir, &["init", "-q"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join(".gitignore"), ".trammel/\n").unwrap();
    fs::write(dir.join("src/a.rs"), HEAD_A).unwrap();
    fs::write(dir.join("src/b.rs"), "pub fn b() -> i32 { 2 }\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "initial"]);
    dir
}

fn call(
    name: &str,
    dir: &Path,
    mut fields: Vec<(&str, Value)>,
) -> Result<Value, trammel::contract::Failure> {
    fields.push(("project_root", Value::string(dir.display().to_string())));
    trammel::tools::call(name, &obj(fields), dir, Some(&dir.join(".trammel")), false)
}

fn files(list: &[&str]) -> Value {
    Value::Array(list.iter().map(|f| Value::string(*f)).collect())
}

/// A saved plan with one step for `src/a.rs`: (plan id, step id).
fn plan(dir: &Path) -> (i64, i64) {
    let reply = call(
        "start_plan",
        dir,
        vec![
            ("goal", Value::string("fix src/a.rs")),
            ("files", files(&["src/a.rs"])),
        ],
    )
    .unwrap();
    let plan_id = get(&reply, "plan_id").and_then(as_i64).unwrap();
    let steps = get(&reply, "strategy")
        .and_then(|s| get(s, "steps"))
        .and_then(as_array)
        .unwrap();
    (plan_id, get(&steps[0], "id").and_then(as_i64).unwrap())
}

fn ids(plan_id: i64, step_id: i64) -> Vec<(&'static str, Value)> {
    vec![
        ("plan_id", Value::Int(plan_id)),
        ("step_id", Value::Int(step_id)),
    ]
}

fn start(dir: &Path, plan_id: i64, step_id: i64, scope: &[&str]) -> Value {
    let mut fields = ids(plan_id, step_id);
    fields.push(("phase", Value::string("start")));
    fields.push(("files", files(scope)));
    call("record_attempt", dir, fields).unwrap()
}

fn rollback(
    dir: &Path,
    plan_id: i64,
    step_id: i64,
    extra: Vec<(&'static str, Value)>,
) -> Result<Value, trammel::contract::Failure> {
    let mut fields = ids(plan_id, step_id);
    fields.extend(extra);
    call("rollback_step", dir, fields)
}

fn list(reply: &Value, key: &str) -> String {
    stable(get(reply, key).unwrap_or_else(|| panic!("no {key} in {}", stable(reply))))
}

fn capsule() -> Value {
    obj(vec![
        ("attempt", Value::string("gen-1")),
        ("failure_class", Value::string("deterministic_regression")),
        ("next_role", Value::string("builder")),
        ("brief_attribution_checked", Value::Bool(true)),
        ("failing_command", Value::string("cargo test --lib parser")),
        (
            "error_signature",
            Value::string("panic: index out of bounds at src/a.rs:12"),
        ),
        (
            "causal_fact",
            Value::string("Header length included checksum twice"),
        ),
        (
            "forbidden_dead_end",
            Value::string("Do not clamp payload_len"),
        ),
        (
            "guardrail",
            Value::string("Keep payload_len <= buf.len() - HEADER_LEN"),
        ),
    ])
}

/// The review's first case: no `record_attempt phase=start` was ever made.
/// 4.7.0 restored the dirty tracked file to HEAD and deleted the untracked
/// one, reporting it as created by the worker.
#[test]
fn without_a_start_snapshot_nothing_changes_and_the_error_says_how_to_take_one() {
    let dir = repo("no-start");
    let (plan_id, step_id) = plan(&dir);
    let mine = "pub fn a() -> i32 { 1 } // my uncommitted work\r\n";
    fs::write(dir.join("src/a.rs"), mine).unwrap();
    fs::write(dir.join("src/notes.md"), "my notes, never committed\n").unwrap();
    git(&dir, &["add", "src/b.rs"]);
    let status_before = git(&dir, &["status", "--porcelain=v1"]);

    for dry_run in [false, true] {
        let err = rollback(
            &dir,
            plan_id,
            step_id,
            vec![
                ("files", files(&["src/a.rs", "src/notes.md"])),
                ("dry_run", Value::Bool(dry_run)),
            ],
        )
        .unwrap_err();
        assert_eq!(
            err.code, "no_start_snapshot",
            "{} / {}",
            err.message, err.hint
        );
        assert!(
            err.message.contains("nothing was changed"),
            "{}",
            err.message
        );
        assert!(
            err.hint.contains("record_attempt") && err.hint.contains("phase: \"start\""),
            "{}",
            err.hint
        );
    }
    // With a failure record in the same call: still nothing, and nothing recorded.
    let err = rollback(
        &dir,
        plan_id,
        step_id,
        vec![
            ("files", files(&["src/a.rs", "src/notes.md"])),
            ("capsule", capsule()),
        ],
    )
    .unwrap_err();
    assert_eq!(err.code, "no_start_snapshot");
    assert!(err.message.contains("was not recorded"), "{}", err.message);

    assert_eq!(
        fs::read_to_string(dir.join("src/a.rs")).unwrap(),
        mine,
        "the uncommitted edit is still there"
    );
    assert_eq!(
        fs::read_to_string(dir.join("src/notes.md")).unwrap(),
        "my notes, never committed\n",
        "the untracked file is still there"
    );
    assert_eq!(git(&dir, &["status", "--porcelain=v1"]), status_before);
    let _ = fs::remove_dir_all(&dir);
}

/// The review's second case: a file already dirty before the attempt went
/// back to HEAD, so a failed step wiped the step before it.
#[test]
fn a_file_dirty_before_the_attempt_returns_to_those_bytes_not_to_head() {
    let dir = repo("dirty-before");
    let (plan_id, step_id) = plan(&dir);
    let step_one = "pub fn a() -> i32 { 1 } // step 1 work, uncommitted\r\n";
    fs::write(dir.join("src/a.rs"), step_one).unwrap();

    let started = start(&dir, plan_id, step_id, &["src/a.rs"]);
    assert_eq!(get(&started, "attempt").and_then(as_str), Some("gen-1"));
    assert!(
        get(&started, "snapshot")
            .and_then(as_str)
            .unwrap()
            .contains("1 file"),
        "{}",
        stable(&started)
    );

    fs::write(
        dir.join("src/a.rs"),
        "pub fn a() -> i32 { 999 } // the attempt broke it\n",
    )
    .unwrap();
    let reply = rollback(&dir, plan_id, step_id, vec![]).unwrap();
    assert_eq!(
        get(&reply, "rolled_back").and_then(as_bool),
        Some(true),
        "{}",
        stable(&reply)
    );
    assert_eq!(list(&reply, "restored"), r#"["src/a.rs"]"#);
    assert_eq!(list(&reply, "removed_created"), "[]");
    assert_eq!(get(&reply, "attempt").and_then(as_str), Some("gen-1"));
    assert_eq!(
        fs::read_to_string(dir.join("src/a.rs")).unwrap(),
        step_one,
        "back to the bytes at the attempt's start, not to HEAD"
    );
    assert_ne!(step_one, HEAD_A);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_file_untracked_before_the_attempt_is_restored_never_deleted_and_only_new_files_are_removed() {
    let dir = repo("untracked");
    let (plan_id, step_id) = plan(&dir);
    fs::write(dir.join("src/notes.md"), "notes before\n").unwrap();
    fs::write(dir.join("src/scratch.txt"), "scratch before\n").unwrap();
    fs::write(dir.join("src/kept.txt"), "never touched\n").unwrap();
    let scope = [
        "src/a.rs",
        "src/notes.md",
        "src/scratch.txt",
        "src/kept.txt",
        "src/new.rs",
        "src/deep/new.rs",
    ];
    start(&dir, plan_id, step_id, &scope);

    // The attempt edits one untracked file, deletes another, and creates two.
    fs::write(dir.join("src/notes.md"), "notes ruined\n").unwrap();
    fs::remove_file(dir.join("src/scratch.txt")).unwrap();
    fs::write(dir.join("src/new.rs"), "pub fn tmp() {}\n").unwrap();
    fs::create_dir_all(dir.join("src/deep")).unwrap();
    fs::write(dir.join("src/deep/new.rs"), "pub fn deep() {}\n").unwrap();

    // A dry run names the same files and touches nothing.
    let preview = rollback(&dir, plan_id, step_id, vec![("dry_run", Value::Bool(true))]).unwrap();
    assert_eq!(get(&preview, "rolled_back").and_then(as_bool), Some(false));
    assert_eq!(
        list(&preview, "restored"),
        r#"["src/notes.md","src/scratch.txt"]"#
    );
    assert_eq!(
        list(&preview, "removed_created"),
        r#"["src/deep/new.rs","src/new.rs"]"#
    );
    assert_eq!(
        fs::read_to_string(dir.join("src/notes.md")).unwrap(),
        "notes ruined\n"
    );
    assert!(dir.join("src/new.rs").is_file() && !dir.join("src/scratch.txt").exists());

    let reply = rollback(&dir, plan_id, step_id, vec![]).unwrap();
    assert_eq!(
        list(&reply, "restored"),
        r#"["src/notes.md","src/scratch.txt"]"#,
        "{}",
        stable(&reply)
    );
    assert_eq!(
        list(&reply, "removed_created"),
        r#"["src/deep/new.rs","src/new.rs"]"#
    );
    assert_eq!(list(&reply, "unchanged"), r#"["src/a.rs","src/kept.txt"]"#);
    assert_eq!(
        fs::read_to_string(dir.join("src/notes.md")).unwrap(),
        "notes before\n"
    );
    assert_eq!(
        fs::read_to_string(dir.join("src/scratch.txt")).unwrap(),
        "scratch before\n",
        "a file the attempt deleted comes back"
    );
    assert_eq!(
        fs::read_to_string(dir.join("src/kept.txt")).unwrap(),
        "never touched\n"
    );
    assert!(!dir.join("src/new.rs").exists() && !dir.join("src/deep/new.rs").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn what_was_staged_before_the_attempt_is_staged_again_and_the_attempts_staging_is_gone() {
    let dir = repo("staged");
    let (plan_id, step_id) = plan(&dir);
    // Before the attempt: version A of a.rs is staged, version B is in the tree.
    fs::write(
        dir.join("src/a.rs"),
        "pub fn a() -> i32 { 10 } // A, staged\n",
    )
    .unwrap();
    git(&dir, &["add", "src/a.rs"]);
    fs::write(
        dir.join("src/a.rs"),
        "pub fn a() -> i32 { 11 } // B, not staged\n",
    )
    .unwrap();
    let staged_before = git(
        &dir,
        &[
            "ls-files",
            "-s",
            "--",
            "src/a.rs",
            "src/b.rs",
            "src/made.rs",
        ],
    );
    let status_before = git(&dir, &["status", "--porcelain=v1"]);
    start(
        &dir,
        plan_id,
        step_id,
        &["src/a.rs", "src/b.rs", "src/made.rs"],
    );

    // The attempt rewrites and stages a.rs, stages a change to b.rs and puts
    // the tree's b.rs back, and creates and stages a new file.
    fs::write(dir.join("src/a.rs"), "pub fn a() -> i32 { 12 } // C\n").unwrap();
    git(&dir, &["add", "src/a.rs"]);
    fs::write(dir.join("src/a.rs"), "pub fn a() -> i32 { 13 } // D\n").unwrap();
    fs::write(dir.join("src/b.rs"), "pub fn b() -> i32 { 22 }\n").unwrap();
    git(&dir, &["add", "src/b.rs"]);
    fs::write(dir.join("src/b.rs"), "pub fn b() -> i32 { 2 }\n").unwrap();
    fs::write(dir.join("src/made.rs"), "pub fn made() {}\n").unwrap();
    git(&dir, &["add", "src/made.rs"]);

    let reply = rollback(&dir, plan_id, step_id, vec![]).unwrap();
    assert_eq!(
        list(&reply, "restored"),
        r#"["src/a.rs"]"#,
        "{}",
        stable(&reply)
    );
    assert_eq!(list(&reply, "removed_created"), r#"["src/made.rs"]"#);
    assert_eq!(
        list(&reply, "index_restored"),
        r#"["src/a.rs","src/b.rs","src/made.rs"]"#
    );
    assert_eq!(
        fs::read_to_string(dir.join("src/a.rs")).unwrap(),
        "pub fn a() -> i32 { 11 } // B, not staged\n"
    );
    assert_eq!(
        git(&dir, &["show", ":src/a.rs"]),
        "pub fn a() -> i32 { 10 } // A, staged",
        "the index holds version A again"
    );
    assert_eq!(
        git(
            &dir,
            &[
                "ls-files",
                "-s",
                "--",
                "src/a.rs",
                "src/b.rs",
                "src/made.rs"
            ]
        ),
        staged_before
    );
    assert_eq!(
        git(&dir, &["status", "--porcelain=v1"]),
        status_before,
        "git sees the tree as it was before the attempt"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_rollback_uses_its_snapshot_once_and_a_pass_closes_it() {
    let dir = repo("once");
    let (plan_id, step_id) = plan(&dir);
    start(&dir, plan_id, step_id, &["src/a.rs"]);
    fs::write(dir.join("src/a.rs"), "broken\n").unwrap();
    rollback(&dir, plan_id, step_id, vec![]).unwrap();
    assert_eq!(fs::read_to_string(dir.join("src/a.rs")).unwrap(), HEAD_A);

    // Work done after the rollback is not an attempt's: a second rollback must not touch it.
    fs::write(dir.join("src/a.rs"), "good work after the rollback\n").unwrap();
    let err = rollback(&dir, plan_id, step_id, vec![]).unwrap_err();
    assert_eq!(err.code, "no_start_snapshot");
    assert!(
        err.message.contains("already used by a rollback"),
        "{}",
        err.message
    );
    assert_eq!(
        fs::read_to_string(dir.join("src/a.rs")).unwrap(),
        "good work after the rollback\n"
    );

    // An attempt that passed is not rolled back either.
    start(&dir, plan_id, step_id, &["src/a.rs"]);
    fs::write(dir.join("src/a.rs"), "the attempt's passing work\n").unwrap();
    let mut pass = ids(plan_id, step_id);
    pass.push(("phase", Value::string("pass")));
    call("record_attempt", &dir, pass).unwrap();
    let err = rollback(&dir, plan_id, step_id, vec![]).unwrap_err();
    assert_eq!(err.code, "no_start_snapshot");
    assert!(err.message.contains("passed"), "{}", err.message);
    assert_eq!(
        fs::read_to_string(dir.join("src/a.rs")).unwrap(),
        "the attempt's passing work\n"
    );

    // No saved copy outlives its snapshot.
    let kept = dir.join(".trammel").join("snapshots");
    let left = fs::read_dir(&kept).map(|d| d.count()).unwrap_or(0);
    assert_eq!(left, 0, "snapshot copies left in {}", kept.display());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_file_outside_the_snapshot_is_left_alone_and_named() {
    let dir = repo("outside");
    let (plan_id, step_id) = plan(&dir);
    start(&dir, plan_id, step_id, &["src/a.rs"]);
    fs::write(dir.join("src/a.rs"), "broken\n").unwrap();
    fs::write(dir.join("src/b.rs"), "someone else's uncommitted work\n").unwrap();
    fs::write(dir.join("src/other.txt"), "someone else's new file\n").unwrap();

    let reply = rollback(
        &dir,
        plan_id,
        step_id,
        vec![("files", files(&["src/a.rs", "src/b.rs", "src/other.txt"]))],
    )
    .unwrap();
    assert_eq!(
        list(&reply, "restored"),
        r#"["src/a.rs"]"#,
        "{}",
        stable(&reply)
    );
    assert_eq!(list(&reply, "removed_created"), "[]");
    let left = get(&reply, "left_alone").and_then(as_array).unwrap();
    assert_eq!(left.len(), 2, "{}", stable(&reply));
    for entry in left {
        assert!(
            get(entry, "why")
                .and_then(as_str)
                .unwrap()
                .contains("not in the start snapshot"),
            "{}",
            stable(entry)
        );
    }
    assert_eq!(
        fs::read_to_string(dir.join("src/b.rs")).unwrap(),
        "someone else's uncommitted work\n"
    );
    assert_eq!(
        fs::read_to_string(dir.join("src/other.txt")).unwrap(),
        "someone else's new file\n"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_or_altered_saved_copy_leaves_the_file_alone() {
    let dir = repo("damaged");
    let (plan_id, step_id) = plan(&dir);
    fs::write(dir.join("src/a.rs"), "dirty before\n").unwrap();
    fs::write(dir.join("src/b.rs"), "b dirty before\n").unwrap();
    start(&dir, plan_id, step_id, &["src/a.rs", "src/b.rs"]);
    fs::write(dir.join("src/a.rs"), "attempt a\n").unwrap();
    fs::write(dir.join("src/b.rs"), "attempt b\n").unwrap();

    // One saved copy is deleted, the other altered.
    let kept = dir.join(".trammel").join("snapshots");
    let mut copies: Vec<PathBuf> = fs::read_dir(&kept)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    copies.sort();
    assert_eq!(copies.len(), 2, "{copies:?}");
    fs::remove_file(&copies[0]).unwrap();
    fs::write(&copies[1], "not what was saved\n").unwrap();

    let reply = rollback(&dir, plan_id, step_id, vec![]).unwrap();
    assert_eq!(list(&reply, "restored"), "[]", "{}", stable(&reply));
    let left = get(&reply, "left_alone").and_then(as_array).unwrap();
    assert_eq!(left.len(), 2, "{}", stable(&reply));
    for entry in left {
        let why = get(entry, "why").and_then(as_str).unwrap();
        assert!(why.contains("saved copy"), "{why}");
    }
    // Never HEAD, never a guess: the files stay as the attempt left them.
    assert_eq!(
        fs::read_to_string(dir.join("src/a.rs")).unwrap(),
        "attempt a\n"
    );
    assert_eq!(
        fs::read_to_string(dir.join("src/b.rs")).unwrap(),
        "attempt b\n"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn outside_git_a_rollback_works_on_the_saved_bytes_alone() {
    let dir = scratch("no-git");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/a.rs"), HEAD_A).unwrap();
    let (plan_id, step_id) = plan(&dir);
    start(&dir, plan_id, step_id, &["src/a.rs", "src/new.rs"]);
    fs::write(dir.join("src/a.rs"), "broken\n").unwrap();
    fs::write(dir.join("src/new.rs"), "new\n").unwrap();
    let reply = rollback(&dir, plan_id, step_id, vec![]).unwrap();
    assert_eq!(
        list(&reply, "restored"),
        r#"["src/a.rs"]"#,
        "{}",
        stable(&reply)
    );
    assert_eq!(list(&reply, "removed_created"), r#"["src/new.rs"]"#);
    assert_eq!(fs::read_to_string(dir.join("src/a.rs")).unwrap(), HEAD_A);
    assert!(!dir.join("src/new.rs").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_new_start_replaces_the_old_snapshot_and_a_directory_in_a_files_place_is_left_alone() {
    let dir = repo("restart");
    let (plan_id, step_id) = plan(&dir);
    start(&dir, plan_id, step_id, &["src/a.rs", "src/made"]);
    fs::write(dir.join("src/a.rs"), "after the first attempt\n").unwrap();
    // The second attempt starts from what the first left.
    let second = start(&dir, plan_id, step_id, &["src/a.rs", "src/made"]);
    assert_eq!(get(&second, "attempt").and_then(as_str), Some("gen-2"));
    fs::write(dir.join("src/a.rs"), "after the second attempt\n").unwrap();
    // The attempt made a directory where the scope named a file.
    fs::create_dir_all(dir.join("src/made")).unwrap();
    fs::write(dir.join("src/made/inner.txt"), "inner\n").unwrap();

    let reply = rollback(&dir, plan_id, step_id, vec![]).unwrap();
    assert_eq!(get(&reply, "attempt").and_then(as_str), Some("gen-2"));
    assert_eq!(
        fs::read_to_string(dir.join("src/a.rs")).unwrap(),
        "after the first attempt\n"
    );
    let left = get(&reply, "left_alone").and_then(as_array).unwrap();
    assert_eq!(left.len(), 1, "{}", stable(&reply));
    assert!(get(&left[0], "why")
        .and_then(as_str)
        .unwrap()
        .contains("directory"));
    assert_eq!(
        fs::read_to_string(dir.join("src/made/inner.txt")).unwrap(),
        "inner\n",
        "a directory is never removed"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_restored_file_keeps_the_mode_it_had_at_the_start() {
    use std::os::unix::fs::PermissionsExt;
    let dir = repo("mode");
    let (plan_id, step_id) = plan(&dir);
    fs::write(dir.join("run.sh"), "#!/bin/sh\necho before\n").unwrap();
    fs::set_permissions(dir.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    start(&dir, plan_id, step_id, &["run.sh"]);
    fs::remove_file(dir.join("run.sh")).unwrap();
    rollback(&dir, plan_id, step_id, vec![]).unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("run.sh")).unwrap(),
        "#!/bin/sh\necho before\n"
    );
    assert_eq!(
        fs::metadata(dir.join("run.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    let _ = fs::remove_dir_all(&dir);
}

/// The rollback writes saved bytes back itself; it never asks git to
/// overwrite a working file, and never deletes anything but a file that was
/// absent at the start.
#[test]
fn the_rollback_code_never_asks_git_to_write_the_working_tree() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for rel in [
        "src/capsule.rs",
        "src/attempt_tools.rs",
        "src/attempt_fail.rs",
        "src/snapshot.rs",
        "src/snapshot_git.rs",
        "src/snapshot_rollback.rs",
    ] {
        let text = fs::read_to_string(manifest.join(rel)).unwrap();
        let code = text.split("#[cfg(test)]").next().unwrap();
        for banned in [
            "\"restore\"",
            "\"checkout\"",
            "\"reset\"",
            "\"clean\"",
            "\"stash\"",
            "\"rm\"",
            "--source=HEAD",
            "remove_dir",
        ] {
            let hits: Vec<&str> = code
                .lines()
                .filter(|l| !l.trim_start().starts_with("//") && l.contains(banned))
                .collect();
            assert!(hits.is_empty(), "{rel} uses {banned}: {hits:?}");
        }
    }
}
