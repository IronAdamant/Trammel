//! v0.3.0 evolution integration tests for Trammel (Part 1b):
//! Pass #1 Adversarial QA regressions (`T3`, `T4`): symlinks/junctions and live probe cache bypass.

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use trammel::canon::{as_bool, get, obj, stable};
use trammel::json::Value;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trammel-v03-hoqa-{tag}-{}", std::process::id()));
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

fn call_tool(name: &str, args: Value, dir: &Path) -> Result<Value, trammel::contract::Failure> {
    trammel::tools::call(name, &args, dir, Some(&dir.join(".trammel")), false)
}

#[test]
fn pass1_qa_regressions_t3_t4_symlinks_junctions_and_live_probe_cache_bypass() {
    let dir = init_repo("qa-t3-t4");
    let outside = scratch("qa-t3-outside");
    let good_bytes: Vec<u8> = (0u8..=255u8).collect();
    fs::write(outside.join("outside_artifact.bin"), &good_bytes).unwrap();
    fs::write(
        outside.join("outside_wire.txt"),
        "api.upstream.internal:443\n",
    )
    .unwrap();
    let out_c1 = trammel::velum::stamp::hash(
        b"api.upstream.internal:443\n",
        trammel::velum::stamp::Scheme::C1,
    )
    .unwrap();
    fs::write(
        outside.join("outside.manifest"),
        format!("{out_c1}  junc_escape/outside_wire.txt\n"),
    )
    .unwrap();

    // Create a directory junction (Windows) or symlink (Unix) inside repo pointing outside.
    let junc = dir.join("junc_escape");
    #[cfg(windows)]
    {
        let out = Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &junc.display().to_string(),
                &outside.display().to_string(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "mklink /J failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, &junc).unwrap();
    }

    fs::create_dir_all(dir.join(".sigillum")).unwrap();
    fs::write(
        dir.join(".sigillum/junc_entry.manifest"),
        format!("{out_c1}  junc_escape/outside_wire.txt\n"),
    )
    .unwrap();

    let no_op = Value::Array(
        trammel::harness::no_op_cmd()
            .into_iter()
            .map(Value::String)
            .collect(),
    );
    let root_arg = ("project_root", Value::string(dir.display().to_string()));

    // T3: Workspace::prepare must NOT dereference junctions/symlinks, and all 5 confinement checks fail closed.
    let art = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("test_cmd", no_op.clone()),
            ("rerun", Value::Bool(true)),
            (
                "host_oracle",
                obj(vec![(
                    "artifact_paths",
                    Value::Array(vec![Value::string("junc_escape/outside_artifact.bin")]),
                )]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&art, "success").and_then(as_bool),
        Some(false),
        "T3: junction artifact_paths must fail closed"
    );

    let wire = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("test_cmd", no_op.clone()),
            ("rerun", Value::Bool(true)),
            (
                "host_oracle",
                obj(vec![(
                    "wire_capture_path",
                    Value::string("junc_escape/outside_wire.txt"),
                )]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&wire, "success").and_then(as_bool),
        Some(false),
        "T3: junction wire_capture_path must fail closed"
    );

    let man = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("test_cmd", no_op.clone()),
            ("rerun", Value::Bool(true)),
            ("spec_lock_verify", Value::Bool(true)),
            (
                "spec_lock_manifest",
                Value::string("junc_escape/outside.manifest"),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&man, "success").and_then(as_bool),
        Some(false),
        "T3: junction spec_lock_manifest must fail closed"
    );

    let entry = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("test_cmd", no_op.clone()),
            ("rerun", Value::Bool(true)),
            ("spec_lock_verify", Value::Bool(true)),
            (
                "spec_lock_manifest",
                Value::string(".sigillum/junc_entry.manifest"),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&entry, "success").and_then(as_bool),
        Some(false),
        "T3: manifest entry pointing into junction must fail closed"
    );

    let vf_junc = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("verify_fix", Value::Bool(true)),
            ("test_cmd", no_op.clone()),
            (
                "test_files",
                Value::Array(vec![Value::string("junc_escape/outside_wire.txt")]),
            ),
        ]),
        &dir,
    );
    assert!(
        vf_junc.is_err(),
        "T3: verify_fix test_files traversing junction must be refused"
    );

    // T4: verify_step cache MUST bypass when host_oracle.service_addr is configured,
    //     so closing the socket turns the next verify_step (without rerun=true) to DOWN/false!
    let live = TcpListener::bind("127.0.0.1:0").unwrap();
    let live_addr = live.local_addr().unwrap().to_string();
    let pass_run = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("test_cmd", no_op.clone()),
            (
                "host_oracle",
                obj(vec![("service_addr", Value::string(live_addr.clone()))]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&pass_run, "success").and_then(as_bool), Some(true));
    drop(live);

    let after_down = call_tool(
        "verify_step",
        obj(vec![
            root_arg,
            ("test_cmd", no_op),
            (
                "host_oracle",
                obj(vec![("service_addr", Value::string(live_addr))]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&after_down, "success").and_then(as_bool),
        Some(false),
        "T4: verify_step must NOT return cached RUNNING receipt after service goes DOWN: {}",
        stable(&after_down)
    );
    assert!(
        get(&after_down, "stored").is_none(),
        "T4: live service_addr probe must bypass receipt cache"
    );

    // Clean up junction safely without deleting target contents before removing dir.
    #[cfg(windows)]
    {
        let _ = fs::remove_dir(&junc);
    }
    #[cfg(unix)]
    {
        let _ = fs::remove_file(&junc);
    }
    trammel::workspace::forget(&dir);
    let _ = (fs::remove_dir_all(&dir), fs::remove_dir_all(&outside));
}
