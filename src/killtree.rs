//! A test command and everything it starts, stopped together.
//!
//! `Child::kill` stops only the process Trammel started. A test command is
//! often a shell or a build tool that starts others (`cmd /C cargo test`,
//! `sh -c "server & pytest"`), and those survived a timeout or a cancel,
//! kept the output pipes open, and were left running. Here every command
//! runs in its own group: a Windows job object (with "kill on close", so the
//! group also dies with the Trammel process) or a Unix process group. When
//! the command ends, times out or is cancelled, the whole group is stopped.
//!
//! Every live group is listed, so the MCP server can stop all of them when
//! its client goes away (`stop_all`).

use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// One command's process group.
pub struct Tree {
    id: u64,
    group: Group,
}

fn live() -> &'static Mutex<Vec<(u64, Group)>> {
    static LIVE: OnceLock<Mutex<Vec<(u64, Group)>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(Vec::new()))
}

/// Set up `command` so that what it starts can be stopped with it. Call
/// before `spawn`.
pub fn prepare(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(not(unix))]
    let _ = command;
}

impl Tree {
    /// Put a just-started child in its own group and list it.
    pub fn adopt(child: &Child) -> Tree {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let group = Group::of(child);
        if let Ok(mut all) = live().lock() {
            all.push((id, group.clone()));
        }
        Tree { id, group }
    }

    /// Stop every process of the group. Safe to call when all have ended.
    pub fn stop(self) {
        // When stop_all got here first it has stopped (and closed) the group.
        let listed = live()
            .lock()
            .map(|mut all| {
                let before = all.len();
                all.retain(|(id, _)| *id != self.id);
                all.len() != before
            })
            .unwrap_or(true);
        if listed {
            self.group.stop();
        }
    }
}

/// Stop every group still running, for a server that is shutting down.
pub fn stop_all() {
    let groups: Vec<Group> = live()
        .lock()
        .map(|mut all| all.drain(..).map(|(_, g)| g).collect())
        .unwrap_or_default();
    for group in groups {
        group.stop();
    }
}

#[cfg(unix)]
#[derive(Clone)]
struct Group {
    pgid: i32,
}

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(unix)]
impl Group {
    fn of(child: &Child) -> Group {
        Group {
            pgid: child.id() as i32,
        }
    }

    fn stop(&self) {
        const SIGKILL: i32 = 9;
        if self.pgid > 1 {
            // SAFETY: kill(2) with a negative pid signals that process group;
            // it touches no memory of ours.
            unsafe {
                kill(-self.pgid, SIGKILL);
            }
        }
    }
}

/// Whether a process id is still running, for tests.
#[cfg(unix)]
pub fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    let found = unsafe { kill(pid as i32, 0) } == 0;
    if !found {
        return false;
    }
    // A killed child of another process stays a zombie until reaped; it is
    // not running.
    #[cfg(target_os = "macos")]
    {
        const PROC_PIDTBSDINFO: i32 = 3;
        const SZOMB: u32 = 5;
        extern "C" {
            fn proc_pidinfo(
                pid: i32,
                flavor: i32,
                arg: u64,
                buffer: *mut core::ffi::c_void,
                buffersize: i32,
            ) -> i32;
        }
        // `struct proc_bsdinfo` is 136 bytes on macOS; `pbi_status` is a `u32` at offset 4.
        let mut buf = [0u32; 34];
        // SAFETY: `buf` is 136 bytes, matching `struct proc_bsdinfo` in `<sys/proc_info.h>`.
        let n = unsafe {
            proc_pidinfo(
                pid as i32,
                PROC_PIDTBSDINFO,
                0,
                buf.as_mut_ptr().cast(),
                (buf.len() * std::mem::size_of::<u32>()) as i32,
            )
        };
        if n < 8 {
            return false;
        }
        buf[1] != SZOMB
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .map(|s| !s.split(") ").nth(1).unwrap_or("").starts_with('Z'))
            .unwrap_or(true)
    }
}

#[cfg(windows)]
#[derive(Clone)]
struct Group {
    job: usize,
    pid: u32,
}

