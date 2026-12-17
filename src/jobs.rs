//! Background verify runs for the MCP server. `verify_step` blocks until its
//! run ends; with `waitSeconds` (or `background: true`, which is
//! `waitSeconds: 0`) it returns early with a `job_id`, and `job_status` waits
//! for that job, by default until it ends. `cancel_job` stops it.
//!
//! Every answer about a job has a top-level `status` (`running`,
//! `completed`, `failed`, `cancelled` or `not_found`) and a one-line
//! `summary`; a failed run says so as plainly as a pass.
//!
//! Jobs live in the server process. A CLI call exits as soon as it answers,
//! so it cannot start one; `enable` is called only by `trammel mcp`. When the
//! server stops, `stop_all` cancels every job and stops its processes.

use crate::harness::{self, VerifyRequest};
use crate::json::Value;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Jobs that may run at once, across all projects.
pub const MAX_RUNNING: usize = 4;
/// Finished jobs kept for `job_status`.
const KEEP_FINISHED: usize = 32;
/// The longest `job_status` waits before answering: as long as a job may run.
pub const MAX_WAIT_S: f64 = harness::MAX_TIMEOUT_S as f64;

struct Job {
    id: String,
    started: Instant,
    timeout_s: u64,
    what: String,
    cancel: Arc<AtomicBool>,
    result: Option<Value>,
}

static SERVER: AtomicBool = AtomicBool::new(false);

fn jobs() -> &'static Mutex<Vec<Job>> {
    static JOBS: OnceLock<Mutex<Vec<Job>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Called by the MCP server: from now on jobs can outlive the call.
