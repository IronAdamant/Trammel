//! `trammel ready`: can Trammel answer for this project right now?
//!
//! Trammel builds no index: planning reads the tree when asked and verify
//! runs in a copy, so it is ready whenever its store can be read. The answer
//! reads the store file once (no tree walk, no lock: a writer holding the
//! lock for a long verify must not make readiness wait).

use crate::canon;
use crate::json::Value;
use crate::velum::health::HealthState;
use std::path::Path;

/// The one-line answer (C1 shape) enriched with the shared 5-state `health`
/// vocabulary (`UNINDEXED | INDEXING | READY_EMPTY | READY | ERROR`).
pub fn report(root: &Path, store_dir: &Path, legacy: Option<&Path>) -> Value {
    report_checked(root, store_dir, legacy, false)
}

/// Print a `trammel ready` report as JSON or human text and return whether ready.
pub fn print_report(answer: &Value, as_json: bool) -> bool {
    if as_json {
        println!("{}", canon::stable(answer));
    } else {
        let text = |k: &str| canon::get(answer, k).and_then(canon::as_str).unwrap_or("");
        println!("{}", text("summary"));
        let fix = text("fix");
        if !fix.is_empty() {
            println!("fix: {fix}");
        }
    }
    canon::get(answer, "ready").and_then(canon::as_bool) == Some(true)
}

/// Readiness report enforcing `$HOME`/filesystem-root refusal unless
/// `allow_home_root` is true.
pub fn report_checked(
    root: &Path,
    store_dir: &Path,
    legacy: Option<&Path>,
    allow_home_root: bool,
) -> Value {
    let answer =
        |ready: bool, state: &str, health: HealthState, summary: String, fix: Option<String>| {
            canon::obj(vec![
                ("tool", Value::string("trammel")),
                ("version", Value::string(crate::VERSION)),
                ("ready", Value::Bool(ready)),
                ("state", Value::string(state)),
                ("health", Value::string(health.as_str())),
                ("project_root", Value::string(root.display().to_string())),
                ("summary", Value::string(summary)),
                ("fix", fix.map(Value::String).unwrap_or(Value::Null)),
            ])
        };
    if let Err(err) = crate::velum::root::validate_root_path(root, allow_home_root) {
        return answer(
            false,
            "error",
            HealthState::Error,
            err.to_string(),
            Some("Pass --project-root <repo> (or --allow-home-root if intentional)".into()),
        );
    }
    let file = store_dir.join("store");
    if !file.is_file() {
        if let Some(db) = legacy {
            return answer(false, "stale", HealthState::Error, format!("a Trammel 3.x database ({}) holds this project's plans; 4.x reads them after migrating", db.display()), Some(format!("trammel migrate --from {}", db.display())));
        }
        let journal = store_dir.join("journal").is_file();
        let what = if journal {
            "a journal but no snapshot yet"
        } else {
            "no store yet"
        };
        return answer(
            true,
            "missing",
            HealthState::ReadyEmpty,
            format!(
                "{what}; the first plan or verify_step creates it at {}. Nothing to build",
                short(root, store_dir)
            ),
            None,
        );
    }
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(err) => {
            return answer(
                false,
                "damaged",
                HealthState::Error,
                format!("the store at {} cannot be read: {err}", file.display()),
                Some(format!("check the permissions of {}", file.display())),
            )
        }
    };
    let doc = match crate::json::parse(&text) {
        Ok(doc) if crate::store::validate_store_doc(&doc).is_ok() => doc,
        _ => {
            return answer(
                false,
                "damaged",
                HealthState::Error,
                format!(
                    "the store at {} is not a Trammel store (it does not parse)",
                    file.display()
                ),
                Some(format!(
                    "move {} aside; the next write starts a new store",
                    file.display()
                )),
            )
        }
    };
    let rows = |name: &str| {
        canon::get(&doc, name)
            .and_then(canon::as_array)
            .map(|a| a.to_vec())
            .unwrap_or_default()
    };
    let plans = rows("plans");
    let receipt_plan = plans
        .iter()
        .find(|p| canon::get(p, "kind").and_then(canon::as_str) == Some("receipts"))
        .and_then(|p| canon::get(p, "id").and_then(canon::as_i64));
    let open = plans
        .iter()
        .filter(|p| receipt_plan != canon::get(p, "id").and_then(canon::as_i64))
        .filter(|p| {
            matches!(
                canon::get(p, "status").and_then(canon::as_str),
                Some("pending" | "running")
            )
        })
        .count();
    let steps = rows("steps");
    let receipts: Vec<&Value> = steps
        .iter()
        .filter(|s| {
            receipt_plan.is_some()
                && canon::get(s, "plan_id").and_then(canon::as_i64) == receipt_plan
        })
        .collect();
    let plan_count = plans.len() - usize::from(receipt_plan.is_some());
    let last = receipts
        .last()
        .and_then(|r| {
            let v = canon::get(r, "verification")?;
            let at = canon::get(v, "at").and_then(canon::as_f64)?;
            let passed = canon::get(v, "passed").and_then(canon::as_bool) == Some(true);
            Some(format!(
                " (last {} {} ago)",
                if passed { "passed" } else { "failed" },
                crate::receipts::age(crate::receipts::now() - at)
            ))
        })
        .unwrap_or_default();
    let health = if plan_count == 0 && receipts.is_empty() {
        HealthState::ReadyEmpty
    } else {
        HealthState::Ready
    };
    answer(
        true,
        "ready",
        health,
        format!(
            "{plan_count} plan(s), {open} open; {} receipt(s){last}; store {}",
            receipts.len(),
            short(root, store_dir)
        ),
        None,
    )
}

