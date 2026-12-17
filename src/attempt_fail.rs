//! Recording failed attempt capsules and computing changed/created files.

use crate::canon;
use crate::capsule::{evaluate_stagnation, FailureCapsule};
use crate::contract::Failure;
use crate::json::Value;
use crate::snapshot;
use crate::store::Store;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Stdio;

pub(crate) fn record_fail_attempt(
    args: &Value,
    root: &Path,
    store: &mut Store,
    plan_id: i64,
    step_id: i64,
    declared: &[String],
    prior: &[Value],
) -> Result<Value, Failure> {
    let capsule = FailureCapsule::from_args(args)?;
    let (pre_untracked, pre_hashes) = latest_pre_metadata(prior);
    let in_head = snapshot::git_head_files(root, declared);
    let head_dirty = git_changed_from_head(root, declared);
    let touched_tracked: Vec<String> = declared
        .iter()
        .filter(|rel| {
            in_head.contains(*rel) && (head_dirty.contains(*rel) || !root.join(rel).is_file())
        })
        .cloned()
        .collect();
    let created_untracked: Vec<String> = declared
        .iter()
        .filter(|rel| {
            !in_head.contains(*rel) && root.join(rel).is_file() && !pre_untracked.contains(*rel)
        })
        .cloned()
        .collect();

    let prior_failed = prior
        .iter()
        .filter(|r| canon::get(r, "status").and_then(canon::as_str) == Some("failed"))
        .count();
    let decision = evaluate_stagnation(
        capsule.gen_num,
        prior_failed + 1,
        &capsule.failure_class,
        &capsule.next_role,
        args,
    );
    let yaml = capsule.render_yaml();
    let yaml_lines = yaml.lines().count() as i64;

    let mut rec = canon::obj(vec![
        ("plan_id", Value::Int(plan_id)),
        ("step_id", Value::Int(step_id)),
        ("attempt", Value::string(capsule.attempt.clone())),
        ("phase", Value::string("fail")),
        ("status", Value::string("failed")),
        ("declared_files", str_array(declared)),
        (
            "pre_existing_untracked",
            str_array(&pre_untracked.iter().cloned().collect::<Vec<_>>()),
        ),
        ("touched_tracked", str_array(&touched_tracked)),
        ("created_untracked", str_array(&created_untracked)),
        ("capsule", capsule.value()),
        ("capsule_yaml", Value::string(yaml.clone())),
        ("capsule_lines", Value::Int(yaml_lines)),
        ("stagnation_tripped", Value::Bool(decision.tripped)),
        ("action", Value::string(decision.action)),
        (
            "recommended_next_role",
            Value::string(decision.recommended_next_role),
        ),
    ]);
    if let Some(hashes) = pre_hashes {
        canon::insert(&mut rec, "pre_hashes", hash_map_val(&hashes));
    }
    if !decision.reasons.is_empty() {
        canon::insert(&mut rec, "stagnation_reasons", str_array(&decision.reasons));
    }
    let attempt_id = store.add_attempt(rec);
    store.set_step_field(plan_id, step_id, "last_capsule", capsule.value());
    store.set_step_field(
        plan_id,
        step_id,
        "stagnation_tripped",
        Value::Bool(decision.tripped),
    );
    store.set_step_field(
        plan_id,
        step_id,
        "recommended_next_role",
        Value::string(decision.recommended_next_role),
    );
    if decision.tripped {
        store.set_step_field(plan_id, step_id, "status", Value::string("failed"));
    }

    let mut reply = canon::obj(vec![
        ("attempt_id", Value::Int(attempt_id)),
        ("plan_id", Value::Int(plan_id)),
        ("step_id", Value::Int(step_id)),
        ("attempt", Value::string(capsule.attempt.clone())),
        ("phase", Value::string("fail")),
        ("status", Value::string("failed")),
        ("capsule", capsule.value()),
        ("capsule_yaml", Value::string(yaml)),
        ("capsule_lines", Value::Int(yaml_lines)),
        ("declared_files", str_array(declared)),
        ("touched_tracked", str_array(&touched_tracked)),
        ("created_untracked", str_array(&created_untracked)),
        ("stagnation_evaluated", Value::Bool(decision.evaluated)),
        ("stagnation_tripped", Value::Bool(decision.tripped)),
        ("action", Value::string(decision.action)),
        (
            "recommended_next_role",
            Value::string(decision.recommended_next_role),
        ),
    ]);
    if !decision.reasons.is_empty() {
        canon::insert(
            &mut reply,
            "stagnation_reasons",
            str_array(&decision.reasons),
        );
    }
    Ok(reply)
}

fn latest_pre_metadata(prior: &[Value]) -> (BTreeSet<String>, Option<BTreeMap<String, String>>) {
    let Some(row) = prior.iter().rev().find(|r| {
        canon::get(r, "pre_hashes").is_some() || canon::get(r, "pre_existing_untracked").is_some()
    }) else {
        return (BTreeSet::new(), None);
    };
    let untracked: BTreeSet<String> = canon::get(row, "pre_existing_untracked")
        .and_then(canon::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(canon::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let hashes = canon::get(row, "pre_hashes").and_then(|v| match v {
        Value::Object(pairs) => {
            let mut map = BTreeMap::new();
            for (k, val) in pairs {
                if let Some(s) = canon::as_str(val) {
                    map.insert(k.clone(), s.to_string());
                }
            }
            Some(map)
        }
        _ => None,
    });
    (untracked, hashes)
}

fn git_changed_from_head(root: &Path, scope: &[String]) -> BTreeSet<String> {
    let mut out_set = BTreeSet::new();
    for extra in [
        ["diff", "--name-only", "-z", "HEAD", "--"].as_slice(),
        ["diff", "--cached", "--name-only", "-z", "HEAD", "--"].as_slice(),
    ] {
        let mut cmd = crate::gitref::git_cmd(root);
        cmd.args(extra);
        for rel in scope {
            cmd.arg(rel);
        }
        if let Ok(out) = cmd.stderr(Stdio::null()).output() {
            if out.status.success() {
                for p in String::from_utf8_lossy(&out.stdout)
                    .split('\0')
                    .filter(|s| !s.is_empty())
                {
                    out_set.insert(crate::walk::norm_slash(p));
                }
            }
        }
    }
    out_set
}

pub(crate) fn str_array(items: &[String]) -> Value {
    Value::Array(items.iter().cloned().map(Value::String).collect())
}

pub(crate) fn hash_map_val(map: &BTreeMap<String, String>) -> Value {
    Value::Object(
        map.iter()
            .map(|(k, v)| (k.clone(), Value::string(v.clone())))
            .collect(),
    )
}