pub fn enable() {
    SERVER.store(true, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    SERVER.load(Ordering::Relaxed)
}

/// True while fewer than `MAX_RUNNING` jobs run, so a caller can refuse
/// before it prepares a copy.
pub fn has_room() -> bool {
    jobs()
        .lock()
        .map(|all| all.iter().filter(|j| j.result.is_none()).count() < MAX_RUNNING)
        .unwrap_or(false)
}

fn text(value: &Value, key: &str) -> String {
    crate::canon::get(value, key)
        .and_then(crate::canon::as_str)
        .unwrap_or("")
        .to_string()
}

/// Run `work` on its own thread as a job. `cancel` is the flag the work
/// watches (the verify request's). `command` and `tree` describe it in the
/// summary. Err(reason) when too many run.
pub fn start(
    timeout_s: u64,
    command: &str,
    tree: &str,
    cancel: Arc<AtomicBool>,
    work: impl FnOnce() -> Value + Send + 'static,
) -> Result<Value, String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let id = format!("verify-{stamp}-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let what = format!("`{command}` on {tree}");
    {
        let mut all = jobs().lock().map_err(|e| e.to_string())?;
        let running = all.iter().filter(|j| j.result.is_none()).count();
        if running >= MAX_RUNNING {
            return Err(format!("{running} verify jobs are already running"));
        }
        all.push(Job {
            id: id.clone(),
            started: Instant::now(),
            timeout_s,
            what: what.clone(),
            cancel,
            result: None,
        });
    }
    let thread_id = id.clone();
    std::thread::spawn(move || {
        let verdict = work();
        if let Ok(mut all) = jobs().lock() {
            if let Some(job) = all.iter_mut().find(|j| j.id == thread_id) {
                job.result = Some(verdict);
            }
            // Drop the oldest finished jobs beyond the limit.
            while all.iter().filter(|j| j.result.is_some()).count() > KEEP_FINISHED {
                let Some(oldest) = all.iter().position(|j| j.result.is_some()) else {
                    break;
                };
                all.remove(oldest);
            }
        }
    });
    Ok(running(&id, 0.0, timeout_s, &what, false))
}

fn running(id: &str, elapsed: f64, timeout_s: u64, what: &str, cancelling: bool) -> Value {
    let state = if cancelling { "stopping" } else { "running" };
    crate::canon::obj(vec![
        ("job_id", Value::string(id)),
        ("status", Value::string("running")),
        ("summary", Value::string(format!("Verify job {state}: {what}, {elapsed} s of at most {timeout_s} s"))),
        ("elapsed_s", Value::Float(elapsed)),
        ("timeout_s", Value::Int(timeout_s as i64)),
        ("next", Value::string("Call job_status once with this job_id: it waits until the job ends and returns the result. Do not poll")),
    ])
}

/// Start a verify of `request` as a job.
pub fn start_verify(mut request: VerifyRequest) -> Result<Value, String> {
    let cancel = Arc::new(AtomicBool::new(false));
    request.cancel = Some(Arc::clone(&cancel));
    let timeout_s = request.timeout.as_secs();
    let command = request.test_cmd.join(" ");
    start(timeout_s, &command, "the working tree", cancel, move || {
        harness::verify(&request)
    })
}

enum Seen {
    Missing,
    Running(f64, u64, String, bool),
    Done(f64, Value),
}

/// Wait up to `wait_s` for the job to end.
fn wait_for(id: &str, wait_s: f64) -> Seen {
    let deadline = Instant::now() + Duration::from_secs_f64(wait_s.clamp(0.0, MAX_WAIT_S));
    loop {
        let snapshot = jobs().lock().ok().and_then(|all| {
            all.iter().find(|j| j.id == id).map(|j| {
                (
                    j.started.elapsed(),
                    j.timeout_s,
                    j.what.clone(),
                    j.result.clone(),
                    j.cancel.load(Ordering::Relaxed),
                )
            })
        });
        let Some((elapsed, timeout_s, what, result, cancelling)) = snapshot else {
            return Seen::Missing;
        };
        let elapsed = crate::canon::py_round(elapsed.as_secs_f64(), 1);
        if let Some(result) = result {
            return Seen::Done(elapsed, result);
        }
        if Instant::now() >= deadline {
            return Seen::Running(elapsed, timeout_s, what, cancelling);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// For a verify_step that waited: the run's own reply once the job ended
/// within `wait_s` (no `job_id`, nothing left to wait for), else None.
pub fn answer(id: &str, wait_s: f64) -> Option<Value> {
    match wait_for(id, wait_s) {
        Seen::Done(_, result) => Some(result),
        _ => None,
    }
}

/// The job's state, after waiting up to `wait_s` (default: until it ends)
/// for it to finish.
pub fn status(id: &str, wait_s: f64) -> Value {
    match wait_for(id, wait_s) {
        Seen::Missing => crate::canon::obj(vec![
            ("job_id", Value::string(id)),
            ("status", Value::string("not_found")),
            ("summary", Value::string("No such job: job ids last while this MCP server runs, for its 32 most recent finished jobs. Call verify_step again; a run that finished left a receipt, so an unchanged tree answers at once")),
        ]),
        Seen::Running(elapsed, timeout_s, what, cancelling) => running(id, elapsed, timeout_s, &what, cancelling),
        Seen::Done(elapsed, result) => {
            let state = crate::canon::get(&result, "status").and_then(crate::canon::as_str).map(str::to_string)
                .unwrap_or_else(|| crate::receipts::status_of(&result).to_string());
            let summary = match text(&result, "summary") {
                s if s.is_empty() => crate::receipts::summary(&result, "", "the working tree"),
                s => s,
            };
            crate::canon::obj(vec![
                ("job_id", Value::string(id)),
                ("status", Value::string(state)),
                ("summary", Value::string(summary)),
                ("elapsed_s", Value::Float(elapsed)),
                ("result", result),
            ])
        }
    }
}

/// Ask a job to stop. The test command and every process it started are
/// stopped within a few milliseconds.
pub fn cancel(id: &str) -> Value {
    let found = jobs().lock().ok().and_then(|all| {
        all.iter().find(|j| j.id == id).map(|j| {
            j.cancel.store(true, Ordering::Relaxed);
            j.result.is_some()
        })
    });
    let (status, summary) = match found {
        None => ("not_found", "No such job; nothing to stop"),
        Some(true) => ("already_finished", "The job had already ended; job_status returns its result"),
        Some(false) => ("cancel_requested", "Stopping the job and every process it started; job_status returns the cancelled result"),
    };
    crate::canon::obj(vec![
        ("job_id", Value::string(id)),
        ("status", Value::string(status)),
        ("summary", Value::string(summary)),
    ])
}

/// Cancel every running job and wait up to `grace` for them to end, then
/// stop any test command still running. For a server that is shutting down.
pub fn stop_all(grace: Duration) {
    if let Ok(all) = jobs().lock() {
        for job in all.iter().filter(|j| j.result.is_none()) {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
    let until = Instant::now() + grace;
    while Instant::now() < until
        && jobs()
            .lock()
            .map(|all| all.iter().any(|j| j.result.is_none()))
            .unwrap_or(false)
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    crate::killtree::stop_all();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
        crate::canon::get(value, key).and_then(crate::canon::as_str)
    }

    #[test]
    fn a_job_returns_at_once_and_its_result_comes_from_job_status() {
        let dir = std::env::temp_dir().join(format!("trammel-jobs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let started = start_verify(VerifyRequest::new(
            dir.clone(),
            harness::no_op_cmd(),
            Duration::from_secs(30),
        ))
        .unwrap();
        let id = field(&started, "job_id").unwrap().to_string();
        assert_eq!(field(&started, "status"), Some("running"));
        assert!(field(&started, "summary")
            .unwrap()
            .starts_with("Verify job running"));
        // The default wait is "until it ends".
        let done = status(&id, MAX_WAIT_S);
        assert_eq!(
            field(&done, "status"),
            Some("completed"),
            "{}",
            crate::canon::stable(&done)
        );
        assert!(
            field(&done, "summary").unwrap().starts_with("PASS"),
            "{}",
            crate::canon::stable(&done)
        );
        let result = crate::canon::get(&done, "result").unwrap();
        assert_eq!(
            crate::canon::get(result, "success").and_then(crate::canon::as_bool),
            Some(true)
        );
        assert_eq!(field(&cancel(&id), "status"), Some("already_finished"));
        assert_eq!(
            field(&status("verify-nope", 0.0), "status"),
            Some("not_found")
        );
        // A failing command: as loud as a pass.
        let failing: Vec<String> = if cfg!(windows) {
            vec!["cmd".into(), "/C".into(), "exit 3".into()]
        } else {
            vec!["sh".into(), "-c".into(), "exit 3".into()]
        };
        let started = start_verify(VerifyRequest::new(
            dir.clone(),
            failing,
            Duration::from_secs(30),
        ))
        .unwrap();
        let done = status(field(&started, "job_id").unwrap(), MAX_WAIT_S);
        assert_eq!(
            field(&done, "status"),
            Some("failed"),
            "{}",
            crate::canon::stable(&done)
        );
        assert!(
            field(&done, "summary").unwrap().starts_with("FAIL"),
            "{}",
            crate::canon::stable(&done)
        );
        // A slow job: no answer yet without waiting, then cancelled.
        let slow: Vec<String> = if cfg!(windows) {
            vec![
                "powershell".into(),
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                "Start-Sleep -Seconds 30".into(),
            ]
        } else {
            vec!["sh".into(), "-c".into(), "sleep 30".into()]
        };
        let started = start_verify(VerifyRequest::new(
            dir.clone(),
            slow,
            Duration::from_secs(60),
        ))
        .unwrap();
        let id = field(&started, "job_id").unwrap().to_string();
        let now = status(&id, 0.2);
        assert_eq!(
            field(&now, "status"),
            Some("running"),
            "{}",
            crate::canon::stable(&now)
        );
        assert!(field(&now, "next").unwrap().contains("Do not poll"));
        assert_eq!(field(&cancel(&id), "status"), Some("cancel_requested"));
        let gone = status(&id, 20.0);
        assert_eq!(
            field(&gone, "status"),
            Some("cancelled"),
            "{}",
            crate::canon::stable(&gone)
        );
        crate::workspace::forget(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
