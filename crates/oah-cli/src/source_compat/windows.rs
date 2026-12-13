use super::{Command, ExitCode, cmd, diagnostic, io, startup_refusal};
use std::ffi::c_void;
use std::fs::File;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Child;
use std::ptr::null;

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ID_INFO: i32 = 18;
const JOB_EXTENDED_LIMIT_INFO: i32 = 9;
const KILL_ON_JOB_CLOSE: u32 = 0x2000;
const SILENT_BREAKAWAY_OK: u32 = 0x1000;
const CREATE_SUSPENDED: u32 = 0x4;
const TH32CS_SNAPTHREAD: u32 = 0x4;
const THREAD_SUSPEND_RESUME: u32 = 0x2;
const THREAD_QUERY_LIMITED_INFORMATION: u32 = 0x800;
const CTRL_C_EVENT: u32 = 0;
const CTRL_BREAK_EVENT: u32 = 1;

#[repr(C)]
#[derive(Default, PartialEq, Eq)]
struct FileId {
    volume: u64,
    id: [u8; 16],
}

#[repr(C)]
#[derive(Default)]
struct BasicLimits {
    per_process_user_time: i64,
    per_job_user_time: i64,
    flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Default)]
struct ExtendedLimits {
    basic: BasicLimits,
    io_counters: [u64; 6],
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[repr(C)]
#[derive(Default)]
struct ThreadEntry {
    size: u32,
    usage: u32,
    id: u32,
    owner_pid: u32,
    base_priority: i32,
    delta_priority: i32,
    flags: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandleEx(
        file: RawHandle,
        class: i32,
        information: *mut c_void,
        size: u32,
    ) -> i32;
    fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> RawHandle;
    fn SetInformationJobObject(
        job: RawHandle,
        class: i32,
        information: *mut c_void,
        size: u32,
    ) -> i32;
    fn GetCurrentProcess() -> RawHandle;
    fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
    fn SetConsoleCtrlHandler(handler: extern "system" fn(u32) -> i32, add: i32) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> RawHandle;
    fn Thread32First(snapshot: RawHandle, entry: *mut ThreadEntry) -> i32;
    fn Thread32Next(snapshot: RawHandle, entry: *mut ThreadEntry) -> i32;
    fn OpenThread(access: u32, inherit: i32, tid: u32) -> RawHandle;
    fn GetProcessIdOfThread(thread: RawHandle) -> u32;
    fn ResumeThread(thread: RawHandle) -> u32;
}

fn file_id(path: &Path) -> io::Result<FileId> {
    let file = File::open(path)?;
    let mut id = FileId::default();
    let size = u32::try_from(size_of::<FileId>()).map_err(io::Error::other)?;
    // SAFETY: the open file owns the handle and id has the writable FILE_ID_INFO layout.
    let result = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ID_INFO,
            (&raw mut id).cast(),
            size,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(id)
}

pub(super) fn distinct_file(python: &Path, target: &Path, executable: &Path) -> io::Result<bool> {
    let entry = python.symlink_metadata()?;
    // A venv symlink is valid. App execution aliases and other reparse-point launchers are refused.
    if entry.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 && !entry.is_symlink() {
        return Ok(false);
    }
    Ok(target.is_file() && file_id(target)? != file_id(executable)?)
}

fn set_job_limits(job: &OwnedHandle, flags: u32) -> io::Result<()> {
    let mut limits = ExtendedLimits {
        basic: BasicLimits {
            flags,
            ..BasicLimits::default()
        },
        ..ExtendedLimits::default()
    };
    let size = u32::try_from(size_of::<ExtendedLimits>()).map_err(io::Error::other)?;
    // SAFETY: the handle is live and limits matches the Win32 layout for this class.
    let set = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JOB_EXTENDED_LIMIT_INFO,
            (&raw mut limits).cast(),
            size,
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn join_job() -> io::Result<OwnedHandle> {
    // SAFETY: two null arguments request an unnamed, non-inheritable job handle.
    let handle = unsafe { CreateJobObjectW(null(), null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateJobObjectW returned a fresh owned handle.
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    set_job_limits(&job, KILL_ON_JOB_CLOSE)?;
    // Join before spawning so the kernel assigns the interpreter at creation, within any caller job.
    // SAFETY: the job is live and GetCurrentProcess yields a valid process pseudohandle.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), GetCurrentProcess()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

fn resume_suspended(child: &Child) -> io::Result<()> {
    // Stable Command exposes the process handle only. Find the suspended primary thread by PID.
    // SAFETY: TH32CS_SNAPTHREAD requests all threads and ignores the PID argument.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot.addr() == usize::MAX {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful snapshot owns a fresh Win32 handle.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = ThreadEntry {
        size: u32::try_from(size_of::<ThreadEntry>()).map_err(io::Error::other)?,
        ..ThreadEntry::default()
    };
    let pid = child.id();
    // SAFETY: the snapshot is live and entry has the initialized THREADENTRY32 layout.
    let mut present = unsafe { Thread32First(snapshot.as_raw_handle(), &raw mut entry) };
    while present != 0 && entry.owner_pid != pid {
        // SAFETY: as above, with the same live snapshot and writable entry.
        present = unsafe { Thread32Next(snapshot.as_raw_handle(), &raw mut entry) };
    }
    if present == 0 {
        return Err(io::Error::last_os_error());
    }
    let access = THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION;
    // SAFETY: OpenThread takes scalar inputs and returns a handle or null.
    let thread = unsafe { OpenThread(access, 0, entry.id) };
    if thread.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenThread returned a fresh handle with the rights requested above.
    let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
    // SAFETY: the thread handle is live and has query rights. Check for a reused thread ID.
    if unsafe { GetProcessIdOfThread(thread.as_raw_handle()) } != pid {
        return Err(io::Error::other("suspended Python thread disappeared"));
    }
    // SAFETY: the thread is owned by the live child and the handle has suspend/resume rights.
    match unsafe { ResumeThread(thread.as_raw_handle()) } {
        1 => Ok(()),
        u32::MAX => Err(io::Error::last_os_error()),
        _ => Err(io::Error::other("unexpected Python thread suspend count")),
    }
}

extern "system" fn wait_for_python(event: u32) -> i32 {
    i32::from(matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT))
}

struct ConsoleHandler;

impl ConsoleHandler {
    fn register() -> io::Result<Self> {
        // SAFETY: this process-local callback has static lifetime and no state.
        if unsafe { SetConsoleCtrlHandler(wait_for_python, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self)
    }
}

impl Drop for ConsoleHandler {
    fn drop(&mut self) {
        // SAFETY: the same static handler was registered by this guard.
        if unsafe { SetConsoleCtrlHandler(wait_for_python, 0) } == 0 {
            diagnostic(format_args!(
                "OAH_SOURCE_PYTHON_FAILED: could not remove console handler ({})",
                io::Error::last_os_error().kind()
            ));
        }
    }
}

fn run_python(command: &mut Command, job: &OwnedHandle) -> Result<i32, u8> {
    let mut child = command
        .creation_flags(CREATE_SUSPENDED)
        .spawn()
        .map_err(|error| startup_refusal("could not start Python", &error))?;
    // Match the source launchers. The enrolled interpreter stays owned while its own children
    // follow the caller's job policy. A venv redirector also owns the base interpreter it starts.
    set_job_limits(job, KILL_ON_JOB_CLOSE | SILENT_BREAKAWAY_OK)
        .map_err(|error| startup_refusal("could not configure Python child ownership", &error))?;
    resume_suspended(&child).map_err(|error| startup_refusal("could not resume Python", &error))?;
    let status = child.wait().map_err(|error| {
        diagnostic(format_args!(
            "OAH_SOURCE_PYTHON_FAILED: could not wait for Python ({})",
            error.kind()
        ));
        cmd::REFUSED
    })?;
    Ok(status.code().unwrap_or(i32::from(cmd::REFUSED)))
}

pub(super) fn transfer(command: &mut Command) -> ExitCode {
    let handler = match ConsoleHandler::register() {
        Ok(handler) => handler,
        Err(error) => {
            return ExitCode::from(startup_refusal(
                "could not register console handler",
                &error,
            ));
        }
    };
    let job = match join_job() {
        Ok(job) => job,
        Err(error) => {
            return ExitCode::from(startup_refusal(
                "could not establish Python process ownership",
                &error,
            ));
        }
    };
    let code = run_python(command, &job).unwrap_or_else(i32::from);
    drop(handler);
    // Keep the armed job through process teardown to preserve the full Windows status.
    // The kernel then closes the handle and stops any owned interpreter, including on startup failure.
    std::process::exit(code);
}