fn short(root: &Path, store_dir: &Path) -> String {
    store_dir
        .strip_prefix(root)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| store_dir.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_ready_and_damaged_stores_answer_in_one_line() {
        let dir = std::env::temp_dir().join(format!("trammel-ready-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join(".trammel");
        let none = report(&dir, &store, None);
        assert_eq!(
            canon::get(&none, "state").and_then(canon::as_str),
            Some("missing")
        );
        assert_eq!(
            canon::get(&none, "ready").and_then(canon::as_bool),
            Some(true)
        );
        assert!(canon::get(&none, "summary")
            .and_then(canon::as_str)
            .unwrap()
            .contains("first plan or verify_step creates it"));
        {
            let mut s = crate::store::Store::open(&store).unwrap();
            s.create_plan("g", &canon::obj(vec![]));
            s.add_receipt(
                "PASS x",
                canon::obj(vec![]),
                canon::obj(vec![
                    ("passed", Value::Bool(true)),
                    ("at", Value::Float(crate::receipts::now())),
                ]),
            );
            s.save().unwrap();
        }
        let ok = report(&dir, &store, None);
        let summary = canon::get(&ok, "summary")
            .and_then(canon::as_str)
            .unwrap()
            .to_string();
        assert_eq!(
            canon::get(&ok, "state").and_then(canon::as_str),
            Some("ready"),
            "{summary}"
        );
        assert!(
            summary.starts_with("1 plan(s), 1 open; 1 receipt(s) (last passed"),
            "{summary}"
        );
        assert!(summary.len() < 160, "{summary}");
        assert!(matches!(canon::get(&ok, "fix"), Some(Value::Null)));
        std::fs::write(store.join("store"), "{not json").unwrap();
        let bad = report(&dir, &store, None);
        assert_eq!(
            canon::get(&bad, "state").and_then(canon::as_str),
            Some("damaged")
        );
        assert_eq!(
            canon::get(&bad, "ready").and_then(canon::as_bool),
            Some(false)
        );
        assert!(canon::get(&bad, "fix").and_then(canon::as_str).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
