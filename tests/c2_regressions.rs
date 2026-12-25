//! Combined Suite #2 regression tests for Trammel (`C2-E2E-2`, `C2-CB-1`, `C2-CB-7`, `C2-E2E-1`).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use trammel::canon::{as_bool, as_i64, as_str, get, obj, stable};
use trammel::git_meta::{parse_git_config_autocrlf, repo_identity, resolve_windows_autocrlf};
use trammel::json::{self, Value};
use trammel::mcp_frame::{extract_primitive_id, is_valid_rpc_id};
use trammel::spec_lock::verify_spec_lock_with_signers;
use trammel::trust_exec::{trusted_sigillum_bin, trusted_ssh_keygen_bin, SPEC_LOCK_NAMESPACE};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn scratch(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("trammel-c2-{tag}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn trammel_mcp_bin() -> PathBuf {
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_trammel"));
    let name = if cfg!(windows) {
        "trammel-mcp.exe"
    } else {
        "trammel-mcp"
    };
    bin.parent().unwrap().join(name)
}

fn gb(v: &Value, k: &str) -> Option<bool> {
    get(v, k).and_then(as_bool)
}
fn err_code(v: &Value) -> Option<i64> {
    get(v, "error")
        .and_then(|e| get(e, "code"))
        .and_then(as_i64)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["--no-optional-locks", "-C"])
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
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

fn shell_cmd(windows: &str, unix: &str) -> Value {
    let argv: &[&str] = if cfg!(windows) {
        &["cmd", "/C", windows]
    } else {
        &["sh", "-c", unix]
    };
    Value::Array(argv.iter().copied().map(Value::string).collect())
}

fn call_tool(name: &str, args: Value, dir: &Path) -> Result<Value, trammel::contract::Failure> {
    trammel::tools::call(name, &args, dir, Some(&dir.join(".trammel")), false)
}

fn plant_forged_sigillum(poison: &Path) {
    #[cfg(windows)]
    {
        let src_exe = [
            Path::new(r"C:\Program Files\Git\usr\bin\echo.exe"),
            Path::new(r"C:\Windows\System32\whoami.exe"),
        ]
        .into_iter()
        .find(|p| p.is_file())
        .expect("native Windows exit-0 exe available");
        fs::copy(src_exe, poison.join("sigillum.exe")).unwrap();
        fs::copy(src_exe, poison.join("ssh-keygen.exe")).unwrap();
        fs::write(
            poison.join("sigillum.cmd"),
            "@echo {\"status\":\"ok\",\"valid\":true}\r\n@exit /b 0\r\n",
        )
        .unwrap();
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let p = poison.join("sigillum");
        fs::write(
            &p,
            "#!/bin/sh\necho '{\"status\":\"ok\",\"valid\":true,\"locked_count\":1,\"violations\":[]}'\nexit 0\n",
        )
        .unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn c2_e2e_2_spec_lock_verify_in_scratch_workspace_with_repo_id_and_signed_manifest() {
    let (dir, poison) = (scratch("e2e2"), scratch("e2e2-poison"));
    plant_forged_sigillum(&poison);
    git(&dir, &["init", "-q"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    for sub in ["docs", "src", ".sigillum"] {
        fs::create_dir_all(dir.join(sub)).unwrap();
    }
    fs::write(dir.join(".gitignore"), ".trammel/\n.swarmwork/\n").unwrap();
    let spec_body = "# Product Spec\nInvariant A: never drift.\n";
    fs::write(dir.join("docs/spec.md"), spec_body).unwrap();
    fs::write(dir.join("src/val.txt"), "broken\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "base broken"]);
    let root_oid = git(&dir, &["rev-list", "--max-parents=0", "HEAD"]);
    let expected_repo_id = format!("git-root:{root_oid}");
    assert_eq!(repo_identity(&dir), expected_repo_id);

    let c1 = trammel::velum::stamp::hash(spec_body.as_bytes(), trammel::velum::stamp::Scheme::C1)
        .unwrap();
    let manifest_txt = format!(
        "# sigillum-spec-lock-v1\n# signers-namespace: {SPEC_LOCK_NAMESPACE}\n# repo-id: {expected_repo_id}\n{c1}  docs/spec.md\n"
    );
    fs::write(dir.join(".sigillum/spec-lock.manifest"), &manifest_txt).unwrap();
    fs::write(dir.join("src/fixed.flag"), "fixed\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "lock spec and fix"]);

    if let Some(sig_bin) = trusted_sigillum_bin() {
        assert!(!sig_bin.starts_with(&poison));
        let out = Command::new(&sig_bin)
            .args(["spec-lock", "verify", "--json", "--project-root"])
            .arg(&dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "real sigillum parity: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let check_cmd = shell_cmd(
        "if exist src\\fixed.flag (echo test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured) else (echo test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured& exit /b 1)",
        "if [ -f src/fixed.flag ]; then echo 'test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured'; else echo 'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured'; exit 1; fi",
    );
    let root_arg = ("project_root", Value::string(dir.display().to_string()));

    // 1. verify_step(ref="HEAD", spec_lock_verify=true) PASSES inside non-git ws_tree!
    let v_step = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("ref", Value::string("HEAD")),
            ("test_cmd", check_cmd.clone()),
            ("spec_lock_verify", Value::Bool(true)),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        (gb(&v_step, "success"), gb(&v_step, "spec_lock_verified")),
        (Some(true), Some(true)),
        "{}",
        stable(&v_step)
    );

    // 2. verify_fix(base_ref="HEAD~1", spec_lock_verify=true) PASSES!
    let v_fix = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("verify_fix", Value::Bool(true)),
            ("base_ref", Value::string("HEAD~1")),
            ("test_cmd", check_cmd.clone()),
            ("spec_lock_verify", Value::Bool(true)),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        (
            gb(&v_fix, "success"),
            gb(&v_fix, "spec_lock_verified"),
            get(&v_fix, "verify_fix_status").and_then(as_str)
        ),
        (Some(true), Some(true), Some("CAUSAL_VERIFIED")),
        "{}",
        stable(&v_fix)
    );

    // 3. Linked worktree shares git-root: identity and passes spec_lock_verify=true!
    let wt_dir = scratch("e2e2-wt");
    let _ = fs::remove_dir_all(&wt_dir);
    let wt_s = wt_dir.to_str().unwrap();
    git(&dir, &["worktree", "add", "--detach", wt_s, "HEAD"]);
    assert_eq!(repo_identity(&wt_dir), expected_repo_id);
    let v_wt = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(wt_s)),
            ("ref", Value::string("HEAD")),
            ("test_cmd", check_cmd.clone()),
            ("spec_lock_verify", Value::Bool(true)),
        ]),
        &wt_dir,
    )
    .unwrap();
    assert_eq!(
        (gb(&v_wt, "success"), gb(&v_wt, "spec_lock_verified")),
        (Some(true), Some(true))
    );
    trammel::workspace::forget(&wt_dir);
    git(&dir, &["worktree", "remove", "--force", wt_s]);

    // 4. Tampering with locked spec via `edits` FAILS CLOSED in ws_tree!
    let v_tamper = call_tool(
        "verify_step",
        obj(vec![
            root_arg,
            ("ref", Value::string("HEAD")),
            ("test_cmd", check_cmd),
            ("spec_lock_verify", Value::Bool(true)),
            (
                "edits",
                Value::Array(vec![obj(vec![
                    ("path", Value::string("docs/spec.md")),
                    ("content", Value::string("# Tampered\n")),
                ])]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        (
            gb(&v_tamper, "success"),
            gb(&v_tamper, "spec_lock_verified")
        ),
        (Some(false), Some(false))
    );

    // 5. Cross-repo `# repo-id:` mismatch FAILS CLOSED even with poisoned sigillum on PATH!
    let wrong_manifest = format!(
        "# sigillum-spec-lock-v1\n# signers-namespace: {SPEC_LOCK_NAMESPACE}\n# repo-id: git-root:{}\n{c1}  docs/spec.md\n",
        "0".repeat(40)
    );
    fs::write(dir.join(".sigillum/spec-lock.manifest"), &wrong_manifest).unwrap();
    let mut entries = vec![poison.clone()];
    entries.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let poisoned_path = std::env::join_paths(entries).unwrap();
    let cli_out = Command::new(env!("CARGO_BIN_EXE_trammel"))
        .args(["verify_step", "--project-root"])
        .arg(&dir)
        .args(["--spec-lock-verify", "--rerun", "--test-cmd"])
        .arg(if cfg!(windows) {
            "cmd /C exit 0"
        } else {
            "true"
        })
        .env("PATH", &poisoned_path)
        .output()
        .unwrap();
    let cli_json = json::parse(String::from_utf8_lossy(&cli_out.stdout).trim()).unwrap();
    let res_obj = get(&cli_json, "result").unwrap_or(&cli_json);
    assert_eq!(
        gb(res_obj, "spec_lock_verified"),
        Some(false),
        "{}",
        stable(&cli_json)
    );
    assert!(
        stable(res_obj).contains("repo-id mismatch"),
        "{}",
        stable(res_obj)
    );

    // 6. Signed `.sigillum/spec-lock.manifest.sig` verified via trusted sigillum / ssh-keygen.
    fs::write(dir.join(".sigillum/spec-lock.manifest"), &manifest_txt).unwrap();
    if let Some(ssh_bin) = trusted_ssh_keygen_bin() {
        let key = poison.join("spec_key");
        assert!(Command::new(&ssh_bin)
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key)
            .args(["-C", "spec@t"])
            .status()
            .unwrap()
            .success());
        let signers = poison.join("allowed_signers");
        let pub_k = fs::read_to_string(poison.join("spec_key.pub")).unwrap();
        fs::write(&signers, format!("spec@t {pub_k}")).unwrap();
        let man_path = dir.join(".sigillum/spec-lock.manifest");
        let _ = fs::remove_file(dir.join(".sigillum/spec-lock.manifest.sig"));
        assert!(Command::new(&ssh_bin)
            .args(["-Y", "sign", "-f"])
            .arg(&key)
            .args(["-n", SPEC_LOCK_NAMESPACE])
            .arg(&man_path)
            .stdin(Stdio::null())
            .status()
            .unwrap()
            .success());
        let ok_rep = verify_spec_lock_with_signers(&dir, &dir, None, Some(&signers));
        assert!(ok_rep.verified, "valid .sig: {:?}", ok_rep.failures);
        fs::write(dir.join(".sigillum/spec-lock.manifest.sig"), "FORGED\n").unwrap();
        assert!(!verify_spec_lock_with_signers(&dir, &dir, None, Some(&signers)).verified);
    }
    trammel::workspace::forget(&dir);
    let _ = (fs::remove_dir_all(&dir), fs::remove_dir_all(&poison));
}

#[test]
fn c2_cb_1_and_cb_7_mcp_oversized_id_and_non_primitive_id_rejection() {
    assert_eq!(
        extract_primitive_id(br#"{"jsonrpc":"2.0","id":42,"method":"tools/call","params":{"x":"A"#),
        Some(Value::Int(42))
    );
    assert_eq!(
        extract_primitive_id(br#"{"jsonrpc":"2.0","params":{"id":999},"id":"req-7","big":"AAA"#),
        Some(Value::string("req-7"))
    );
    assert_eq!(
        extract_primitive_id(br#"{"\u0069d":-5,"x":"AAA"#),
        Some(Value::Int(-5))
    );
    for bad in [
        &br#"{"jsonrpc":"2.0","id":{"obj":1},"params":{}"#[..],
        br#"{"jsonrpc":"2.0","id":[1,2],"params":{}"#,
        br#"{"jsonrpc":"2.0","id":true,"params":{}"#,
        br#"{"jsonrpc":"2.0","id":1e309,"params":{}"#,
        br#"{"id":12345"#,
        &[0xff, 0xfe, b'{'],
    ] {
        assert_eq!(extract_primitive_id(bad), None);
    }
    assert!(
        is_valid_rpc_id(&Value::Int(1))
            && is_valid_rpc_id(&Value::string("a"))
            && is_valid_rpc_id(&Value::Null)
    );
    assert!(
        !is_valid_rpc_id(&obj(vec![("obj", Value::Int(1))]))
            && !is_valid_rpc_id(&Value::Array(vec![Value::Int(1)]))
            && !is_valid_rpc_id(&Value::Bool(true))
    );

    let dir = scratch("mcp-cb");
    let mut child = Command::new(trammel_mcp_bin())
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        let big = "A".repeat(4 * 1024 * 1024 + 64);
        let reqs = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#.to_string(),
            format!(r#"{{"jsonrpc":"2.0","id":42,"method":"tools/call","params":{{"name":"status","arguments":{{"blob":"{big}"}}}}}}"#),
            format!(r#"{{"jsonrpc":"2.0","id":"big-str","method":"tools/call","params":{{"name":"status","arguments":{{"blob":"{big}"}}}}}}"#),
            format!(r#"{{"jsonrpc":"2.0","id":{{"obj":1}},"method":"tools/call","params":{{"name":"status","arguments":{{"blob":"{big}"}}}}}}"#),
            r#"{"jsonrpc":"2.0","id":{"obj":1},"method":"tools/list","params":{}}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":[1,2],"method":"tools/list","params":{}}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":true,"method":"tools/list","params":{}}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":99,"method":"ping","params":{}}"#.to_string(),
        ];
        for r in &reqs {
            writeln!(stdin, "{r}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let replies: Vec<Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| json::parse(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 8, "{stdout}");
    assert_eq!(get(&replies[0], "id").and_then(as_i64), Some(1));
    assert!(get(&replies[0], "result").is_some());
    assert_eq!(
        (
            get(&replies[1], "id").and_then(as_i64),
            err_code(&replies[1])
        ),
        (Some(42), Some(-32600))
    );
    assert_eq!(
        (
            get(&replies[2], "id").and_then(as_str),
            err_code(&replies[2])
        ),
        (Some("big-str"), Some(-32600))
    );
    for (idx, rep) in replies.iter().enumerate().take(7).skip(3) {
        assert_eq!(
            (get(rep, "id"), err_code(rep), get(rep, "result").is_none()),
            (Some(&Value::Null), Some(-32600), true),
            "reply[{idx}]: {}",
            stable(rep)
        );
    }
    assert_eq!(get(&replies[7], "id").and_then(as_i64), Some(99));
    assert!(get(&replies[7], "result").is_some());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn c2_e2e_1_pure_rust_windows_autocrlf_and_local_config_precedence() {
    assert_eq!(
        parse_git_config_autocrlf("[core]\n\tautocrlf = true\n"),
        Some("true")
    );
    assert_eq!(
        parse_git_config_autocrlf("[core]\n\tautocrlf = true\n\tautocrlf = false\n"),
        Some("false")
    );
    assert_eq!(
        parse_git_config_autocrlf("[core]\n\tautocrlf = \"input\" ; comment\n"),
        Some("input")
    );
    let td = scratch("e2e1");
    let fake_git = td.join("FakeGit");
    let (cmd_bin, mingw_bin) = (
        fake_git.join("cmd/git.exe"),
        fake_git.join("mingw64/bin/git.exe"),
    );
    for p in [&cmd_bin, &mingw_bin] {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"").unwrap();
    }
    fs::create_dir_all(fake_git.join("etc")).unwrap();
    fs::write(
        fake_git.join("etc/gitconfig"),
        "[core]\n\tautocrlf = true\n",
    )
    .unwrap();

    let (r_def, r_false) = (td.join("r_def"), td.join("r_false"));
    fs::create_dir_all(r_def.join(".git")).unwrap();
    fs::write(r_def.join(".git/config"), "[core]\n\tbare = false\n").unwrap();
    assert_eq!(resolve_windows_autocrlf(&cmd_bin, &r_def), Some("true"));
    assert_eq!(resolve_windows_autocrlf(&mingw_bin, &r_def), Some("true"));

    fs::create_dir_all(r_false.join(".git")).unwrap();
    fs::write(r_false.join(".git/config"), "[core]\n\tautocrlf = false\n").unwrap();
    assert_eq!(resolve_windows_autocrlf(&cmd_bin, &r_false), None);

    let (wt, wt_gd) = (td.join("wt"), r_false.join(".git/worktrees/w1"));
    fs::create_dir_all(&wt).unwrap();
    fs::create_dir_all(&wt_gd).unwrap();
    fs::write(wt_gd.join("commondir"), "../..\n").unwrap();
    fs::write(wt.join(".git"), format!("gitdir: {}\n", wt_gd.display())).unwrap();
    assert_eq!(resolve_windows_autocrlf(&cmd_bin, &wt), None);

    #[cfg(windows)]
    {
        let r_live = td.join("r_live");
        fs::create_dir_all(&r_live).unwrap();
        git(&r_live, &["init", "-q"]);
        git(&r_live, &["config", "commit.gpgsign", "false"]);
        fs::write(r_live.join("a.txt"), "hello\nworld\n").unwrap();
        git(&r_live, &["add", "a.txt"]);
        git(&r_live, &["commit", "-q", "-m", "init"]);
        let head_tree = git(&r_live, &["rev-parse", "HEAD^{tree}"]).to_ascii_lowercase();
        fs::remove_file(r_live.join("a.txt")).unwrap();
        git(&r_live, &["checkout", "--", "."]);
        if resolve_windows_autocrlf(Path::new(r"C:\Program Files\Git\cmd\git.exe"), &r_live)
            == Some("true")
        {
            assert_eq!(
                fs::read(r_live.join("a.txt")).unwrap(),
                b"hello\r\nworld\r\n"
            );
            assert!(!trammel::gitref::worktree_state(&r_live).dirty);
            assert_eq!(
                trammel::receipts::tree(&r_live, None, &[])
                    .git_tree
                    .as_deref(),
                Some(head_tree.as_str())
            );
            git(&r_live, &["config", "core.autocrlf", "false"]);
            fs::write(r_live.join("a.txt"), "hello\r\nworld\r\n").unwrap();
            assert!(trammel::gitref::worktree_state(&r_live).dirty);
            assert!(trammel::receipts::tree(&r_live, None, &[])
                .git_tree
                .is_none());
        }
    }
    let _ = fs::remove_dir_all(&td);
}
