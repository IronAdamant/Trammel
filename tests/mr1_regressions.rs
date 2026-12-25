//! Regression tests for Meta-Adversarial Review #1 (`MR1-5`, `MR1-8`, `MR1-20`) in `Trammel`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use trammel::canon::{as_bool, as_i64, as_str, get, obj};
use trammel::json::{self, Value, MAX_JSON_DEPTH};

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trammel-mr1-{tag}-{}", std::process::id()));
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
    git(&dir, &["config", "core.autocrlf", "false"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join(".gitignore"), ".trammel/\n.swarmwork/\n").unwrap();
    fs::write(dir.join("src/lib.rs"), "pub fn val() -> i32 { 1 }\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "initial"]);
    dir
}

fn trammel_mcp_bin() -> PathBuf {
    let main = PathBuf::from(env!("CARGO_BIN_EXE_trammel"));
    let name = if cfg!(windows) {
        "trammel-mcp.exe"
    } else {
        "trammel-mcp"
    };
    main.parent().unwrap().join(name)
}

fn call_tool(name: &str, args: Value, dir: &Path) -> Result<Value, trammel::contract::Failure> {
    trammel::tools::call(name, &args, dir, Some(&dir.join(".trammel")), false)
}

#[test]
fn mr1_5_deep_json_rejected_without_stack_overflow() {
    assert_eq!(MAX_JSON_DEPTH, 128);

    // Exact ceiling (128) parses cleanly; 129 fails with depth error.
    let ok_arr = format!(
        "{}{}",
        "[".repeat(MAX_JSON_DEPTH),
        "]".repeat(MAX_JSON_DEPTH)
    );
    assert!(json::parse(&ok_arr).is_ok());

    let too_deep_arr = format!(
        "{}{}",
        "[".repeat(MAX_JSON_DEPTH + 1),
        "]".repeat(MAX_JSON_DEPTH + 1)
    );
    let err = json::parse(&too_deep_arr).unwrap_err();
    assert!(err.message.contains("depth"), "{err:?}");

    // Sibling containers must not accumulate depth across siblings.
    let siblings = format!("[{}]", vec!["[]"; 1000].join(","));
    assert!(json::parse(&siblings).is_ok());

    // Adversarial 20,000-deep array and object inputs must return Err cleanly (no stack overflow).
    let deep_arr = "[".repeat(20_000);
    assert!(json::parse(&deep_arr).is_err());

    let deep_obj = format!("{}{}", "{\"a\":".repeat(20_000), "1");
    assert!(json::parse(&deep_obj).is_err());

    // Live trammel-mcp must survive 20,000-deep JSON on stdin and keep serving subsequent calls.
    let dir = init_repo("deep-json-mcp");
    let mut child = Command::new(trammel_mcp_bin())
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, "{deep_arr}").unwrap();
        writeln!(stdin, "{deep_obj}").unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":7,"method":"ping"}}"#).unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "trammel-mcp crashed on deep JSON: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.matches("-32700").count(), 2, "{stdout}");
    assert!(stdout.contains(r#""id":7"#), "{stdout}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mr1_8_trammel_mcp_handles_help_version_and_rejects_unknown_args() {
    let bin = trammel_mcp_bin();
    let run_with_open_stdin = |args: &[&str]| -> (i32, String, String) {
        let mut child = Command::new(&bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Deliberately keep stdin open to prove trammel-mcp exits before entering stdio loop.
        let _keep_stdin_open = child.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(_status) = child.try_wait().unwrap() {
                drop(_keep_stdin_open);
                let out = child.wait_with_output().unwrap();
                return (
                    out.status.code().unwrap_or(-1),
                    String::from_utf8_lossy(&out.stdout).into_owned(),
                    String::from_utf8_lossy(&out.stderr).into_owned(),
                );
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                panic!("trammel-mcp {args:?} hung waiting on stdin instead of exiting");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    for flag in ["-h", "--help"] {
        let (code, stdout, _stderr) = run_with_open_stdin(&[flag]);
        assert_eq!(code, 0, "trammel-mcp {flag} should exit 0");
        assert!(stdout.contains("Usage: trammel-mcp"), "{stdout}");
    }
    for flag in ["-V", "--version"] {
        let (code, stdout, _stderr) = run_with_open_stdin(&[flag]);
        assert_eq!(code, 0, "trammel-mcp {flag} should exit 0");
        assert!(
            stdout.contains(&format!("trammel-mcp {}", trammel::VERSION)),
            "{stdout}"
        );
    }
    for bad in [
        &["--bogus"][..],
        &["-x"][..],
        &["unexpected"][..],
        &["--help", "--bogus"][..],
    ] {
        let (code, _stdout, stderr) = run_with_open_stdin(bad);
        assert_ne!(code, 0, "trammel-mcp {bad:?} must exit non-zero");
        assert!(stderr.contains("unknown argument"), "{stderr}");
    }
}

#[test]
fn mr1_20_loopback_obfuscations_and_sigillum_write_forbiddance() {
    let spoofed_loopbacks = [
        "[::ffff:127.0.0.1]:8080",
        "http://[::ffff:127.0.0.1]:8080/health",
        "[::ffff:7f00:1]:8080",
        "::ffff:127.0.0.1",
        "[::ffff:0.0.0.0]:8080",
        "[0:0:0:0:0:0:0:1]:8080",
        "0:0:0:0:0:0:0:1",
        "[::]:8080",
        "[::1%25lo]:8080",
        "[64:ff9b::127.0.0.1]:8080",
        "[2002:7f00:1::]:8080",
        "localhost.",
        "localhost.:8080",
        "LOCALHOST.:443",
        "sub.localhost",
        "a.b.localhost.:8080",
        "localhost.localdomain:8080",
        "ip6-localhost:8080",
        "2130706433",
        "2130706433:8080",
        "http://2130706433:8080/api",
        "0x7f000001",
        "0x7f000001:8080",
        "0x7f.0.0.1:8080",
        "0177.0.0.1",
        "0177.0.0.1:8080",
        "017700000001:8080",
        "127.1:8080",
        "0:8080",
        "http://api.upstream.internal@127.0.0.1:8080",
    ];
    for ep in spoofed_loopbacks {
        assert!(
            trammel::compact_io::is_loopback_endpoint(ep),
            "expected loopback detection for {ep:?}"
        );
    }
    for legit in [
        "api.upstream.internal:443",
        "https://api.example.com:443/v1",
        "93.184.216.34:443",
        "[2606:2800:220:1:248:1893:25c8:1946]:443",
    ] {
        assert!(
            !trammel::compact_io::is_loopback_endpoint(legit),
            "legitimate upstream {legit:?} must not be flagged as loopback"
        );
    }

    // End-to-end host_oracle verification catches obfuscated loopback peers (even without expected_upstream_addr).
    let dir = init_repo("mr1-20-e2e");
    let no_op = Value::Array(
        trammel::harness::no_op_cmd()
            .into_iter()
            .map(Value::String)
            .collect(),
    );
    for peer in [
        "[::ffff:127.0.0.1]:8080",
        "[0:0:0:0:0:0:0:1]:8080",
        "localhost.:8080",
        "sub.localhost:8080",
        "2130706433:8080",
        "0x7f000001:8080",
        "0177.0.0.1:8080",
    ] {
        let reply = call_tool(
            "verify_step",
            obj(vec![
                ("project_root", Value::string(dir.display().to_string())),
                ("test_cmd", no_op.clone()),
                ("rerun", Value::Bool(true)),
                (
                    "host_oracle",
                    obj(vec![("observed_wire_peer", Value::string(peer))]),
                ),
            ]),
            &dir,
        )
        .unwrap();
        assert_eq!(
            get(&reply, "success").and_then(as_bool),
            Some(false),
            "host_oracle must fail closed on loopback peer {peer:?}"
        );
        assert_eq!(
            get(&reply, "host_checks")
                .and_then(|h| get(h, "wire_provenance"))
                .and_then(as_str),
            Some("loopback_impostor_detected"),
            "peer={peer:?}"
        );
    }

    // `.sigillum` overwrite protection in both resolve_msg_file and export_plan.
    fs::create_dir_all(dir.join(".sigillum")).unwrap();
    let manifest = dir.join(".sigillum/spec-lock.manifest");
    let sentinel = "# locked-manifest-sentinel\n";
    fs::write(&manifest, sentinel).unwrap();
    fs::write(dir.join("src/lib.rs"), "pub fn val() -> i32 { 2 }\n").unwrap();
    git(&dir, &["add", "src/lib.rs"]);

    let abs_manifest = manifest.display().to_string();
    let bad_targets = [
        ".sigillum/spec-lock.manifest",
        ".sigillum./spec-lock.manifest",
        ".sigillum /allowlist.json",
        ".sigillum:ads/allowlist.json",
        ".SIGILLUM/spec-lock.manifest",
        abs_manifest.as_str(),
    ];

    for bad in bad_targets {
        let msg_res = trammel::commit_gate::verify_commit_phase1(
            &dir,
            &trammel::commit_gate::CommitPhase1Options {
                write_set: vec!["src/lib.rs".into()],
                execute_commit: true,
                gpg_sign: Some(false),
                commit_msg_file: Some(PathBuf::from(bad)),
                commit_message: Some("OVERWRITE_ATTEMPT".into()),
                ..Default::default()
            },
        );
        assert_eq!(
            msg_res.unwrap_err().code,
            "path_outside_root",
            "resolve_msg_file must forbid {bad:?}"
        );
    }

    let plan = call_tool(
        "start_plan",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("goal", Value::string("edit src/lib.rs")),
            ("files", Value::Array(vec![Value::string("src/lib.rs")])),
        ]),
        &dir,
    )
    .unwrap();
    let pid = get(&plan, "plan_id").and_then(as_i64).unwrap();
    for bad in bad_targets {
        let exp_res = call_tool(
            "export_plan",
            obj(vec![
                ("project_root", Value::string(dir.display().to_string())),
                ("plan_id", Value::Int(pid)),
                ("path", Value::string(bad)),
            ]),
            &dir,
        );
        assert_eq!(
            exp_res.unwrap_err().code,
            "path_outside_root",
            "export_plan must forbid {bad:?}"
        );
    }

    assert_eq!(
        fs::read_to_string(&manifest).unwrap(),
        sentinel,
        ".sigillum/spec-lock.manifest must remain completely untouched"
    );

    trammel::workspace::forget(&dir);
    let _ = fs::remove_dir_all(&dir);
}