#[cfg(windows)]
mod win {
    pub type Handle = *mut core::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    pub struct BasicLimit {
        pub per_process_user_time_limit: i64,
        pub per_job_user_time_limit: i64,
        pub limit_flags: u32,
        pub minimum_working_set_size: usize,
        pub maximum_working_set_size: usize,
        pub active_process_limit: u32,
        pub affinity: usize,
        pub priority_class: u32,
        pub scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct IoCounters {
        pub counts: [u64; 6],
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct ExtendedLimit {
        pub basic: BasicLimit,
        pub io: IoCounters,
        pub process_memory_limit: usize,
        pub job_memory_limit: usize,
        pub peak_process_memory_used: usize,
        pub peak_job_memory_used: usize,
    }

    pub const EXTENDED_LIMIT_INFORMATION: i32 = 9;
    pub const KILL_ON_JOB_CLOSE: u32 = 0x2000;

    #[link(name = "kernel32")]
    extern "system" {
        pub fn CreateJobObjectW(attributes: *mut core::ffi::c_void, name: *const u16) -> Handle;
        pub fn SetInformationJobObject(
            job: Handle,
            class: i32,
            info: *mut core::ffi::c_void,
            len: u32,
        ) -> i32;
        pub fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        pub fn TerminateJobObject(job: Handle, exit_code: u32) -> i32;
        pub fn CloseHandle(handle: Handle) -> i32;
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        pub fn GetExitCodeProcess(process: Handle, code: *mut u32) -> i32;
    }
}

#[cfg(windows)]
impl Group {
    fn of(child: &Child) -> Group {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: plain Win32 calls on a handle we own; the limit struct is
        // laid out as JOBOBJECT_EXTENDED_LIMIT_INFORMATION.
        let job = unsafe {
            let job = win::CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if !job.is_null() {
                let mut info = win::ExtendedLimit::default();
                info.basic.limit_flags = win::KILL_ON_JOB_CLOSE;
                win::SetInformationJobObject(
                    job,
                    win::EXTENDED_LIMIT_INFORMATION,
                    &mut info as *mut _ as *mut core::ffi::c_void,
                    std::mem::size_of::<win::ExtendedLimit>() as u32,
                );
                win::AssignProcessToJobObject(job, child.as_raw_handle() as win::Handle);
            }
            job as usize
        };
        Group {
            job,
            pid: child.id(),
        }
    }

    fn stop(&self) {
        // A process the command started before it joined the job is not in
        // it; taskkill follows the parent links to those while the parent
        // still runs.
        if alive(self.pid) {
            let _ = Command::new("taskkill")
                .args(["/T", "/F", "/PID", &self.pid.to_string()])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        if self.job != 0 {
            // SAFETY: the handle came from CreateJobObjectW and is closed once.
            unsafe {
                win::TerminateJobObject(self.job as win::Handle, 1);
                win::CloseHandle(self.job as win::Handle);
            }
        }
    }
}

/// Whether a process id is still running, for tests.
#[cfg(windows)]
pub fn alive(pid: u32) -> bool {
    const QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: the handle is checked and closed; the exit code is written to a
    // local.
    unsafe {
        let handle = win::OpenProcess(QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = win::GetExitCodeProcess(handle, &mut code);
        win::CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE
    }
}

#[cfg(not(any(unix, windows)))]
#[derive(Clone)]
struct Group;

#[cfg(not(any(unix, windows)))]
impl Group {
    fn of(_child: &Child) -> Group {
        Group
    }
    fn stop(&self) {}
}

#[cfg(not(any(unix, windows)))]
pub fn alive(_pid: u32) -> bool {
    false
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    #[test]
    fn alive_distinguishes_running_from_unreaped_zombie() {
        assert!(alive(std::process::id()));
        let mut child = Command::new("sh")
            .args(["-c", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn short-lived child");
        let pid = child.id();
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let still_alive = alive(pid);
        let _ = child.wait();
        assert!(!still_alive, "unreaped zombie pid {pid} reported alive");
    }
}
