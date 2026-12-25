//! v0.3.0 evolution integration tests for Trammel (Part 1a):
//! - Idea 1.8 (Law G7): Schema v2 `host_oracle` receipts preserving `"role": "receipt"`,
//!   fail-closed host checks even when guest emits `{"passed": true}`.
//! - Idea 1.1: Optional `sigillum spec-lock verify` inside `verify_step`.
//! - Idea 1.11: `start_plan` seam handoff coordinates (`seam_handoff_path`, `seam_section_span`).

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use trammel::canon::{as_array, as_bool, as_i64, as_str, get, obj, stable};
use trammel::json::Value;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trammel-v03-ho-{tag}-{}", std::process::id()));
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

fn shell_cmd(windows: &str, unix: &str) -> Value {
    let argv: Vec<&str> = if cfg!(windows) {
        vec!["cmd", "/C", windows]
    } else {
        vec!["sh", "-c", unix]
    };
    Value::Array(argv.into_iter().map(Value::string).collect())
}

#[test]
fn idea_1_8_host_oracle_receipt_v2_fails_closed_despite_guest_pass_and_preserves_role() {
    let dir = init_repo("host-oracle");
    let root_arg = ("project_root", Value::string(dir.display().to_string()));
    let guest_fake_pass = shell_cmd(
        "echo {\"passed\": true}& echo test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured",
        "echo '{\"passed\": true}'; echo 'test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured'",
    );

    // 1. Service DOWN while guest claims passed=true -> MUST fail closed.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_port = listener.local_addr().unwrap().port();
    drop(listener);
    let down_reply = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("test_cmd", guest_fake_pass.clone()),
            ("rerun", Value::Bool(true)),
            (
                "host_oracle",
                obj(vec![
                    (
                        "service_addr",
                        Value::string(format!("127.0.0.1:{dead_port}")),
                    ),
                    ("expected_target_count", Value::Int(2)),
                ]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&down_reply, "success").and_then(as_bool), Some(false));
    assert_eq!(
        get(&down_reply, "receipt_kind").and_then(as_str),
        Some("host_oracle")
    );
    assert_eq!(
        get(&down_reply, "guest_summary_trusted_alone").and_then(as_bool),
        Some(false)
    );
    let hc = get(&down_reply, "host_checks").unwrap();
    assert_eq!(
        get(hc, "service_health_before").and_then(as_str),
        Some("DOWN")
    );

    // Verify stored receipt row preserves `"role": "receipt"` AND Schema v2 fields.
    let store = trammel::store::Store::open_shared(&dir.join(".trammel")).unwrap();
    let row = store.receipts().into_iter().next().unwrap();
    assert_eq!(get(row, "role").and_then(as_str), Some("receipt"));
    let rec = get(row, "receipt").unwrap();
    assert_eq!(get(rec, "schema_version").and_then(as_i64), Some(2));
    assert_eq!(get(rec, "role").and_then(as_str), Some("receipt"));
    assert_eq!(
        get(rec, "receipt_kind").and_then(as_str),
        Some("host_oracle")
    );
    assert_eq!(
        get(rec, "guest_summary_trusted_alone").and_then(as_bool),
        Some(false)
    );
    drop(store);

    // 2. Loopback impostor + zero-entropy blank artifact -> MUST fail closed.
    fs::write(dir.join("blank.bin"), vec![0u8; 64]).unwrap();
    let impostor = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("test_cmd", guest_fake_pass.clone()),
            ("rerun", Value::Bool(true)),
            (
                "host_oracle",
                obj(vec![
                    (
                        "expected_upstream_addr",
                        Value::string("api.upstream.internal:443"),
                    ),
                    ("observed_wire_peer", Value::string("127.0.0.1:8443")),
                    (
                        "artifact_paths",
                        Value::Array(vec![Value::string("blank.bin")]),
                    ),
                ]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&impostor, "success").and_then(as_bool), Some(false));
    let hc2 = get(&impostor, "host_checks").unwrap();
    assert_eq!(
        get(hc2, "wire_provenance").and_then(as_str),
        Some("loopback_impostor_detected")
    );
    assert_eq!(
        get(hc2, "raw_artifact_entropy_ok").and_then(as_bool),
        Some(false)
    );

    // 3. Live listener + verified upstream + high-entropy artifact + matching counts -> PASS.
    let live = TcpListener::bind("127.0.0.1:0").unwrap();
    let live_addr = live.local_addr().unwrap().to_string();
    let good_bytes: Vec<u8> = (0u8..=255u8).collect();
    fs::write(dir.join("render.bin"), &good_bytes).unwrap();
    let ok_reply = call_tool(
        "verify_step",
        obj(vec![
            root_arg,
            ("test_cmd", guest_fake_pass),
            ("rerun", Value::Bool(true)),
            (
                "host_oracle",
                obj(vec![
                    ("service_addr", Value::string(live_addr)),
                    (
                        "expected_upstream_addr",
                        Value::string("api.upstream.internal:443"),
                    ),
                    (
                        "observed_wire_peer",
                        Value::string("api.upstream.internal:443"),
                    ),
                    ("expected_target_count", Value::Int(2)),
                    (
                        "artifact_paths",
                        Value::Array(vec![Value::string("render.bin")]),
                    ),
                ]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    drop(live);
    assert_eq!(
        get(&ok_reply, "success").and_then(as_bool),
        Some(true),
        "{}",
        stable(&ok_reply)
    );
    let hc3 = get(&ok_reply, "host_checks").unwrap();
    assert_eq!(
        get(hc3, "service_health_before").and_then(as_str),
        Some("RUNNING")
    );
    assert_eq!(
        get(hc3, "service_health_after").and_then(as_str),
        Some("RUNNING")
    );
    assert_eq!(
        get(hc3, "wire_provenance").and_then(as_str),
        Some("verified_upstream")
    );
    assert_eq!(
        get(hc3, "raw_artifact_entropy_ok").and_then(as_bool),
        Some(true)
    );

    trammel::workspace::forget(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn idea_1_1_spec_lock_verify_and_idea_1_11_seam_handoff_coordinates() {
    let dir = init_repo("spec-seam");
    let root_arg = ("project_root", Value::string(dir.display().to_string()));
    fs::create_dir_all(dir.join("specs")).unwrap();
    fs::create_dir_all(dir.join(".sigillum")).unwrap();
    let spec_text = "# Spec\nRequirement A\n";
    fs::write(dir.join("specs/core.md"), spec_text).unwrap();
    let c1 = trammel::velum::stamp::hash(spec_text.as_bytes(), trammel::velum::stamp::Scheme::C1)
        .unwrap();
    fs::write(
        dir.join(".sigillum/custom.manifest"),
        format!("# sigillum\n{c1}  specs/core.md\n"),
    )
    .unwrap();

    let pass_cmd = Value::Array(
        trammel::harness::no_op_cmd()
            .into_iter()
            .map(Value::String)
            .collect(),
    );
    let verified = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("test_cmd", pass_cmd.clone()),
            ("spec_lock_verify", Value::Bool(true)),
            (
                "spec_lock_manifest",
                Value::string(".sigillum/custom.manifest"),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&verified, "spec_lock_verified").and_then(as_bool),
        Some(true)
    );
    assert_eq!(get(&verified, "success").and_then(as_bool), Some(true));

    // Mutate spec file -> verify_step MUST fail closed.
    fs::write(dir.join("specs/core.md"), "# Spec\nTampered!\n").unwrap();
    let tampered = call_tool(
        "verify_step",
        obj(vec![
            root_arg.clone(),
            ("test_cmd", pass_cmd),
            ("rerun", Value::Bool(true)),
            ("spec_lock_verify", Value::Bool(true)),
            (
                "spec_lock_manifest",
                Value::string(".sigillum/custom.manifest"),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(
        get(&tampered, "spec_lock_verified").and_then(as_bool),
        Some(false)
    );
    assert_eq!(get(&tampered, "success").and_then(as_bool), Some(false));

    // Idea 1.11: link start_plan steps to .swarmwork/handoffs/<seam>.md coordinates.
    let plan = call_tool(
        "start_plan",
        obj(vec![
            root_arg.clone(),
            ("goal", Value::string("update src/lib.rs per arena seam")),
            ("files", Value::Array(vec![Value::string("src/lib.rs")])),
            (
                "seam_handoff_path",
                Value::string(".swarmwork/handoffs/arena.md"),
            ),
            ("seam_section_span", Value::string("#L10-L42")),
            ("wave", Value::string("wave-2")),
        ]),
        &dir,
    )
    .unwrap();
    let step = &get(&plan, "strategy")
        .and_then(|s| get(s, "steps"))
        .and_then(as_array)
        .unwrap()[0];
    assert_eq!(
        get(step, "seam_handoff_path").and_then(as_str),
        Some(".swarmwork/handoffs/arena.md")
    );
    assert_eq!(
        get(step, "seam_section_span").and_then(as_str),
        Some("#L10-L42")
    );
    let pid = get(&plan, "plan_id").and_then(as_i64).unwrap();
    let got = call_tool(
        "get_plan",
        obj(vec![root_arg, ("plan_id", Value::Int(pid))]),
        &dir,
    )
    .unwrap();
    let persisted = &get(&got, "steps").and_then(as_array).unwrap()[0];
    assert_eq!(
        get(persisted, "seam_handoff_path").and_then(as_str),
        Some(".swarmwork/handoffs/arena.md")
    );
    assert_eq!(
        get(persisted, "seam_section_span").and_then(as_str),
        Some("#L10-L42")
    );

    // Regression (#104 Finding #3): outside-root artifact_paths, wire_capture_path,
    // spec_lock_manifest, and manifest entries must all fail closed.
    let outside_dir = scratch("outside-confinement");
    let outside_artifact = outside_dir.join("secret.bin");
    let outside_wire = outside_dir.join("peer.txt");
    let outside_manifest = outside_dir.join("outside.manifest");
    fs::write(&outside_artifact, (0u8..=255u8).collect::<Vec<u8>>()).unwrap();
    fs::write(&outside_wire, "api.upstream.internal:443\n").unwrap();
    fs::write(&outside_manifest, format!("{c1}  specs/core.md\n")).unwrap();

    let no_op = Value::Array(
        trammel::harness::no_op_cmd()
            .into_iter()
            .map(Value::String)
            .collect(),
    );
    let art_esc = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("test_cmd", no_op.clone()),
            ("rerun", Value::Bool(true)),
            (
                "host_oracle",
                obj(vec![(
                    "artifact_paths",
                    Value::Array(vec![Value::string(outside_artifact.display().to_string())]),
                )]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&art_esc, "success").and_then(as_bool), Some(false));

    let wire_esc = call_tool(
        "verify_step",
        obj(vec![
            ("project_root", Value::string(dir.display().to_string())),
            ("test_cmd", no_op.clone()),
            ("rerun", Value::Bool(true)),
            (
                "host_oracle",
                obj(vec![(
                    "wire_capture_path",
                    Value::string(outside_wire.display().to_string()),
                )]),
            ),
        ]),
        &dir,
    )
    .unwrap();
    assert_eq!(get(&wire_esc, "success").and_then(as_bool), Some(false));
    assert_eq!(
        get(&wire_esc, "host_checks")
            .and_then(|h| get(h, "wire_provenance"))
            .and_then(as_str),
        Some("wire_capture_outside_root")
    );

    let man_esc =
        trammel::spec_lock::verify_spec_lock(&dir, Some(&outside_manifest.display().to_string()));
    assert!(!man_esc.verified);
    assert!(man_esc
        .failures
        .iter()
        .any(|f| f.contains("escapes project_root")));

    let out_spec = outside_dir.join("outside_spec.md");
    fs::write(&out_spec, "# outside\n").unwrap();
    let out_c1 =
        trammel::velum::stamp::hash(b"# outside\n", trammel::velum::stamp::Scheme::C1).unwrap();
    fs::write(
        dir.join(".sigillum/escape_entry.manifest"),
        format!("{out_c1}  ../outside_spec.md\n"),
    )
    .unwrap();
    let entry_esc =
        trammel::spec_lock::verify_spec_lock(&dir, Some(".sigillum/escape_entry.manifest"));
    assert!(!entry_esc.verified);
    assert!(entry_esc
        .failures
        .iter()
        .any(|f| f.contains("escapes project_root")));

    trammel::workspace::forget(&dir);
    let _ = (fs::remove_dir_all(&dir), fs::remove_dir_all(&outside_dir));
}
