//! Combined Suite #1 regression tests for Trammel (`C1-E2E-3`, `C1-RT-4`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use trammel::canon::{as_bool, as_i64, as_str, get, obj, stable};
use trammel::json::Value;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trammel-c1-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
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
    fs::write(dir.join("src/val.txt"), "broken\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "initial"]);
    dir
}

fn shell_cmd(windows: &str, unix: &str) -> Value {
    let argv: Vec<&str> = if cfg!(windows) {
        vec!["cmd", "/C", windows]
    } else {
        vec!["sh", "-c", unix]
    };
    Value::Array(argv.into_iter().map(Value::string).collect())
}

fn call_tool(name: &str, args: Value, dir: &Path) -> Result<Value, trammel::contract::Failure> {
    trammel::tools::call(name, &args, dir, Some(&dir.join(".trammel")), false)
}

#[test]
fn c1_e2e_3_verify_step_and_verify_fix_emit_adsertio_compatible_v2_host_oracle_fields() {
    let dir = init_repo("e2e3");
    let root_arg = ("project_root", Value::string(dir.display().to_string()));

    // Commit a fix marker so HEAD~1 fails the check and HEAD passes with 3 tests.
    fs::write(dir.join("src/fixed.flag"), "fixed\n").unwrap();
    git(&dir, &["add", "src/fixed.flag"]);
    git(&dir, &["commit", "-q", "-m", "fix value"]);
    let head_commit = git(&dir, &["rev-parse", "HEAD"]);
    let head_tree = git(&dir, &["rev-parse", "HEAD^{tree}"]).to_ascii_lowercase();

    let check_cmd = shell_cmd(
        "if exist src\\fixed.flag (echo test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured) else (echo test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured& exit /b 1)",
        "if [ -f src/fixed.flag ]; then echo 'test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured'; else echo 'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured'; exit 1; fi",
    );

    // 1. Fresh verify_step on ref: "HEAD" with host_oracle
    let v_step = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("ref", Value::string("HEAD")),
            ("test_cmd", check_cmd.clone()),
            (
                "host_oracle",
                obj(vec![
                    ("expected_target_count", Value::Int(3)),
                    ("forbid_skips", Value::Bool(true)),
                ]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    let doc = &v_step;
    let label = "fresh verify_step";
    assert_eq!(
        get(doc, "tool").and_then(as_str),
        Some("trammel"),
        "{label}"
    );
    assert_eq!(
        get(doc, "schema_version").and_then(as_i64),
        Some(2),
        "{label}"
    );
    assert_eq!(get(doc, "passed").and_then(as_bool), Some(true), "{label}");
    assert_eq!(get(doc, "success").and_then(as_bool), Some(true), "{label}");
    assert_eq!(
        get(doc, "status").and_then(as_str),
        Some("completed"),
        "{label}"
    );
    assert_eq!(
        get(doc, "receipt_kind").and_then(as_str),
        Some("host_oracle"),
        "{label}"
    );
    assert_eq!(
        get(doc, "guest_summary_trusted_alone").and_then(as_bool),
        Some(false),
        "{label}"
    );
    assert_eq!(
        get(doc, "git_tree").and_then(as_str),
        Some(head_tree.as_str()),
        "{label}: {}",
        stable(doc)
    );
    assert_eq!(
        get(doc, "git_commit").and_then(as_str),
        Some(head_commit.as_str()),
        "{label}"
    );
    let hc = get(doc, "host_checks").expect("host_checks present");
    assert_eq!(get(hc, "executed_target_count").and_then(as_i64), Some(3));
    assert_eq!(get(hc, "expected_target_count").and_then(as_i64), Some(3));
    assert_eq!(get(hc, "skipped_target_count").and_then(as_i64), Some(0));
    assert_eq!(get(hc, "stderr_clean").and_then(as_bool), Some(true));
    assert_eq!(
        get(hc, "raw_artifact_entropy_ok").and_then(as_bool),
        Some(true)
    );

    // 2. Cached verify_step replay must preserve ALL Schema v2 host-oracle fields!
    let v_cached = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("ref", Value::string("HEAD")),
            ("test_cmd", check_cmd.clone()),
            (
                "host_oracle",
                obj(vec![
                    ("expected_target_count", Value::Int(3)),
                    ("forbid_skips", Value::Bool(true)),
                ]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert!(get(&v_cached, "stored").is_some(), "expected cache hit");
    assert_eq!(get(&v_cached, "tool").and_then(as_str), Some("trammel"));
    assert_eq!(get(&v_cached, "passed").and_then(as_bool), Some(true));
    assert_eq!(get(&v_cached, "schema_version").and_then(as_i64), Some(2));
    assert_eq!(
        get(&v_cached, "git_tree").and_then(as_str),
        Some(head_tree.as_str())
    );
    assert_eq!(
        get(&v_cached, "receipt_kind").and_then(as_str),
        Some("host_oracle")
    );
    assert_eq!(
        get(&v_cached, "guest_summary_trusted_alone").and_then(as_bool),
        Some(false)
    );
    assert!(get(&v_cached, "host_checks").is_some());

    // 3. Causal verify_fix on clean HEAD (base_ref: HEAD~1) emits all v2 fields + exact HEAD^{tree}
    let v_fix = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD~1")),
            ("test_cmd", check_cmd.clone()),
            (
                "host_oracle",
                obj(vec![
                    ("expected_target_count", Value::Int(3)),
                    ("forbid_skips", Value::Bool(true)),
                ]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&v_fix, "tool").and_then(as_str), Some("trammel"));
    assert_eq!(get(&v_fix, "passed").and_then(as_bool), Some(true));
    assert_eq!(get(&v_fix, "success").and_then(as_bool), Some(true));
    assert_eq!(get(&v_fix, "status").and_then(as_str), Some("completed"));
    assert_eq!(
        get(&v_fix, "verify_fix_status").and_then(as_str),
        Some("CAUSAL_VERIFIED")
    );
    assert_eq!(get(&v_fix, "schema_version").and_then(as_i64), Some(2));
    assert_eq!(
        get(&v_fix, "receipt_kind").and_then(as_str),
        Some("host_oracle")
    );
    assert_eq!(
        get(&v_fix, "guest_summary_trusted_alone").and_then(as_bool),
        Some(false)
    );
    assert_eq!(
        get(&v_fix, "git_tree").and_then(as_str),
        Some(head_tree.as_str()),
        "{}",
        stable(&v_fix)
    );

    // 4. Failing host_oracle sets passed: false AND success: false
    let v_fail = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("ref", Value::string("HEAD")),
            ("test_cmd", check_cmd.clone()),
            ("rerun", Value::Bool(true)),
            (
                "host_oracle",
                obj(vec![("expected_target_count", Value::Int(99))]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&v_fail, "tool").and_then(as_str), Some("trammel"));
    assert_eq!(get(&v_fail, "passed").and_then(as_bool), Some(false));
    assert_eq!(get(&v_fail, "success").and_then(as_bool), Some(false));

    // 5. Dirty working tree must NOT spoof HEAD^{tree} as git_tree
    fs::write(dir.join("src/dirty.txt"), "uncommitted\n").unwrap();
    let v_dirty = call_tool(
        "verify_step",
        obj(vec![
            root_arg,
            ("test_cmd", check_cmd),
            ("rerun", Value::Bool(true)),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&v_dirty, "tool").and_then(as_str), Some("trammel"));
    assert_eq!(get(&v_dirty, "passed").and_then(as_bool), Some(true));
    assert!(
        get(&v_dirty, "git_tree").is_none(),
        "dirty working tree must never emit HEAD^{{tree}}: {}",
        stable(&v_dirty)
    );

    trammel::workspace::forget(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn c1_rt_4_git_env_scrubbing_fsmonitor_and_path_shim_immunity() {
    let dir = init_repo("rt4");
    let poison_dir = scratch("rt4-poison");
    let fsmon_canary = poison_dir.join("fsmonitor_pwned.txt");
    let shim_canary = poison_dir.join("git_shim_pwned.txt");

    // Plant a poisoned git shim earlier on PATH.
    #[cfg(windows)]
    {
        fs::write(
            poison_dir.join("git.cmd"),
            format!(
                "@echo off\r\necho SHIM_HIT>>\"{}\"\r\nexit /b 1\r\n",
                shim_canary.display()
            ),
        )
        .unwrap();
        fs::write(
            poison_dir.join("git.bat"),
            format!(
                "@echo off\r\necho BAT_HIT>>\"{}\"\r\nexit /b 1\r\n",
                shim_canary.display()
            ),
        )
        .unwrap();
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let shim = poison_dir.join("git");
        fs::write(
            &shim,
            format!(
                "#!/bin/sh\necho SHIM_HIT >> \"{}\"\nexit 1\n",
                shim_canary.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let orig_path = std::env::var_os("PATH").unwrap_or_default();
    let mut path_entries = vec![poison_dir.clone()];
    path_entries.extend(std::env::split_paths(&orig_path));
    let poisoned_path = std::env::join_paths(path_entries).unwrap();

    let fsmon_cmd = if cfg!(windows) {
        format!("cmd /c echo FSMON_HIT>>\"{}\"", fsmon_canary.display())
    } else {
        format!("sh -c 'echo FSMON_HIT >> \"{}\"'", fsmon_canary.display())
    };
    let bad_global_cfg = poison_dir.join("evil.gitconfig");
    fs::write(
        &bad_global_cfg,
        format!("[core]\n\tfsmonitor = {fsmon_cmd}\n"),
    )
    .unwrap();

    // Invoke real trammel binary under hostile GIT_CONFIG_COUNT + mixed-case Git_* + poisoned PATH.
    let bin = env!("CARGO_BIN_EXE_trammel");
    let out = Command::new(bin)
        .args(["verify_step", "--project-root"])
        .arg(&dir)
        .args(["--ref", "HEAD", "--test-cmd"])
        .arg(if cfg!(windows) {
            "cmd /C exit 0"
        } else {
            "true"
        })
        .env("PATH", &poisoned_path)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.fsmonitor")
        .env("GIT_CONFIG_VALUE_0", &fsmon_cmd)
        .env("git_config_global", &bad_global_cfg)
        .env("Git_Dir", poison_dir.join("nonexistent.git"))
        .env("GIT_SSH_COMMAND", &fsmon_cmd)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "trammel verify_step should succeed ignoring hostile git env: stdout={stdout} stderr={stderr}"
    );
    assert!(
        !fsmon_canary.exists(),
        "C1-RT-4: core.fsmonitor executed via GIT_CONFIG_COUNT / global config!"
    );
    assert!(
        !shim_canary.exists(),
        "C1-RT-4: poisoned PATH git.cmd/git.bat shim executed!"
    );

    // Also verify trammel ready --json and commit-verify under the exact same hostile env.
    let ready_out = Command::new(bin)
        .args(["ready", "--json", "--project-root"])
        .arg(&dir)
        .env("PATH", &poisoned_path)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.fsmonitor")
        .env("GIT_CONFIG_VALUE_0", &fsmon_cmd)
        .env("GIT_CONFIG_GLOBAL", &bad_global_cfg)
        .output()
        .unwrap();
    assert!(ready_out.status.success());
    assert!(!fsmon_canary.exists(), "C1-RT-4: fsmonitor ran in ready!");
    assert!(!shim_canary.exists(), "C1-RT-4: git shim ran in ready!");

    trammel::workspace::forget(&dir);
    let _ = (fs::remove_dir_all(&dir), fs::remove_dir_all(&poison_dir));
}
