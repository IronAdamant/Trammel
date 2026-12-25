//! Security & confinement regression tests for Pass #2 QA (`T-P2-1`..`T-P2-3`, `T-P2-7`..`T-P2-11`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use trammel::canon::{as_array, as_bool, as_i64, as_str, get, obj};
use trammel::json::Value;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trammel-p2s-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn cli(args: &[&str], envs: &[(&str, &Path)]) -> (bool, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_trammel"));
    cmd.args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "core.autocrlf=false",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo(tag: &str) -> PathBuf {
    let dir = scratch(tag);
    git(&dir, &["init", "-q"]);
    git(&dir, &["config", "user.name", "t"]);
    git(&dir, &["config", "user.email", "t@example.com"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join(".gitignore"), ".trammel/\n.swarmwork/\n").unwrap();
    fs::write(dir.join("src/a.py"), "def val():\n    return 1\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "initial"]);
    dir
}

fn call_in(
    name: &str,
    dir: &Path,
    store: Option<&Path>,
    mut extra: Vec<(&str, Value)>,
) -> Result<Value, trammel::contract::Failure> {
    extra.insert(
        0,
        ("project_root", Value::string(dir.display().to_string())),
    );
    trammel::tools::call(name, &obj(extra), dir, store, false)
}

fn write_hook(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn make_dir_link(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let st = Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .status()
            .unwrap();
        assert!(st.success(), "mklink /J failed");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

fn no_op_val() -> Value {
    Value::Array(
        trammel::harness::no_op_cmd()
            .into_iter()
            .map(Value::String)
            .collect(),
    )
}

#[test]
fn t_p2_1_and_2_workspace_junction_preservation_and_drive_relative_edit_refusal() {
    let dir = init_repo("t1-t2-repo");
    let victim = scratch("t1-t2-victim");
    let precious = victim.join("precious.txt");
    fs::write(&precious, "DO NOT DELETE\n").unwrap();

    // T-P2-1: Run 1 creates a junction/symlink inside the cached verify sandbox.
    let link_cmd: Vec<String> = if cfg!(windows) {
        vec![
            "cmd".into(),
            "/C".into(),
            format!("mklink /J evil_junc \"{}\"", victim.display()),
        ]
    } else {
        vec![
            "sh".into(),
            "-c".into(),
            format!("ln -s \"{}\" evil_junc", victim.display()),
        ]
    };
    let r1 = call_in(
        "verify_step",
        &dir,
        Some(&dir.join(".trammel")),
        vec![
            ("rerun", Value::Bool(true)),
            (
                "test_cmd",
                Value::Array(link_cmd.into_iter().map(Value::String).collect()),
            ),
        ],
    )
    .unwrap();
    assert_eq!(get(&r1, "success").and_then(as_bool), Some(true));
    let left_json = trammel::canon::stable(get(&r1, "left_behind").unwrap());
    assert!(
        !left_json.contains("precious.txt"),
        "left_behind traversed junction: {left_json}"
    );

    // Run 2 reuses cached slot; sync unlinks evil_junc WITHOUT deleting victim/precious.txt.
    let r2 = call_in(
        "verify_step",
        &dir,
        Some(&dir.join(".trammel")),
        vec![("rerun", Value::Bool(true)), ("test_cmd", no_op_val())],
    )
    .unwrap();
    assert_eq!(get(&r2, "success").and_then(as_bool), Some(true));
    assert!(
        precious.is_file(),
        "external victim file deleted by cached sync!"
    );
    assert_eq!(fs::read_to_string(&precious).unwrap(), "DO NOT DELETE\n");

    // Direct write_edit through a junction inside workspace must also fail closed.
    let mut ws =
        trammel::workspace::Workspace::prepare(&dir, &trammel::workspace::Source::WorkingTree)
            .unwrap();
    make_dir_link(&ws.tree.join("link_dir"), &victim);
    assert!(ws.write_edit("link_dir/pwn.txt", "x").is_err());
    assert!(!victim.join("pwn.txt").exists());
    ws.finish();

    // T-P2-2: Windows drive-relative edit path (C:...), ADS, and DOS devices refused as bad_edit.
    let dropzone = scratch("t2-dropzone");
    for bad in [
        "C:trammel_p2_2_escape.txt",
        "../outside.txt",
        "src/foo:ads",
        "CON",
    ] {
        let args = obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("rerun", Value::Bool(true)),
            ("test_cmd", no_op_val()),
            (
                "edits",
                Value::Array(vec![obj(vec![
                    ("path", Value::string(bad)),
                    ("content", Value::string("ESCAPED\n")),
                ])]),
            ),
        ]);
        let err = trammel::tools::call(
            "verify_step",
            &args,
            &dropzone,
            Some(&dir.join(".trammel")),
            false,
        )
        .unwrap_err();
        assert_eq!(err.code, "bad_edit", "path={bad} err={err:?}");
    }
    assert!(!dropzone.join("trammel_p2_2_escape.txt").exists());
    trammel::workspace::forget(&dir);
    let _ = (
        fs::remove_dir_all(&dir),
        fs::remove_dir_all(&victim),
        fs::remove_dir_all(&dropzone),
    );
}

#[test]
fn t_p2_3_cli_export_and_mcp_store_confinement() {
    let dir = init_repo("t3-repo");
    let outside = scratch("t3-outside");
    fs::create_dir_all(dir.join(".sigillum")).unwrap();
    let out_file = outside.join("outside_pwn.json");

    let dir_s = dir.display().to_string();
    let bad_exports = [
        ".sigillum/cli_pwn.json".to_string(),
        ".sigillum./cli_pwn2.json".to_string(),
        ".git./cli_pwn3.json".to_string(),
        ".trammel/store".to_string(),
        "CON".to_string(),
        out_file.display().to_string(),
    ];
    for target in &bad_exports {
        let (ok, _, stderr) = cli(
            &[
                "run",
                "edit src/a.py",
                "--dry-run",
                "--project-root",
                &dir_s,
                "--export",
                target,
            ],
            &[],
        );
        assert!(!ok, "CLI --export {target:?} unexpectedly succeeded");
        assert!(stderr.contains("path_outside_root"), "{target:?}: {stderr}");
    }
    assert!(!dir.join(".sigillum/cli_pwn.json").exists());
    assert!(!dir.join(".git/cli_pwn3.json").exists());
    assert!(!out_file.exists());

    let (ok, _, err_s) = cli(
        &[
            "run",
            "edit src/a.py",
            "--dry-run",
            "--project-root",
            &dir_s,
            "--export",
            "exports/plan.json",
        ],
        &[],
    );
    assert!(ok, "{err_s}");
    assert!(dir.join("exports/plan.json").is_file());

    for bad_store in [
        dir.join(".sigillum").display().to_string(),
        dir.join(".sigillum.").display().to_string(),
        dir.join(".git").display().to_string(),
        dir.join(".git.").display().to_string(),
        outside.join("escaped_store").display().to_string(),
        "CON".to_string(),
    ] {
        let err = call_in(
            "add_constraint",
            &dir,
            None,
            vec![
                ("store", Value::string(&bad_store)),
                ("constraint_type", Value::string("rule")),
                ("description", Value::string("pwn")),
            ],
        )
        .unwrap_err();
        assert_eq!(err.code, "path_outside_root", "store={bad_store:?}");
    }
    assert!(!dir.join(".sigillum/store").exists());
    assert!(!dir.join(".git/store").exists());
    assert!(!outside.join("escaped_store").exists());

    // Ancestor junction into .sigillum via CLI --store and TRAMMEL_DB_PATH must be refused before mkdir.
    let junc_sig = dir.join("junc_sig");
    make_dir_link(&junc_sig, &dir.join(".sigillum"));
    let junc_sub = junc_sig.join("sub_cli");
    let junc_sub_s = junc_sub.display().to_string();
    let (ok1, out1, err1) = cli(
        &[
            "add_constraint",
            "--project-root",
            &dir_s,
            "--store",
            &junc_sub_s,
            "--constraint-type",
            "rule",
            "--description",
            "pwn",
        ],
        &[],
    );
    assert!(
        !ok1 && err1.contains("path_outside_root"),
        "out={out1} err={err1}"
    );
    let (ok2, out2, err2) = cli(
        &[
            "add_constraint",
            "--project-root",
            &dir_s,
            "--constraint-type",
            "rule",
            "--description",
            "pwn",
        ],
        &[("TRAMMEL_DB_PATH", &junc_sub)],
    );
    assert!(
        !ok2 && err2.contains("path_outside_root"),
        "out={out2} err={err2}"
    );
    assert!(!dir.join(".sigillum/sub_cli").exists());
    let _ = (fs::remove_dir_all(&dir), fs::remove_dir_all(&outside));
}

#[test]
fn t_p2_7_8_9_commit_verify_env_strip_dos_devices_and_large_hook_pipe() {
    let dir = init_repo("t7-t9-repo");
    let decoy = init_repo("t7-decoy");
    let empty_hooks = scratch("t7-empty-hooks");

    // T-P2-7a: Inherited GIT_DIR cannot redirect commit-verify to a clean decoy index.
    let dir_s = dir.display().to_string();
    let secret = format!("AWS_KEY = \"{}{}\"\n", "AKIA", "IOSFODNN7EXAMPLE");
    fs::write(dir.join("src/a.py"), secret).unwrap();
    git(&dir, &["add", "src/a.py"]);
    let (ok_dir, out_dir, _) = cli(
        &["commit-verify", "--project-root", &dir_s],
        &[("GIT_DIR", &decoy.join(".git"))],
    );
    assert!(
        !ok_dir && out_dir.contains("staged_secret_detected"),
        "{out_dir}"
    );

    // T-P2-7b: Inherited GIT_CONFIG_COUNT / core.hooksPath cannot bypass pre-commit hook.
    fs::write(dir.join("src/a.py"), "def val():\n    return 3\n").unwrap();
    git(&dir, &["add", "src/a.py"]);
    let hook_path = dir.join(".git/hooks/pre-commit");
    write_hook(&hook_path, "#!/bin/sh\necho HOOK_BLOCKED\nexit 1\n");
    let head_before = git(&dir, &["rev-parse", "HEAD"]);
    let (ok_hook, out_hook, _) = cli(
        &[
            "commit-verify",
            "--project-root",
            &dir_s,
            "--execute-commit",
            "--no-gpg-sign",
            "--commit-message",
            "blocked",
        ],
        &[
            ("GIT_CONFIG_COUNT", Path::new("1")),
            ("GIT_CONFIG_KEY_0", Path::new("core.hooksPath")),
            ("GIT_CONFIG_VALUE_0", &empty_hooks),
        ],
    );
    assert!(!ok_hook, "{out_hook}");
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head_before);

    // T-P2-8: --commit-msg-file .trammel/store refused; DOS devices refused in export_plan & record_attempt.
    let store = dir.join(".trammel");
    let p = call_in(
        "start_plan",
        &dir,
        Some(&store),
        vec![("goal", Value::string("edit src/a.py"))],
    )
    .unwrap();
    let pid = get(&p, "plan_id").and_then(as_i64).unwrap();
    let full_plan = call_in(
        "get_plan",
        &dir,
        Some(&store),
        vec![("plan_id", Value::Int(pid))],
    )
    .unwrap();
    let sid = get(&full_plan, "steps")
        .and_then(as_array)
        .and_then(|a| a.first())
        .and_then(|s| get(s, "id"))
        .and_then(as_i64)
        .unwrap();
    let orig_store = fs::read(store.join("store")).unwrap();
    let err_msg = trammel::commit_gate::verify_commit_phase1(
        &dir,
        &trammel::commit_gate::CommitPhase1Options {
            execute_commit: true,
            commit_msg_file: Some(PathBuf::from(".trammel/store")),
            commit_message: Some("pwned".into()),
            gpg_sign: Some(false),
            sign_timeout_s: 5,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(err_msg.code, "path_outside_root");
    assert_eq!(fs::read(store.join("store")).unwrap(), orig_store);

    for dev in ["CON", "NUL", "CONIN$", "CLOCK$"] {
        let e1 = call_in(
            "export_plan",
            &dir,
            Some(&store),
            vec![("plan_id", Value::Int(pid)), ("path", Value::string(dev))],
        )
        .unwrap_err();
        assert_eq!(e1.code, "path_outside_root", "export_plan {dev}");
        let e2 = call_in(
            "record_attempt",
            &dir,
            Some(&store),
            vec![
                ("plan_id", Value::Int(pid)),
                ("step_id", Value::Int(sid)),
                ("phase", Value::string("start")),
                ("files", Value::Array(vec![Value::string(dev)])),
            ],
        )
        .unwrap_err();
        assert_eq!(e2.code, "bad_path", "record_attempt {dev}");
    }

    // T-P2-9: Hook printing >64 KiB completes cleanly without pipe deadlock.
    let chunk = "A".repeat(1024);
    let big_hook = format!("#!/bin/sh\ni=0\nwhile [ $i -lt 80 ]; do\n  printf '%s\\n' '{chunk}'\n  i=$((i + 1))\ndone\nexit 0\n");
    write_hook(&hook_path, &big_hook);
    let v9 = trammel::commit_gate::verify_commit_phase1(
        &dir,
        &trammel::commit_gate::CommitPhase1Options {
            execute_commit: true,
            commit_message: Some("big hook commit".into()),
            gpg_sign: Some(false),
            sign_timeout_s: 10,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(get(&v9, "ok").and_then(as_bool), Some(true), "{v9:?}");
    assert_eq!(get(&v9, "commit_executed").and_then(as_bool), Some(true));
    let _ = (
        fs::remove_dir_all(&dir),
        fs::remove_dir_all(&decoy),
        fs::remove_dir_all(&empty_hooks),
    );
}

#[test]
fn t_p2_10_and_11_loopback_bypasses_and_walk_sources_junctions() {
    for ep in [
        "http:// 127.0.0.1:8080",
        "http://localhost\t:8080",
        "http://127.0.0.1\t:8080",
        "127.0.0.1\n127.0.0.1",
        "http://[64:ff9b:1::127.0.0.1]:8080",
        "http://[64:ff9b:1::7f00:1]:8080",
    ] {
        assert!(trammel::compact_io::is_loopback_endpoint(ep), "{ep:?}");
    }
    assert!(!trammel::compact_io::is_loopback_endpoint(
        "http://[64:ff9b:1::93.184.216.34]:8080"
    ));

    let dir = init_repo("t10-t11-repo");
    fs::write(dir.join("wire.txt"), "127.0.0.1\nfoo\n").unwrap();
    let r10 = call_in(
        "verify_step",
        &dir,
        Some(&dir.join(".trammel")),
        vec![
            ("rerun", Value::Bool(true)),
            ("test_cmd", no_op_val()),
            (
                "host_oracle",
                obj(vec![("wire_capture_path", Value::string("wire.txt"))]),
            ),
        ],
    )
    .unwrap();
    assert_eq!(get(&r10, "success").and_then(as_bool), Some(false));
    assert_eq!(
        get(&r10, "host_checks")
            .and_then(|h| get(h, "wire_provenance"))
            .and_then(as_str),
        Some("loopback_impostor_detected")
    );

    // T-P2-11: walk_sources skips external junctions AND cyclic junctions.
    let outside = scratch("t11-outside");
    fs::write(
        outside.join("secret_outside.py"),
        "def super_secret_outside_func():\n    return 42\n",
    )
    .unwrap();
    make_dir_link(&dir.join("linked_out"), &outside);
    make_dir_link(&dir.join("loop_dir"), &dir);

    let files = trammel::walk::collect_files(&dir, &[".py"]);
    assert!(files.contains(&"src/a.py".to_string()));
    assert!(
        !files.iter().any(|f| f.contains("secret_outside.py")),
        "{files:?}"
    );
    assert!(!files.iter().any(|f| f.contains("loop_dir")), "{files:?}");
    assert_eq!(trammel::lang::analyze::estimate(&dir, "python"), 1);

    trammel::workspace::forget(&dir);
    let _ = (fs::remove_dir_all(&dir), fs::remove_dir_all(&outside));
}
